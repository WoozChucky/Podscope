//! Live watches: resource tables follow the API server's watch stream
//! instead of polling, so creates/updates/deletes show up immediately.
//!
//! [`watch_page`] drives a managed [`kube::runtime::watcher`] per page and
//! pushes every change through a [`RowDelta`] callback. The initial list is
//! delivered by the watcher itself as a single RV-consistent
//! [`RowDelta::Replace`]; later re-lists (resource-version expiry) do the
//! same, so the table is never left half-updated.

use std::collections::BTreeMap;
use std::mem;
use std::time::Duration;

use anyhow::Result;
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::LabelSelector;
use kube::api::{Api, ListParams, Resource, ResourceExt};
use kube::core::Selector;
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

/// Follows the Pods that a selector picks, by name, until it is cancelled. All
/// of them are passed on after every change.
///
/// Like the tables, it reads them every five seconds if watching is not
/// allowed, and tries again after any other error. An error is passed on if
/// there was no answer since the one before.
pub async fn follow_pods(
    client: &Client,
    namespace: &str,
    selector: &LabelSelector,
    mut on_change: impl FnMut(Result<&BTreeMap<String, Pod>>),
) {
    let selector = match Selector::try_from(selector.clone()) {
        Ok(selector) => selector,
        Err(e) => return on_change(Err(e.into())),
    };
    let api: Api<Pod> = Api::namespaced(client.clone(), namespace);
    let mut pause = Duration::from_secs(1);
    loop {
        let mut answered = false;
        let passed_on = |pods: &BTreeMap<String, Pod>| {
            answered = true;
            on_change(Ok(pods));
        };
        let Err(e) = watch_pods(api.clone(), &selector, passed_on).await else {
            return;
        };
        if matches!(watcher_status_code(&e), Some(401 | 403)) {
            break;
        }
        if answered {
            pause = Duration::from_secs(1);
        } else {
            on_change(Err(anyhow::anyhow!("{e:#}")));
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(30));
    }
    loop {
        match api
            .list(&ListParams::default().labels_from(&selector))
            .await
        {
            Ok(list) => {
                let named = list.items.into_iter().map(|pod| (pod.name_any(), pod));
                on_change(Ok(&named.collect()));
            }
            Err(e) => on_change(Err(crate::manifest::explain(e))),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Ends with the first error.
async fn watch_pods(
    api: Api<Pod>,
    selector: &Selector,
    mut on_change: impl FnMut(&BTreeMap<String, Pod>),
) -> std::result::Result<(), kube::runtime::watcher::Error> {
    use futures::TryStreamExt;
    use kube::runtime::watcher::{self, Event};

    let config = watcher::Config::default().labels_from(selector);
    let mut stream = Box::pin(watcher::watcher(api, config));
    let (mut pods, mut listed) = (BTreeMap::new(), BTreeMap::new());
    while let Some(event) = stream.try_next().await? {
        match event {
            Event::Apply(pod) => drop(pods.insert(pod.name_any(), pod)),
            Event::Delete(pod) => drop(pods.remove(&pod.name_any())),
            Event::Init => {
                listed.clear();
                continue;
            }
            Event::InitApply(pod) => {
                listed.insert(pod.name_any(), pod);
                continue;
            }
            Event::InitDone => pods = mem::take(&mut listed),
        }
        on_change(&pods);
    }
    Ok(())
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

    /// An API server where watching is allowed or not. Returns the number of each
    /// time that the Pods were passed on, with their names, and what was asked.
    async fn followed(may_watch: bool, times: usize) -> (Vec<Vec<String>>, Vec<String>) {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::{Arc, Mutex};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let requests = asked.clone();
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                lines.find(|line| line.as_ref().unwrap().is_empty());
                let pod = |name: &str| {
                    let version = json!({"name": name, "resourceVersion": "2"});
                    json!({"apiVersion": "v1", "kind": "Pod", "metadata": version})
                };
                let is_watch = request.contains("watch=");
                requests.lock().unwrap().push(request);
                let (status, body) = match (is_watch, may_watch) {
                    (true, false) => (
                        "403 Forbidden",
                        json!({"kind": "Status", "status": "Failure", "code": 403,
                            "reason": "Forbidden", "message": "no"})
                        .to_string(),
                    ),
                    (true, true) => {
                        let added = json!({"type": "ADDED", "object": pod("web-2")});
                        let deleted = json!({"type": "DELETED", "object": pod("web-1")});
                        ("200 OK", format!("{added}\n{deleted}\n"))
                    }
                    (false, _) => (
                        "200 OK",
                        json!({"apiVersion": "v1", "kind": "PodList",
                            "metadata": {"resourceVersion": "1"}, "items": [pod("web-1")]})
                        .to_string(),
                    ),
                };
                // The answer to a watch does not end.
                let length = match is_watch && may_watch {
                    true => String::new(),
                    false => format!("Content-Length: {}\r\n", body.len()),
                };
                let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{length}\r\n");
                socket.write_all(head.as_bytes()).unwrap();
                socket.write_all(body.as_bytes()).unwrap();
                if is_watch {
                    open.push(socket);
                }
            }
        });
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let config = kube::Config::new(address.parse().unwrap());
        let client = Client::try_from(config).unwrap();
        let selector: LabelSelector =
            serde_json::from_value(json!({"matchLabels": {"app": "web"}})).unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let on_change = move |pods: Result<&BTreeMap<String, Pod>>| {
            sender
                .send(pods.unwrap().keys().cloned().collect())
                .unwrap();
        };
        let follow = follow_pods(&client, "shop", &selector, on_change);
        let mut seen = Vec::new();
        let read = async {
            while seen.len() < times {
                seen.push(receiver.recv().await.unwrap());
            }
        };
        tokio::select! {
            _ = follow => panic!("it does not end by itself"),
            _ = read => {}
        }
        let asked = asked.lock().unwrap().clone();
        (seen, asked)
    }

    #[tokio::test]
    async fn pods_of_a_selector_are_followed() {
        let (seen, asked) = followed(true, 3).await;
        assert_eq!(seen, [vec!["web-1"], vec!["web-1", "web-2"], vec!["web-2"]]);
        assert!(asked.iter().all(|request| {
            request.contains("/namespaces/shop/pods") && request.contains("labelSelector=app%3Dweb")
        }));
    }

    #[tokio::test]
    async fn pods_are_listed_when_they_may_not_be_watched() {
        let (seen, _) = followed(false, 2).await;
        assert_eq!(seen, [["web-1"], ["web-1"]]);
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
