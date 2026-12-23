//! Live watches: resource tables follow the API server's watch stream
//! instead of polling, so creates/updates/deletes show up immediately.
//!
//! [`watch_page`] drives a managed [`kube::runtime::watcher`] per page and
//! pushes every change through a [`RowDelta`] callback. The initial list is
//! delivered by the watcher itself as a single RV-consistent
//! [`RowDelta::Replace`]; later re-lists (resource-version expiry) do the
//! same, so the table is never left half-updated.

use std::mem;

use anyhow::Result;
use kube::api::{Api, Resource, ResourceExt};
use kube::Client;
use serde::de::DeserializeOwned;

use crate::rows::{self, RowView};
use crate::ResourceKind;

/// A change to a resource table, pushed by [`watch_page`].
#[derive(Clone, Debug)]
pub enum RowDelta {
    /// An object was created or updated.
    Upsert(RowView),
    /// An object was deleted.
    Delete { namespace: String, name: String },
    /// A complete, resource-version-consistent re-list: the initial list and
    /// every re-list after a resource-version expiry. Replaces the table.
    Replace(Vec<RowView>),
}

/// Marks a watch failure caused by RBAC (401/403): the user may list but not
/// watch, so the caller falls back to polling.
#[derive(Debug)]
pub struct WatchDenied(pub anyhow::Error);

impl std::fmt::Display for WatchDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for WatchDenied {}

/// Apply one delta to a row table, keeping the page's ordering: events
/// newest-first by occurrence time, every other kind by (namespace, name).
pub fn apply_delta(rows: &mut Vec<RowView>, page: &ResourceKind, delta: RowDelta) {
    match delta {
        RowDelta::Replace(list) => {
            *rows = list;
            sort_rows(rows, page);
        }
        RowDelta::Delete { namespace, name } => {
            rows.retain(|r| !(r.namespace == namespace && r.name == name));
        }
        RowDelta::Upsert(row) => {
            if *page == ResourceKind::Events {
                // The same event updated in place (series counter bumped,
                // later observation): drop the stale copy, then re-insert by
                // time so the ordering survives the update.
                rows.retain(|r| !(r.namespace == row.namespace && r.name == row.name));
                let i = rows.partition_point(|r| r.ts >= row.ts);
                rows.insert(i, row);
            } else {
                let key = (row.namespace.as_str(), row.name.as_str());
                match rows.binary_search_by(|r| (r.namespace.as_str(), r.name.as_str()).cmp(&key)) {
                    Ok(i) => rows[i] = row,
                    Err(i) => rows.insert(i, row),
                }
            }
        }
    }
}

/// Order a freshly-listed table the way [`rows::fetch_rows`] would: events
/// newest-first, every other kind by (namespace, name).
fn sort_rows(rows: &mut [RowView], page: &ResourceKind) {
    if *page == ResourceKind::Events {
        rows.sort_by_key(|row| std::cmp::Reverse(row.ts));
    } else {
        rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    }
}

