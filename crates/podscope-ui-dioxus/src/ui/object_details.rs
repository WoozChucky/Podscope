//! The details of one object, in a panel at the side of its table: what can be
//! done with it, a summary for its kind, the YAML, and its metrics and events.

use std::collections::VecDeque;
use std::time::Duration;

use anyhow::Result;
use dioxus::prelude::*;
use k8s_openapi::api::core::v1::Event;
use kube::api::{Api, ListParams};
use kube::Client;
use podscope_kube::summary::{self, Card, Condition, Content, Field, State, Tone};
use serde_json::Value;

use crate::k8s::ClusterConn;
use crate::metrics;
use crate::rows::{self, RowView};
use crate::settings;
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuState};
use crate::ui::icons::Icon;
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_menu::{
    copy, toolbar, DetailTab, Jump, MenuTargets, Tool, ToolIcon, ToolRun,
};
use crate::ui::shell::AssistantIcon;
use crate::ui::yaml::YamlView;

#[component]
pub fn ObjectDetails(
    conn: ClusterConn,
    group: String,
    kind: String,
    row: RowView,
    /// What the table shows of the object, for kinds without a summary of
    /// their own.
    facts: Vec<(String, String)>,
    targets: MenuTargets,
) -> Element {
    let menu = use_menu_ctx();
    let mut targets = targets;
    let is_pod = (group.as_str(), kind.as_str()) == ("", "Pod");
    let is_node = (group.as_str(), kind.as_str()) == ("", "Node");
    // Events have no events of their own.
    let has_events = kind != "Event";
    let tab = match (targets.tab)() {
        DetailTab::Metrics if !is_pod && !is_node => DetailTab::Summary,
        DetailTab::Events if !has_events => DetailTab::Summary,
        tab => tab,
    };
    let mut tabs = vec![(DetailTab::Summary, "Summary"), (DetailTab::Yaml, "YAML")];
    if is_pod || is_node {
        tabs.push((DetailTab::Metrics, "Metrics"));
    }
    if has_events {
        tabs.push((DetailTab::Events, "Events"));
    }
    let uid = row.object["metadata"]["uid"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let tools = toolbar(&conn, &group, &kind, &row, targets);
    let status = (targets.status)();

    rsx! {
        div { class: "drawer-backdrop", onclick: move |_| targets.selected.set(None) }
        crate::ui::resizable_panel::ResizablePanel { kind: settings::PanelKind::Details, class: "drawer".to_string(),
            div { class: "drawer-header",
                div { class: "drawer-title",
                    div { class: "drawer-kind", "{kind}" }
                    div { class: "drawer-name", "{row.name}" }
                    if !row.namespace.is_empty() {
                        div { class: "drawer-ns dim", "{row.namespace}" }
                    }
                }
                button {
                    class: "drawer-close",
                    title: "Close",
                    onclick: move |_| targets.selected.set(None),
                    "✕"
                }
                {tool_buttons(tools, menu)}
            }
            if let Some((ok, message)) = status {
                div { class: if ok { "drawer-status ok" } else { "drawer-status err" }, "{message}" }
            }
            div { class: "drawer-tabs",
                for (this, label) in tabs {
                    button {
                        key: "{label}",
                        class: if this == tab { "drawer-tab active" } else { "drawer-tab" },
                        onclick: move |_| targets.tab.set(this),
                        "{label}"
                    }
                }
            }
            div { class: "drawer-body",
                match tab {
                    DetailTab::Summary => rsx! {
                        SummaryView { conn: conn.clone(), group, kind, row: row.clone(), facts, targets }
                    },
                    DetailTab::Yaml => rsx! {
                        div { class: "drawer-section",
                            YamlView { text: yaml_of(&row.object) }
                        }
                    },
                    DetailTab::Metrics => rsx! {
                        // A keyed list ensures changing the selected resource
                        // drops the previous metric task and its history.
                        for id in [format!("{kind}/{}/{}", row.namespace, row.name)] {
                            div { key: "{id}",
                                if is_node {
                                    crate::ui::node_metrics::NodeMetrics { conn: conn.clone(), object: row.object.clone() }
                                } else {
                                    DrawerMetrics {
                                        conn: conn.clone(),
                                        namespace: row.namespace.clone(),
                                        name: row.name.clone(),
                                        req_cpu: sum_container_quantity(&row, "requests", "cpu", metrics::parse_cpu),
                                        req_mem: sum_container_quantity(&row, "requests", "memory", metrics::parse_bytes),
                                        lim_cpu: sum_container_quantity(&row, "limits", "cpu", metrics::parse_cpu),
                                        lim_mem: sum_container_quantity(&row, "limits", "memory", metrics::parse_bytes),
                                    }
                                    crate::ui::pod_metrics_history::PodMetricsHistory {
                                        conn: conn.clone(), namespace: row.namespace.clone(), name: row.name.clone(),
                                    }
                                }
                            }
                        }
                    },
                    DetailTab::Events => rsx! {
                        // Keyed like the metrics.
                        for id in [format!("{kind}/{}/{}-{uid}", row.namespace, row.name)] {
                            ObjectEvents {
                                key: "{id}",
                                conn: conn.clone(),
                                kind: kind.clone(),
                                name: row.name.clone(),
                                namespace: row.namespace.clone(),
                                uid: uid.clone(),
                            }
                        }
                    },
                }
            }
        }
    }
}

/// The buttons in the header of a details panel.
pub fn tool_buttons(tools: Vec<Option<Tool>>, menu: MenuState) -> Element {
    rsx! {
        div { class: "drawer-actions", role: "toolbar", "aria-label": "Actions",
            for (index, tool) in tools.into_iter().enumerate() {
                match tool {
                    None => rsx! { span { key: "{index}", class: "tool-gap" } },
                    Some(Tool { icon, label, tip, danger, run }) => {
                        let opens_menu = matches!(run, ToolRun::Menu(_));
                        rsx! {
                            button {
                                key: "{index}",
                                class: if danger { "tool danger" } else { "tool" },
                                "aria-label": "{label}",
                                "data-tip": "{tip}",
                                onclick: move |ev: MouseEvent| match &run {
                                    ToolRun::Now(run) => run.call(()),
                                    ToolRun::Menu(items) => ctx_menu_event(ev, menu, items.clone()),
                                },
                                match icon {
                                    ToolIcon::Assistant => rsx! { AssistantIcon { size: 16 } },
                                    ToolIcon::Named(name) => rsx! { Icon { name } },
                                }
                                if opens_menu {
                                    span { class: "tool-more" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The cells of a row with the names of their columns.
pub fn detail_facts<C: AsRef<str>>(columns: &[C], row: &RowView) -> Vec<(String, String)> {
    let cells = columns.iter().zip(&row.cells);
    cells
        .map(|(column, cell)| (column.as_ref().to_string(), cell.text.clone()))
        .filter(|(column, _)| column != "Age")
        .collect()
}

fn yaml_of(object: &Value) -> String {
    if object.is_null() {
        return "(object unavailable)".to_string();
    }
    serde_yaml_ng::to_string(object).unwrap_or_else(|e| format!("# {e}"))
}

// ------------------------------------------------------------- summary ---

fn tone_class(tone: Tone) -> &'static str {
    match tone {
        Tone::Ok => "ok",
        Tone::Warning => "warning",
        Tone::Error => "error",
        Tone::Neutral => "unknown",
    }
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

#[component]
fn SummaryView(
    conn: ClusterConn,
    group: String,
    kind: String,
    row: RowView,
    facts: Vec<(String, String)>,
    targets: MenuTargets,
) -> Element {
    // Ages go on while nothing else changes.
    let mut tick = use_signal(|| 0u32);
    use_future(move || async move {
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            tick += 1;
        }
    });
    tick.read();

    let object = &row.object;
    let summary = summary::of(&group, &kind, object);
    let is_node = (group.as_str(), kind.as_str()) == ("", "Node");
    let state = summary.state.clone();
    let is_said = |value: &String| {
        let state = state.as_ref();
        state.is_some_and(|s| *value == s.reason || *value == s.text)
    };
    let facts: Vec<Field> = facts
        .into_iter()
        .filter(|(_, value)| {
            let empty = matches!(value.as_str(), "" | "-" | "—");
            !summary.known_kind && !empty && !is_said(value)
        })
        .map(|(label, value)| Field {
            label,
            value,
            link: None,
            exact: String::new(),
        })
        .collect();
    let about = summary::about(object);
    let labels: Vec<String> = pairs(object, "labels")
        .into_iter()
        .map(|(key, value)| {
            if value.is_empty() {
                key
            } else {
                format!("{key}={value}")
            }
        })
        .collect();
    let annotations = pairs(object, "annotations");

    rsx! {
        if let Some(State { tone, text, reason }) = summary.state {
            div { class: "sum-state {tone_class(tone)}",
                span { class: "status-dot {tone_class(tone)}" }
                div {
                    div { class: "sum-state-text", "{text}" }
                    if !reason.is_empty() {
                        div { class: "sum-state-reason", "{reason}" }
                    }
                }
            }
        }
        if !facts.is_empty() {
            div { class: "drawer-section",
                div { class: "drawer-section-title", "Overview" }
                Fields { fields: facts, conn: conn.clone(), targets }
            }
        }
        for section in summary.sections {
            div { key: "{section.title}", class: "drawer-section",
                div { class: "drawer-section-title", "{section.title}" }
                match section.content {
                    Content::Fields(fields) => rsx! {
                        Fields { fields, conn: conn.clone(), targets }
                    },
                    Content::Cards(cards) => rsx! {
                        for card in cards {
                            CardView { key: "{card.title}", card, conn: conn.clone(), targets }
                        }
                    },
                    Content::Conditions(conditions) => rsx! {
                        for condition in conditions {
                            ConditionView { key: "{condition.name}", condition }
                        }
                    },
                    Content::Table(columns, table_rows) => rsx! {
                        div { class: "sum-table-wrap",
                            table { class: "sum-table",
                                thead {
                                    tr {
                                        for column in columns {
                                            th { key: "{column}", "{column}" }
                                        }
                                    }
                                }
                                tbody {
                                    for (index, cells) in table_rows.into_iter().enumerate() {
                                        tr { key: "{index}",
                                            for (column, field) in cells.into_iter().enumerate() {
                                                td { key: "{column}",
                                                    FieldValue { field, conn: conn.clone(), targets }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    },
                    Content::Tags(tags) => rsx! {
                        Tags { tags, targets }
                    },
                }
            }
        }
        if is_node {
            crate::ui::node_details::NodeDetails { object: object.clone() }
            for name in [row.name.clone()] {
                div { key: "{name}",
                    crate::ui::node_pods::NodePods { conn: conn.clone(), name: name.clone() }
                }
            }
        }
        if !labels.is_empty() {
            div { class: "drawer-section",
                div { class: "drawer-section-title", "Labels" }
                Tags { tags: labels, targets }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "About" }
            Fields { fields: about, conn: conn.clone(), targets }
        }
        if !annotations.is_empty() {
            details { class: "drawer-section sum-more",
                summary { class: "drawer-section-title", "Annotations ({annotations.len()})" }
                for (key, value) in annotations {
                    div { key: "{key}", class: "sum-annotation",
                        div { class: "sum-annotation-key", "{key}" }
                        div { class: "sum-annotation-value", "{value}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Fields(fields: Vec<Field>, conn: ClusterConn, targets: MenuTargets) -> Element {
    rsx! {
        dl { class: "sum-fields",
            for (index, field) in fields.into_iter().enumerate() {
                Fragment { key: "{index}",
                    dt { "{field.label}" }
                    dd { FieldValue { field, conn: conn.clone(), targets } }
                }
            }
        }
    }
}

/// A value, which leads to the object it names if there is a page for it.
#[component]
fn FieldValue(field: Field, conn: ClusterConn, targets: MenuTargets) -> Element {
    let jump = field.link.as_ref().and_then(|to| {
        Jump::to_object(
            &to.group,
            &to.kind,
            &to.namespace,
            &to.name,
            &conn.discovery,
        )
    });
    match jump {
        Some(jump) => {
            let title = if field.exact.is_empty() {
                format!("Open {} {}", field.label, field.value)
            } else {
                field.exact
            };
            rsx! {
                button {
                    class: "sum-link",
                    title: "{title}",
                    onclick: move |_| targets.on_jump.call(jump.clone()),
                    "{field.value}"
                }
            }
        }
        None => rsx! {
            span { title: "{field.exact}", "{field.value}" }
        },
    }
}

#[component]
fn CardView(card: Card, conn: ClusterConn, targets: MenuTargets) -> Element {
    let tone = card.state.as_ref().map_or("", |s| tone_class(s.tone));
    rsx! {
        div { class: "sum-card {tone}",
            div { class: "sum-card-head",
                span { class: "sum-card-title", "{card.title}" }
                if let Some(state) = &card.state {
                    span { class: "sum-badge {tone}", "{state.text}" }
                }
            }
            if let Some(state) = card.state {
                if !state.reason.is_empty() {
                    div { class: "sum-card-reason", "{state.reason}" }
                }
            }
            Fields { fields: card.fields, conn, targets }
        }
    }
}

#[component]
fn ConditionView(condition: Condition) -> Element {
    let Condition {
        name,
        tone,
        status,
        reason,
        message,
        since,
    } = condition;
    let show_message = !message.is_empty() && tone != Tone::Ok;
    let hint = if show_message {
        String::new()
    } else {
        message.clone()
    };
    rsx! {
        div { class: "sum-condition", title: "{hint}",
            span { class: "status-dot {tone_class(tone)}" }
            div { class: "sum-condition-body",
                div { class: "sum-condition-head",
                    span { class: "sum-condition-name", "{name}" }
                    span { class: "dim", "{status}" }
                    if !reason.is_empty() { span { class: "dim", "{reason}" } }
                    span { class: "sum-condition-since dim", "{since}" }
                }
                if show_message { div { class: "sum-condition-message", "{message}" } }
            }
        }
    }
}

#[component]
fn Tags(tags: Vec<String>, targets: MenuTargets) -> Element {
    let mut status = targets.status;
    rsx! {
        div { class: "sum-tags",
            for tag in tags {
                button {
                    key: "{tag}",
                    class: "sum-tag",
                    title: "Copy {tag}",
                    onclick: move |_| match copy(tag.clone(), false) {
                        Ok(()) => status.set(Some((true, format!("Copied {tag}")))),
                        Err(e) => status.set(Some((false, e))),
                    },
                    "{tag}"
                }
            }
        }
    }
}

// -------------------------------------------------------------- events ---

/// One row of the drawer's Events tab (a status dot, the message summary, a repeat count and an age).
#[derive(Clone)]
struct EventRow {
    warning: bool,
    reason: String,
    message: String,
    count: i32,
    age: String,
}

/// Whether an event is about an object. The UID tells it apart from an earlier
/// object of the same name, but some components leave it out or, like the
/// kubelet for nodes, fill in the name.
fn is_about(ev: &Event, kind: &str, name: &str, namespace: &str, uid: &str) -> bool {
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
async fn fetch_events_for(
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
            let seen = crate::cluster_issues::last_seen(ev);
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

/// Events of one resource: events whose involvedObject matches it, refreshed
/// on a timer while visible. Shown in the detail drawer's Events
/// tab and in a bottom-dock Events tab.
#[component]
pub fn ObjectEvents(
    conn: ClusterConn,
    kind: String,
    name: String,
    namespace: String,
    uid: String,
) -> Element {
    let mut events = use_signal(Vec::<EventRow>::new);
    let mut error = use_signal(|| None::<String>);
    let mut loaded = use_signal(|| false);

    // Hold the client in a signal so the polling closure captures only a
    // Copy handle (the use_future closure must be FnMut).
    let client = use_signal(|| conn.client.clone());
    // The loop re-fetches on every tick, so a failed poll retries itself.
    use_future(move || {
        let client = client.read().clone();
        let kind = kind.clone();
        let name = name.clone();
        let namespace = namespace.clone();
        let uid = uid.clone();
        async move {
            loop {
                match fetch_events_for(&client, &kind, &name, &namespace, &uid).await {
                    Ok(rows) => {
                        events.set(rows);
                        error.set(None);
                        loaded.set(true);
                    }
                    Err(e) => error.set(Some(format!("{e:#}"))),
                }
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        }
    });

    let events_value = events.read().clone();
    let error_value = error.read().clone();
    let loaded_value = loaded();

    rsx! {
        div { class: "drawer-events",
            if let Some(err) = error_value {
                div { class: "drawer-tab-error", "{err}" }
            } else if !loaded_value {
                LoadingIndicator { message: "Loading events…".to_string() }
            } else if events_value.is_empty() {
                div { class: "drawer-tab-empty", "No recent events for this object" }
            } else {
                table { class: "ev-table",
                    thead {
                        tr {
                            th { class: "ev-dot-col" }
                            th { "Event" }
                            th { class: "ev-count-col", "Count" }
                            th { class: "ev-age-col", "Age" }
                        }
                    }
                    tbody {
                        for (i, ev) in events_value.iter().enumerate() {
                            tr { key: "{i}",
                                td { class: "ev-dot-col",
                                    span {
                                        class: if ev.warning { "status-dot error" } else { "status-dot unknown" }
                                    }
                                }
                                td { class: "ev-msg",
                                    if !ev.reason.is_empty() { div { class: "ev-reason", "{ev.reason}" } }
                                    "{ev.message}"
                                }
                                td { class: "ev-count-col", "{ev.count}" }
                                td { class: "ev-age-col", "{ev.age}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Sum one resource quantity (`requests`/`limits` × `cpu`/`memory`) over all
/// containers of a pod; `None` when no container sets it. Used to show the
/// pod's schedulable footprint next to its live usage in the Metrics tab.
fn sum_container_quantity(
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

/// Samples kept for the Metrics-tab sparklines (15s polls, up to 15 minutes).
const METRIC_HISTORY: usize = 60;

/// The drawer's Metrics tab (pods only): live CPU/memory usage from
/// metrics-server with a sparkline history sampled while the tab is open,
/// plus the pod's summed requests/limits for reference. The pod's total matches the Metrics page's view.
#[component]
fn DrawerMetrics(
    conn: ClusterConn,
    namespace: String,
    name: String,
    req_cpu: Option<f64>,
    req_mem: Option<f64>,
    lim_cpu: Option<f64>,
    lim_mem: Option<f64>,
) -> Element {
    let mut usage = use_signal(|| None::<metrics::Usage>);
    let mut error = use_signal(|| None::<String>);
    let mut loaded = use_signal(|| false);
    // (cpu, mem) samples, oldest first.
    let mut history = use_signal(VecDeque::<(f64, f64)>::new);

    // Hold the client in a signal so the polling closure captures only a
    // Copy handle (the use_future closure must be FnMut).
    let client = use_signal(|| conn.client.clone());
    // The loop re-fetches on every tick, so a failed poll retries itself.
    use_future(move || {
        let client = client.read().clone();
        let namespace = namespace.clone();
        let name = name.clone();
        async move {
            loop {
                match metrics::fetch_pod(&client, &namespace, &name).await {
                    Ok(sample) => {
                        loaded.set(true);
                        error.set(None);
                        usage.set(sample);
                        if let Some(sample) = sample {
                            let mut h = history.write();
                            h.push_back((sample.cpu_cores, sample.mem_bytes));
                            while h.len() > METRIC_HISTORY {
                                h.pop_front();
                            }
                        }
                    }
                    Err(e) => error.set(Some(format!("{e:#}"))),
                }
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        }
    });

    let usage_value = usage();
    let error_value = error.read().clone();
    let loaded_value = loaded();
    let hist = history.read().clone();
    let cpu_series: Vec<f64> = hist.iter().map(|s| s.0).collect();
    let mem_series: Vec<f64> = hist.iter().map(|s| s.1).collect();

    // "req 100m · lim 500m"-style reference lines ("-" when unset).
    let fmt_ref = |req: Option<f64>, lim: Option<f64>, fmt: fn(f64) -> String| {
        let r = req.map(&fmt).unwrap_or_else(|| "-".to_string());
        let l = lim.map(&fmt).unwrap_or_else(|| "-".to_string());
        format!("req {r} · lim {l}")
    };
    let cpu_ref = fmt_ref(req_cpu, lim_cpu, metrics::fmt_cpu);
    let mem_ref = fmt_ref(req_mem, lim_mem, metrics::fmt_mem);

    rsx! {
        div { class: "drawer-metrics",
            div { class: "dim node-resource-hint", "metrics.k8s.io · sampled every 15 seconds while this tab is open; samples can repeat." }
            if let Some(err) = error_value {
                div { class: "drawer-tab-error", "{err}" }
            } else if !loaded_value {
                LoadingIndicator { message: "Loading metrics…".to_string() }
            } else {
                match usage_value {
                    None => rsx! {
                        div { class: "drawer-tab-empty", "No metrics reported for this pod yet" }
                    },
                    Some(u) => rsx! {
                        div { class: "metric-block",
                            div { class: "metric-head",
                                span { class: "metric-label", "CPU" }
                                span { class: "metric-value", "{metrics::fmt_cpu(u.cpu_cores)}" }
                                span { class: "metric-ref", "{cpu_ref}" }
                            }
                            {crate::ui::metrics_page::sparkline(&cpu_series, "var(--accent)")}
                        }
                        div { class: "metric-block",
                            div { class: "metric-head",
                                span { class: "metric-label", "Memory" }
                                span { class: "metric-value", "{metrics::fmt_mem(u.mem_bytes)}" }
                                span { class: "metric-ref", "{mem_ref}" }
                            }
                            {crate::ui::metrics_page::sparkline(&mem_series, "var(--ok)")}
                        }
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(!is_about(&event(None), "Pod", "n1", "", "u1"));
        assert!(!is_about(&event(None), "Node", "n2", "", "u1"));
    }
}
