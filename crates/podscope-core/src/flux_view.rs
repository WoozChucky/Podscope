//! What the Flux pages show.

use kube::Client;
use podscope_integrations::flux::{self, ActivityRow, FluxKind, KindCounts};
use podscope_integrations::VersionCache;

use crate::rows::RowView;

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

/// How many objects are ready, as "ready/total".
pub fn counts_text(counts: &KindCounts) -> String {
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
