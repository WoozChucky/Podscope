//! What the details of one object show.

use std::time::Duration;

use anyhow::Result;
use k8s_openapi::api::core::v1::Event;
use kube::api::{Api, ListParams};
use kube::Client;
use podscope_kube::summary::{self, Field, Section, State};
use serde_json::Value;

use crate::model::{Context, Model};
use crate::object_menu::DetailTab;
use crate::rows::{self, RowView};

/// The tabs for an object, with their labels.
pub fn tabs(group: &str, kind: &str) -> Vec<(DetailTab, &'static str)> {
    let mut tabs = vec![(DetailTab::Summary, "Summary"), (DetailTab::Yaml, "YAML")];
    if group.is_empty() && matches!(kind, "Pod" | "Node") {
        tabs.push((DetailTab::Metrics, "Metrics"));
    }
    // Events have no events of their own.
    if kind != "Event" {
        tabs.push((DetailTab::Events, "Events"));
    }
    tabs
}

/// The tab to show when `wanted` is asked for: the summary if this kind of
/// object does not have it.
pub fn tab_for(group: &str, kind: &str, wanted: DetailTab) -> DetailTab {
    let has_it = tabs(group, kind).iter().any(|(tab, _)| *tab == wanted);
    if has_it {
        wanted
    } else {
        DetailTab::Summary
    }
}

/// The tab with the summary of an object.
pub struct SummaryPage {
    pub state: Option<State>,
    /// What the table shows, for kinds without a summary of their own.
    pub facts: Vec<Field>,
    pub sections: Vec<Section>,
    pub about: Vec<Field>,
    pub labels: Vec<String>,
    pub annotations: Vec<(String, String)>,
}

impl SummaryPage {
    pub fn new(group: &str, kind: &str, object: &Value, facts: Vec<(String, String)>) -> Self {
        let summary = summary::of(group, kind, object);
        let is_said = |value: &String| {
            let state = summary.state.as_ref();
            state.is_some_and(|s| *value == s.reason || *value == s.text)
        };
        let facts = facts.into_iter().filter(|(_, value)| {
            let empty = matches!(value.as_str(), "" | "-" | "—");
            !summary.known_kind && !empty && !is_said(value)
        });
        let facts = facts.map(|(label, value)| Field {
            label,
            value,
            link: None,
            exact: String::new(),
        });
        let labels = pairs(object, "labels").into_iter().map(|(key, value)| {
            if value.is_empty() {
                key
            } else {
                format!("{key}={value}")
            }
        });
        Self {
            facts: facts.collect(),
            about: summary::about(object),
            labels: labels.collect(),
            annotations: pairs(object, "annotations"),
            state: summary.state,
            sections: summary.sections,
        }
    }
}

/// The cells of a row with the names of their columns.
pub fn facts<C: AsRef<str>>(columns: &[C], row: &RowView) -> Vec<(String, String)> {
    let cells = columns.iter().zip(&row.cells);
    cells
        .map(|(column, cell)| (column.as_ref().to_string(), cell.text.clone()))
        .filter(|(column, _)| column != "Age")
        .collect()
}

pub fn yaml_of(object: &Value) -> String {
    if object.is_null() {
        return "(object unavailable)".to_string();
    }
    serde_yaml_ng::to_string(object).unwrap_or_else(|e| format!("# {e}"))
}

/// Labels or annotations. The copy of the manifest that `kubectl apply` keeps
/// for itself is left out.
fn pairs(object: &Value, field: &str) -> Vec<(String, String)> {
    let map = object["metadata"][field].as_object();
    map.into_iter()
        .flatten()
        .filter(|(key, _)| *key != "kubectl.kubernetes.io/last-applied-configuration")
        .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_string()))
        .collect()
}

/// One row of the drawer's Events tab (a status dot, the message summary, a repeat count and an age).
#[derive(Clone)]
pub struct EventRow {
    pub warning: bool,
    pub reason: String,
    pub message: String,
    pub count: i32,
    pub age: String,
}

/// Whether an event is about an object. The UID tells it apart from an earlier
/// object of the same name, but some components leave it out or, like the
/// kubelet for nodes, fill in the name.
pub fn is_about(ev: &Event, kind: &str, name: &str, namespace: &str, uid: &str) -> bool {
    let on = &ev.involved_object;
    let on_uid = on.uid.as_deref().unwrap_or_default();
    if !uid.is_empty() && on_uid == uid {
        return true;
    }
    (uid.is_empty() || on_uid.is_empty() || on_uid == name)
        && on.kind.as_deref() == Some(kind)
        && on.name.as_deref() == Some(name)
        && (namespace.is_empty() || on.namespace.as_deref() == Some(namespace))
}

/// The events about an object, newest first.
pub async fn fetch_events_for(
    client: &Client,
    kind: &str,
    name: &str,
    namespace: &str,
    uid: &str,
) -> Result<Vec<EventRow>> {
    let api: Api<Event> = Api::all(client.clone());
    let params = ListParams::default().fields(&format!("involvedObject.name={name}"));
    let list = api.list(&params).await?;
    let mut rows: Vec<(Option<i64>, EventRow)> = list
        .items
        .iter()
        .filter(|ev| is_about(ev, kind, name, namespace, uid))
        .map(|ev| {
            let seen = podscope_kube::cluster_issues::last_seen(ev);
            let row = EventRow {
                warning: ev.type_.as_deref() == Some("Warning"),
                reason: ev.reason.clone().unwrap_or_default(),
                message: ev.message.clone().unwrap_or_default(),
                count: ev.count.unwrap_or(0),
                age: rows::format_age(seen),
            };
            (seen, row)
        })
        .collect();
    // Newest first.
    rows.sort_by_key(|row| std::cmp::Reverse(row.0));
    Ok(rows.into_iter().map(|(_, r)| r).collect())
}

