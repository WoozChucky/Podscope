//! What the Overview shows about a cluster.

use k8s_openapi::api::core::v1::Event;
use kube::{Api, Client};
use podscope_observability::capacity::{self, NodeCapacity};

use crate::cluster_issues::{self, IssueRow};
use crate::page::Page;
use crate::rows;

#[derive(Clone, Default)]
pub struct Snapshot {
    pub pods_running: usize,
    pub pods_pending: usize,
    pub pods_failed: usize,
    pub pods_other: usize,
    pub nodes_total: usize,
    pub nodes_ready: usize,
    pub capacity: Vec<NodeCapacity>,
    pub counts: Vec<(Page, usize)>,
    /// The cluster's issues; `None` until the first snapshot lands (the
    /// card then shows its loading state).
    pub issues: Option<Vec<IssueRow>>,
    /// Whether the events/nodes sources failed.
    pub issues_failed: bool,
}

pub async fn fetch_snapshot(client: &Client) -> anyhow::Result<Snapshot> {
    let pods: Api<k8s_openapi::api::core::v1::Pod> = Api::all(client.clone());
    let nodes: Api<k8s_openapi::api::core::v1::Node> = Api::all(client.clone());
    let events: Api<Event> = Api::all(client.clone());

    let mut s = Snapshot::default();
    // Pods and nodes feed the cards above, so their failures surface in the
    // page error banner; the events list only feeds the issues card, so a
    // failing events list sets `issues_failed` instead.
    let params = Default::default();
    let (pod_list, node_list, event_list) = tokio::join!(
        pods.list(&params),
        nodes.list(&params),
        events.list(&params),
    );
    let pod_items = pod_list?.items;
    let node_items = node_list?.items;
    s.issues_failed = event_list.is_err();
    let event_items = event_list.map(|l| l.items).unwrap_or_default();

    for pod in &pod_items {
        let phase = pod.status.as_ref().and_then(|st| st.phase.as_deref());
        match phase {
            Some("Running") => s.pods_running += 1,
            Some("Pending") => s.pods_pending += 1,
            Some("Failed") => s.pods_failed += 1,
            _ => s.pods_other += 1,
        }
    }
    s.capacity = capacity::of(&node_items, &pod_items);
    s.nodes_total = node_items.len();
    s.nodes_ready = node_items
        .iter()
        .filter(|n| {
            n.status
                .as_ref()
                .map(|st| {
                    st.conditions
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .any(|c| c.type_ == "Ready" && c.status == "True")
                })
                .unwrap_or(false)
        })
        .count();

    s.issues = Some(cluster_issues::current_issues(
        &node_items,
        &pod_items,
        &event_items,
    ));
    s.counts = rows::count_kinds(client).await;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_cache::ViewCache;

    #[test]
    fn overview_cache_restores_and_replaces_last_snapshot_per_connection() {
        let cache = ViewCache::default();
        let other = ViewCache::default();
        assert!(cache.overview().is_none());
        cache.set_overview(Snapshot {
            pods_running: 3,
            nodes_total: 1,
            ..Snapshot::default()
        });
        assert_eq!(cache.clone().overview().unwrap().pods_running, 3);
        assert!(other.overview().is_none());
        cache.set_overview(Snapshot {
            pods_running: 0,
            nodes_total: 2,
            ..Snapshot::default()
        });
        let refreshed = cache.overview().unwrap();
        assert_eq!(refreshed.pods_running, 0);
        assert_eq!(refreshed.nodes_total, 2);
    }
}
