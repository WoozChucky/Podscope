//! What the Flux pages show.

use std::time::Duration;

use kube::Client;
use podscope_integrations::flux::{
    self, ActivityRow, FluxKind, FluxSnapshot, FluxView, KindCounts,
};
use podscope_integrations::VersionCache;

use crate::k8s::ClusterConn;
use crate::model::{Context, Model};
use crate::rows::RowView;

/// Stands for Flux on pages without anything to list.
pub const ICON: &str = "⧉";

/// Shown instead of a page when the cluster has no Flux CRDs.
pub const NOT_INSTALLED: &str = "Flux is not installed on this cluster";
pub const NOT_INSTALLED_HINT: &str =
    "No Flux CRDs were found. Install Flux (for example with `flux bootstrap`) \
     and this page will populate automatically.";

// ---------------------------------------------------------------- list ----

/// What one attempt to list a kind led to.
#[derive(Clone, Debug, PartialEq)]
pub enum Listing {
    Rows(Vec<RowView>),
    /// The cluster does not have the kind.
    NotInstalled,
    /// Why it is unknown what there is. Earlier rows can stay.
    Failed(String),
}

/// Lists the objects of a kind in all namespaces.
pub async fn list(client: &Client, versions: &VersionCache, kind: FluxKind) -> Listing {
    match flux::list(client, versions, kind).await {
        Ok(objs) => Listing::Rows(flux::rows_for(kind, &objs)),
        Err(e) if flux::is_not_found(&e) => Listing::NotInstalled,
        Err(e) => Listing::Failed(format!("{e:#}")),
    }
}

/// The current row of the object that `row` is about, if it still exists.
pub fn find_again(row: &RowView, fresh: &[RowView]) -> Option<RowView> {
    fresh
        .iter()
        .find(|r| r.name == row.name && r.namespace == row.namespace)
        .cloned()
}

/// The rows in the chosen namespaces, or in all if none is chosen, that contain
/// `filter` in any column.
pub fn visible_rows(rows: &[RowView], namespaces: &[String], filter: &str) -> Vec<RowView> {
    let q = filter.to_lowercase();
    rows.iter()
        .filter(|r| {
            if !namespaces.is_empty() && !namespaces.iter().any(|n| n == &r.namespace) {
                return false;
            }
            q.is_empty()
                || r.name.to_lowercase().contains(&q)
                || r.namespace.to_lowercase().contains(&q)
                || r.cells.iter().any(|c| c.text.to_lowercase().contains(&q))
        })
        .cloned()
        .collect()
}

// ------------------------------------------------------------ dashboard ---

/// The heading of the dashboard, and what it is about.
pub const TITLE: &str = "Flux";
pub const SUBTITLE: &str = "GitOps reconciliation status";
pub const LOADING: &str = "Loading Flux status…";

pub const ATTENTION_COLUMNS: [&str; 4] = ["Kind", "Namespace", "Name", "Message"];
pub const NO_ATTENTION: &str = "Nothing needs attention";
pub const ACTIVITY_COLUMNS: [&str; 4] = ["Age", "Type", "Object", "Message"];
pub const NO_ACTIVITY: &str = "No recent Flux activity";

/// Whether Flux does its work: numbers, what fails, and recent events.
pub struct FluxDashboard {
    conn: ClusterConn,
    snapshot: Option<FluxSnapshot>,
    /// Why the last attempt failed.
    error: Option<String>,
}

/// What the dashboard has to show.
pub enum FluxStatus<'a> {
    Loading,
    /// Why there is nothing to show yet.
    Failed(String),
    NotInstalled,
    Known(&'a FluxSnapshot),
}

/// A number that leads to the page with the objects it counts.
pub struct FluxCard {
    pub count: String,
    pub label: &'static str,
    pub view: FluxView,
}

impl FluxDashboard {
    pub fn new(conn: ClusterConn) -> Self {
        Self {
            conn,
            snapshot: None,
            error: None,
        }
    }

    /// An error only counts until there is something better to show.
    pub fn status(&self) -> FluxStatus<'_> {
        match (&self.snapshot, &self.error) {
            (Some(snapshot), _) if snapshot.installed => FluxStatus::Known(snapshot),
            (Some(_), _) => FluxStatus::NotInstalled,
            (None, Some(e)) => FluxStatus::Failed(format!("Flux status could not be read: {e}")),
            (None, None) => FluxStatus::Loading,
        }
    }
}

impl Model for FluxDashboard {
    type Message = anyhow::Result<FluxSnapshot>;
    type Request = ();