/// The events about an object, read again and again while they are shown.
pub struct ObjectEvents {
    client: Client,
    kind: String,
    name: String,
    namespace: String,
    uid: String,
    /// `None` until they were read once.
    rows: Option<Vec<EventRow>>,
    pub error: Option<String>,
}

impl ObjectEvents {
    pub fn new(client: Client, kind: &str, row: &RowView) -> Self {
        let uid = row.object["metadata"]["uid"].as_str().unwrap_or_default();
        let (name, namespace) = (row.name.clone(), row.namespace.clone());
        Self::named(client, kind.to_string(), name, namespace, uid.to_string())
    }

    /// For an object of which only the names are known, `uid` is empty.
    pub fn named(
        client: Client,
        kind: String,
        name: String,
        namespace: String,
        uid: String,
    ) -> Self {
        Self {
            client,
            kind,
            name,
            namespace,
            uid,
            rows: None,
            error: None,
        }
    }

    pub fn rows(&self) -> &[EventRow] {
        self.rows.as_deref().unwrap_or_default()
    }

    pub fn loading_text(&self) -> Option<&'static str> {
        (self.rows.is_none() && self.error.is_none()).then_some("Loading events…")
    }

    pub fn empty_text(&self) -> Option<&'static str> {
        let empty = self.rows.as_ref().is_some_and(Vec::is_empty);
        empty.then_some("No recent events for this object")
    }
}

impl Model for ObjectEvents {
    type Message = Result<Vec<EventRow>>;
    type Request = ();

    fn start(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let (kind, name) = (self.kind.clone(), self.name.clone());
        let (namespace, uid) = (self.namespace.clone(), self.uid.clone());
        cx.start("events", move |out| async move {
            loop {
                out.send(fetch_events_for(&client, &kind, &name, &namespace, &uid).await);
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        });
    }

    fn update(&mut self, message: Self::Message, _cx: &mut Context<Self>) {
        match message {
            Ok(rows) => {
                self.rows = Some(rows);
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

/// Sum one resource quantity (`requests`/`limits` × `cpu`/`memory`) over all
/// containers of a pod; `None` when no container sets it. Used to show the
/// pod's schedulable footprint next to its live usage in the Metrics tab.
pub fn sum_container_quantity(
    row: &RowView,
    field: &str,
    res: &str,
    parse: fn(&str) -> Option<f64>,
) -> Option<f64> {
    let containers = row
        .object
        .get("spec")
        .and_then(|s| s.get("containers"))
        .and_then(Value::as_array)?;
    let mut total = 0.0;
    let mut found = false;
    for c in containers {
        if let Some(q) = c
            .get("resources")
            .and_then(|r| r.get(field))
            .and_then(|m| m.get(res))
            .and_then(Value::as_str)
        {
            if let Some(v) = parse(q) {
                total += v;
                found = true;
            }
        }
    }
    found.then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_that_a_kind_lacks_becomes_the_summary() {
        let tab = |kind| tab_for("", kind, DetailTab::Metrics);
        assert_eq!(tab("Pod"), DetailTab::Metrics);
        assert_eq!(tab("Service"), DetailTab::Summary);
        assert_eq!(tab_for("", "Event", DetailTab::Events), DetailTab::Summary);
    }

    #[test]
    fn events_say_whether_they_are_loading_missing_or_failed() {
        let conn = crate::test_support::conn();
        let row = crate::test_support::row("shop", "web");
        let mut events = ObjectEvents::new(conn.client, "Pod", &row);
        let mut cx = Context::default();
        events.start(&mut cx);
        assert_eq!(cx.started(), ["events"]);
        assert!(events.loading_text().is_some() && events.empty_text().is_none());

        events.update(Err(anyhow::anyhow!("no route")), &mut cx);
        assert_eq!(events.error.as_deref(), Some("no route"));
        assert!(events.loading_text().is_none() && events.empty_text().is_none());

        events.update(Ok(Vec::new()), &mut cx);
        assert_eq!(events.error, None);
        assert!(events.loading_text().is_none() && events.empty_text().is_some());
    }

    #[test]
    fn events_are_matched_by_uid_or_by_name_without_one() {
        let event = |uid: Option<&str>| -> Event {
            let mut event = Event::default();
            event.involved_object.kind = Some("Node".into());
            event.involved_object.name = Some("n1".into());
            event.involved_object.uid = uid.map(String::from);
            event
        };
        let about = |uid: Option<&str>| is_about(&event(uid), "Node", "n1", "", "u1");
        assert!(about(Some("u1")));
        assert!(about(None));
        // The kubelet reports the name of the node as its UID.
        assert!(about(Some("n1")));
        // An earlier object of the same name.
        assert!(!about(Some("u0")));
        // A tab of the dock knows only the name.
        assert!(is_about(&event(Some("u0")), "Node", "n1", "", ""));
        assert!(!is_about(&event(None), "Pod", "n1", "", "u1"));
        assert!(!is_about(&event(None), "Node", "n2", "", "u1"));
    }
}