/// Watch `page` for changes, pushing every change through `on_delta`.
///
/// Runs until the future is dropped (the page remounts or an action calls
/// `restart()`). Returns `Ok(())` immediately for pages without a table.
/// On RBAC denial (401/403) returns [`WatchDenied`] so the caller can fall
/// back to polling; any other failure is transient and the caller retries
/// with backoff.
pub async fn watch_page(
    client: &Client,
    page: &ResourceKind,
    discovery: &crate::discovery::DiscoveryCache,
    mut on_delta: impl FnMut(RowDelta),
) -> Result<()> {
    let result = match page {
        ResourceKind::Pods => {
            let api: Api<k8s_openapi::api::core::v1::Pod> = Api::all(client.clone());
            run_watcher(api, rows::pod_row, &mut on_delta).await
        }
        ResourceKind::Deployments => {
            let api: Api<k8s_openapi::api::apps::v1::Deployment> = Api::all(client.clone());
            run_watcher(api, rows::deployment_row, &mut on_delta).await
        }
        ResourceKind::StatefulSets => {
            let api: Api<k8s_openapi::api::apps::v1::StatefulSet> = Api::all(client.clone());
            run_watcher(api, rows::stateful_set_row, &mut on_delta).await
        }
        ResourceKind::DaemonSets => {
            let api: Api<k8s_openapi::api::apps::v1::DaemonSet> = Api::all(client.clone());
            run_watcher(api, rows::daemon_set_row, &mut on_delta).await
        }
        ResourceKind::ReplicaSets => {
            let api: Api<k8s_openapi::api::apps::v1::ReplicaSet> = Api::all(client.clone());
            run_watcher(api, rows::replica_set_row, &mut on_delta).await
        }
        ResourceKind::Jobs => {
            let api: Api<k8s_openapi::api::batch::v1::Job> = Api::all(client.clone());
            run_watcher(api, rows::job_row, &mut on_delta).await
        }
        ResourceKind::CronJobs => {
            let api: Api<k8s_openapi::api::batch::v1::CronJob> = Api::all(client.clone());
            run_watcher(api, rows::cron_job_row, &mut on_delta).await
        }
        ResourceKind::HPAs => {
            // autoscaling/v2 when the server serves it, v1 on clusters that
            // predate it — the same fallback as `rows::fetch_rows`.
            use k8s_openapi::api::autoscaling::v2::HorizontalPodAutoscaler;
            let api: Api<HorizontalPodAutoscaler> = Api::all(client.clone());
            match run_watcher(api, rows::hpa_v2_row, &mut on_delta).await {
                Err(e) if watcher_status_code(&e) == Some(404) => {
                    use k8s_openapi::api::autoscaling::v1::HorizontalPodAutoscaler;
                    let api: Api<HorizontalPodAutoscaler> = Api::all(client.clone());
                    run_watcher(api, rows::hpa_v1_row, &mut on_delta).await
                }
                r => r,
            }
        }
        ResourceKind::ConfigMaps => {
            let api: Api<k8s_openapi::api::core::v1::ConfigMap> = Api::all(client.clone());
            run_watcher(api, rows::config_map_row, &mut on_delta).await
        }
        ResourceKind::Secrets => {
            let api: Api<k8s_openapi::api::core::v1::Secret> = Api::all(client.clone());
            run_watcher(api, rows::secret_row, &mut on_delta).await
        }
        ResourceKind::Services => {
            let api: Api<k8s_openapi::api::core::v1::Service> = Api::all(client.clone());
            run_watcher(api, rows::service_row, &mut on_delta).await
        }
        ResourceKind::Ingresses => {
            let api: Api<k8s_openapi::api::networking::v1::Ingress> = Api::all(client.clone());
            run_watcher(api, rows::ingress_row, &mut on_delta).await
        }
        ResourceKind::PersistentVolumes => {
            let api: Api<k8s_openapi::api::core::v1::PersistentVolume> = Api::all(client.clone());
            run_watcher(api, rows::pv_row, &mut on_delta).await
        }
        ResourceKind::PersistentVolumeClaims => {
            let api: Api<k8s_openapi::api::core::v1::PersistentVolumeClaim> =
                Api::all(client.clone());
            run_watcher(api, rows::pvc_row, &mut on_delta).await
        }
        ResourceKind::Nodes => {
            let api: Api<k8s_openapi::api::core::v1::Node> = Api::all(client.clone());
            run_watcher(api, rows::node_row, &mut on_delta).await
        }
        ResourceKind::Events => {
            let api: Api<k8s_openapi::api::core::v1::Event> = Api::all(client.clone());
            run_watcher(api, rows::event_row, &mut on_delta).await
        }
        ResourceKind::Generic(id) => {
            let Some(entry) = discovery.entry_for_id(id) else {
                return Err(anyhow::anyhow!("no discovery entry for {id}"));
            };
            let api: Api<kube::api::DynamicObject> =
                Api::all_with(client.clone(), &entry.api_resource());
            let columns = rows::effective_columns(&entry);
            run_watcher(
                api,
                move |obj: &kube::api::DynamicObject| rows::generic_row(obj, &entry, &columns),
                &mut on_delta,
            )
            .await
        }
    };
    match result {
        Ok(()) => Ok(()),
        Err(e) => {
            // 401/403: RBAC denies the watch (the list may still work) —
            // the caller falls back to polling. Anything else is transient.
            if matches!(watcher_status_code(&e), Some(401) | Some(403)) {
                Err(WatchDenied(anyhow::anyhow!("{e:#}")).into())
            } else {
                Err(anyhow::anyhow!("{e:#}"))
            }
        }
    }
}

/// Drive the managed watcher for one kind until it errors or ends.
///
/// The initial list arrives as `Init` + `InitApply`… + `InitDone` and is
/// buffered, then delivered as a single [`RowDelta::Replace`] (one
/// RV-consistent snapshot); later re-lists repeat that. Watch events map to
/// Upsert/Delete. The first error ends the run — the caller decides between
/// a backoff retry and the polling fallback.
async fn run_watcher<K, M>(
    api: Api<K>,
    mapper: M,
    on_delta: &mut impl FnMut(RowDelta),
) -> std::result::Result<(), kube::runtime::watcher::Error>
where
    K: Resource + Clone + DeserializeOwned + std::fmt::Debug + Send + 'static,
    M: Fn(&K) -> RowView,
{
    use futures::StreamExt;
    use kube::runtime::watcher::Event;

    let mut stream = Box::pin(kube::runtime::watcher(api, Default::default()));
    let mut buf: Vec<RowView> = Vec::new();
    loop {
        let Some(item) = stream.next().await else {
            // The managed watcher never ends on its own; treat an end as a
            // clean stop.
            return Ok(());
        };
        match item {
            Ok(Event::Apply(obj)) => on_delta(RowDelta::Upsert(mapper(&obj))),
            Ok(Event::Delete(obj)) => on_delta(RowDelta::Delete {
                namespace: obj.namespace().unwrap_or_default(),
                name: obj.name_any(),
            }),
            Ok(Event::Init) => buf.clear(),
            Ok(Event::InitApply(obj)) => buf.push(mapper(&obj)),
            Ok(Event::InitDone) => on_delta(RowDelta::Replace(mem::take(&mut buf))),
            Err(e) => return Err(e),
        }
    }
}