    /// Looks now and every ten seconds from then on.
    fn start(&mut self, cx: &mut Context<Self>) {
        let client = self.conn.client.clone();
        let versions = self.conn.integration_versions.clone();
        cx.start("status", move |out| async move {
            while out.send(flux::snapshot(&client, &versions).await) {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
    }

    fn update(&mut self, message: Self::Message, _: &mut Context<Self>) {
        match message {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

pub fn cards(snapshot: &FluxSnapshot) -> [FluxCard; 3] {
    let card = |counts, label, view| FluxCard {
        count: counts_text(counts),
        label,
        view,
    };
    [
        card(
            &snapshot.kustomizations,
            "Kustomizations ready",
            FluxView::Kustomizations,
        ),
        card(
            &snapshot.helm_releases,
            "Helm Releases ready",
            FluxView::HelmReleases,
        ),
        card(
            &snapshot.sources,
            "Sources ready",
            FluxView::GitRepositories,
        ),
    ]
}

/// How many objects are ready, as "ready/total".
fn counts_text(counts: &KindCounts) -> String {
    format!("{}/{}", counts.ready, counts.total)
}

/// The warning above the dashboard while something needs attention.
pub fn attention_banner(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("Degraded — 1 resource is failing reconciliation".to_string()),
        _ => Some(format!(
            "Degraded — {count} resources are failing reconciliation"
        )),
    }
}

/// The type of the event, as Kubernetes calls it.
pub fn event_type(event: &ActivityRow) -> &'static str {
    if event.warning {
        "Warning"
    } else {
        "Normal"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use podscope_kube::rows::CellView;

    fn row(namespace: &str, name: &str, cell: &str) -> RowView {
        RowView {
            namespace: namespace.into(),
            name: name.into(),
            cells: vec![CellView {
                text: cell.into(),
                class: "",
                dot: None,
            }],
            object: serde_json::Value::Null,
            ts: 0,
        }
    }

    #[test]
    fn rows_are_filtered_by_namespace_and_text() {
        let rows = [row("shop", "web", "Ready"), row("flux", "infra", "Failed")];
        let names = |namespaces: &[&str], filter: &str| {
            let namespaces: Vec<String> = namespaces.iter().map(|n| n.to_string()).collect();
            let visible = visible_rows(&rows, &namespaces, filter);
            visible.into_iter().map(|r| r.name).collect::<Vec<_>>()
        };
        assert_eq!(names(&[], ""), ["web", "infra"]);
        assert_eq!(names(&["shop"], ""), ["web"]);
        assert_eq!(names(&[], "FAIL"), ["infra"]);
        assert_eq!(names(&[], "Shop"), ["web"]);
        assert!(names(&["shop"], "infra").is_empty());
    }

    #[test]
    fn open_details_follow_their_object() {
        let old = row("shop", "web", "Unknown");
        let fresh = [row("flux", "web", "Failed"), row("shop", "web", "Ready")];
        assert_eq!(find_again(&old, &fresh).as_ref(), Some(&fresh[1]));
        assert_eq!(find_again(&old, &fresh[..1]), None);
    }

    fn snapshot(installed: bool) -> FluxSnapshot {
        FluxSnapshot {
            installed,
            kustomizations: KindCounts { ready: 1, total: 2 },
            helm_releases: KindCounts::default(),
            sources: KindCounts::default(),
            attention: Vec::new(),
            activity: Vec::new(),
        }
    }

    #[test]
    fn an_error_is_only_shown_until_there_is_a_status() {
        let mut page = FluxDashboard::new(crate::test_support::conn());
        let send = |page: &mut FluxDashboard, message| {
            page.update(message, &mut Context::default());
        };
        assert!(matches!(page.status(), FluxStatus::Loading));
        send(&mut page, Err(anyhow::anyhow!("timeout")));
        let FluxStatus::Failed(text) = page.status() else {
            panic!("the error is shown");
        };
        assert_eq!(text, "Flux status could not be read: timeout");
        send(&mut page, Ok(snapshot(true)));
        send(&mut page, Err(anyhow::anyhow!("timeout")));
        let FluxStatus::Known(known) = page.status() else {
            panic!("the status stays");
        };
        let counts = cards(known).map(|card| card.count);
        assert_eq!(counts, ["1/2", "0/0", "0/0"]);
        send(&mut page, Ok(snapshot(false)));
        assert!(matches!(page.status(), FluxStatus::NotInstalled));
    }

    #[test]
    fn the_banner_counts_what_fails() {
        assert_eq!(attention_banner(0), None);
        assert_eq!(
            attention_banner(1).unwrap(),
            "Degraded — 1 resource is failing reconciliation"
        );
        assert_eq!(
            attention_banner(2).unwrap(),
            "Degraded — 2 resources are failing reconciliation"
        );
    }
}