/// The HTTP status code behind a watcher error, if any (for the autoscaling
/// v2→v1 fallback and the 401/403 polling fallback).
fn watcher_status_code(e: &kube::runtime::watcher::Error) -> Option<u16> {
    use kube::runtime::watcher::Error as WErr;
    match e {
        WErr::InitialListFailed(inner)
        | WErr::WatchStartFailed(inner)
        | WErr::WatchFailed(inner) => kube_status_code(inner),
        WErr::WatchError(status) => Some(status.code),
        WErr::NoResourceVersion => None,
    }
}

fn kube_status_code(e: &kube::Error) -> Option<u16> {
    match e {
        kube::Error::Api(status) => Some(status.code),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(ns: &str, name: &str, ts: i64) -> RowView {
        RowView {
            namespace: ns.into(),
            name: name.into(),
            cells: vec![],
            object: json!({}),
            ts,
        }
    }

    fn names(rows: &[RowView]) -> Vec<&str> {
        rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn replace_replaces_and_sorts() {
        let mut rows = vec![row("ns", "z", 0), row("ns", "a", 0)];
        apply_delta(
            &mut rows,
            &ResourceKind::Pods,
            RowDelta::Replace(vec![row("ns", "b", 0), row("ns", "a", 0)]),
        );
        assert_eq!(names(&rows), ["a", "b"]);
    }

    #[test]
    fn upsert_inserts_in_key_order() {
        // The table is kept sorted by (namespace, name); the watcher's
        // initial Replace establishes that order and every delta preserves
        // it, so binary insert is valid.
        let mut rows = vec![row("a", "z", 0), row("b", "x", 0)];
        // (a, m) sorts between (a, z) and (b, x).
        apply_delta(
            &mut rows,
            &ResourceKind::Pods,
            RowDelta::Upsert(row("a", "m", 0)),
        );
        assert_eq!(names(&rows), ["m", "z", "x"]);
        // A name that sorts before everything lands first.
        apply_delta(
            &mut rows,
            &ResourceKind::Pods,
            RowDelta::Upsert(row("a", "aa", 0)),
        );
        assert_eq!(names(&rows), ["aa", "m", "z", "x"]);
    }

    #[test]
    fn upsert_replaces_existing_key() {
        let mut rows = vec![row("ns", "a", 0)];
        apply_delta(
            &mut rows,
            &ResourceKind::Pods,
            RowDelta::Upsert(row("ns", "a", 0)),
        );
        assert_eq!(rows.len(), 1);
        // Same key in a different namespace is a different row.
        apply_delta(
            &mut rows,
            &ResourceKind::Pods,
            RowDelta::Upsert(row("other", "a", 0)),
        );
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn delete_removes_row() {
        let mut rows = vec![row("ns", "a", 0), row("ns", "b", 0)];
        apply_delta(
            &mut rows,
            &ResourceKind::Pods,
            RowDelta::Delete {
                namespace: "ns".into(),
                name: "a".into(),
            },
        );
        assert_eq!(names(&rows), ["b"]);
        // Deleting something absent is a no-op.
        apply_delta(
            &mut rows,
            &ResourceKind::Pods,
            RowDelta::Delete {
                namespace: "ns".into(),
                name: "gone".into(),
            },
        );
        assert_eq!(names(&rows), ["b"]);
    }

    #[test]
    fn events_replace_sorts_newest_first() {
        let mut rows = vec![row("", "stale", 0)];
        apply_delta(
            &mut rows,
            &ResourceKind::Events,
            RowDelta::Replace(vec![row("", "old", 100), row("", "new", 300)]),
        );
        assert_eq!(names(&rows), ["new", "old"]);
    }

    #[test]
    fn event_upsert_repositions_by_ts() {
        // Newest first: b (200) before a (100).
        let mut rows = vec![row("", "b", 200), row("", "a", 100)];
        // An updated event (later observation) moves to its new time slot.
        apply_delta(
            &mut rows,
            &ResourceKind::Events,
            RowDelta::Upsert(row("", "a", 300)),
        );
        assert_eq!(names(&rows), ["a", "b"]);
        // A brand-new event slots in by time.
        apply_delta(
            &mut rows,
            &ResourceKind::Events,
            RowDelta::Upsert(row("", "c", 150)),
        );
        assert_eq!(names(&rows), ["a", "b", "c"]);
    }
}
