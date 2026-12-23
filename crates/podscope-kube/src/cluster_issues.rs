//! What needs attention in the cluster now: node conditions that report a
//! problem, and warning events about objects that still have one.
//!
//! References:
//! - <https://kubernetes.io/docs/reference/node/node-status/#condition>
//! - <https://kubernetes.io/docs/concepts/workloads/pods/pod-lifecycle/>
//! - <https://kubernetes.io/docs/concepts/scheduling-eviction/pod-priority-preemption/>

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use k8s_openapi::api::core::v1::{Event, Node, NodeCondition, ObjectReference, Pod};
use kube::api::ListParams;
use kube::{Api, Client};

use crate::rows::format_age;

/// One line of the overview's warnings card.
#[derive(Clone, Debug, PartialEq)]
pub struct IssueRow {
    /// What is wrong, in one word: "NotReady", a node condition type, or the
    /// event's reason.
    pub kind: String,
    /// API group of the affected object, empty for the core API.
    pub object_group: String,
    /// Kind of the affected object, e.g. "Pod".
    pub object_kind: String,
    pub name: String,
    /// Empty for cluster-scoped objects.
    pub namespace: String,
    pub message: String,
    /// When the condition last changed or the event was last seen.
    pub created_unix: Option<i64>,
}

impl IssueRow {
    pub fn age(&self) -> String {
        format_age(self.created_unix)
    }
}

/// All current issues: nodes first, then events, each newest first.
pub fn current_issues(nodes: &[Node], pods: &[Pod], events: &[Event]) -> Vec<IssueRow> {
    let mut issues: Vec<IssueRow> = nodes.iter().flat_map(node_issues).collect();
    sort_newest_first(&mut issues);

    let mut from_events = event_issues(pods, events);
    sort_newest_first(&mut from_events);
    issues.extend(from_events);
    issues
}

/// Ties are broken by identity, so rows do not trade places between
/// refreshes.
fn sort_newest_first(issues: &mut [IssueRow]) {
    issues.sort_by(|a, b| {
        let rank = |issue: &IssueRow| Reverse(issue.created_unix);
        let identity = |issue: &IssueRow| {
            [
                issue.namespace.clone(),
                issue.name.clone(),
                issue.object_kind.clone(),
                issue.kind.clone(),
            ]
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| identity(a).cmp(&identity(b)))
    });
}

fn node_issues(node: &Node) -> Vec<IssueRow> {
    let conditions = node
        .status
        .as_ref()
        .and_then(|s| s.conditions.as_deref())
        .unwrap_or_default();
    let issue = |kind: &str, message: String, since: Option<i64>| IssueRow {
        kind: kind.to_string(),
        object_group: String::new(),
        object_kind: "Node".to_string(),
        name: node.metadata.name.clone().unwrap_or_default(),
        namespace: String::new(),
        message,
        created_unix: since,
    };

    let mut issues: Vec<IssueRow> = conditions
        .iter()
        .filter_map(|condition| {
            let (kind, fallback) = node_problem(condition)?;
            let message = first_text([&condition.message, &condition.reason])
                .unwrap_or(fallback)
                .to_string();
            let since = condition
                .last_transition_time
                .as_ref()
                .map(|t| t.0.as_second());
            Some(issue(kind, message, since))
        })
        .collect();
    if !conditions.iter().any(|c| c.type_ == "Ready") {
        let since = node.metadata.creation_timestamp.as_ref();
        issues.push(issue(
            "NotReady",
            "The node has not reported whether it is ready".to_string(),
            since.map(|t| t.0.as_second()),
        ));
    }
    issues
}

/// Label and default message when a condition is one of the documented node
/// problems. Other condition types have no defined meaning and are ignored.
fn node_problem(condition: &NodeCondition) -> Option<(&'static str, &'static str)> {
    let is_true = condition.status == "True";
    match condition.type_.as_str() {
        "Ready" if !is_true => Some(("NotReady", "The node is not ready")),
        "DiskPressure" if is_true => Some(("DiskPressure", "The node is low on disk space")),
        "MemoryPressure" if is_true => Some(("MemoryPressure", "The node is low on memory")),
        "PIDPressure" if is_true => Some(("PIDPressure", "The node runs too many processes")),
        "NetworkUnavailable" if is_true => Some((
            "NetworkUnavailable",
            "The node's network is not configured correctly",
        )),
        _ => None,
    }
}

/// The latest relevant warning of each object.
fn event_issues(pods: &[Pod], events: &[Event]) -> Vec<IssueRow> {
    let pods: HashMap<(&str, &str), &Pod> = pods
        .iter()
        .map(|pod| {
            let namespace = pod.metadata.namespace.as_deref().unwrap_or_default();
            let name = pod.metadata.name.as_deref().unwrap_or_default();
            ((namespace, name), pod)
        })
        .collect();

    let mut latest: HashMap<ObjectKey, &Event> = HashMap::new();
    for event in events.iter().filter(|e| is_warning(e)) {
        let object = &event.involved_object;
        let key = ObjectKey::of(object);
        if key.is_pod() {
            let pod = pods.get(&(key.namespace, key.name));
            if !pod.is_some_and(|pod| pod_event_matters(pod, object)) {
                continue;
            }
        }
        latest
            .entry(key)
            .and_modify(|kept| {
                if last_seen(event) > last_seen(kept) {
                    *kept = event;
                }
            })
            .or_insert(event);
    }

    latest
        .into_iter()
        .map(|(object, event)| IssueRow {
            kind: first_text([&event.reason]).unwrap_or("Warning").to_string(),
            object_group: object.group.to_string(),
            object_kind: object.kind.to_string(),
            name: object.name.to_string(),
            namespace: object.namespace.to_string(),
            message: first_text([&event.message, &event.reason])
                .unwrap_or_default()
                .to_string(),
            created_unix: last_seen(event),
        })
        .collect()
}

/// Identity of an event's object. Not the UID: some components fill in a
/// different one for the same object, or none.
#[derive(PartialEq, Eq, Hash)]
struct ObjectKey<'a> {
    group: &'a str,
    kind: &'a str,
    namespace: &'a str,
    name: &'a str,
}

impl<'a> ObjectKey<'a> {
    fn of(object: &'a ObjectReference) -> Self {
        // "apps/v1" has a group, the core API's "v1" has none.
        let api_version = object.api_version.as_deref().unwrap_or_default();
        Self {
            group: api_version.split_once('/').map_or("", |(group, _)| group),
            kind: object.kind.as_deref().unwrap_or_default(),
            namespace: object.namespace.as_deref().unwrap_or_default(),
            name: object.name.as_deref().unwrap_or_default(),
        }
    }

    fn is_pod(&self) -> bool {
        self.group.is_empty() && self.kind == "Pod"
    }
}

/// Whether a warning about `object` still says something about `pod`, the
/// existing pod with that name.
fn pod_event_matters(pod: &Pod, object: &ObjectReference) -> bool {
    // Checked before the UID, because the control plane's static pods have
    // another UID in kubelet events than in the API.
    if is_system_critical(pod) {
        return true;
    }
    let about_replaced_pod = match (&object.uid, &pod.metadata.uid) {
        (Some(event_uid), Some(pod_uid)) => !event_uid.is_empty() && event_uid != pod_uid,
        _ => false,
    };
    !about_replaced_pod && !is_healthy(pod)
}

fn is_system_critical(pod: &Pod) -> bool {
    let class = pod
        .spec
        .as_ref()
        .and_then(|s| s.priority_class_name.as_deref());
    matches!(
        class,
        Some("system-cluster-critical" | "system-node-critical")
    )
}

/// Completed, or running and ready.
fn is_healthy(pod: &Pod) -> bool {
    let Some(status) = &pod.status else {
        return false;
    };
    match status.phase.as_deref() {
        Some("Succeeded") => true,
        Some("Running") => status
            .conditions
            .iter()
            .flatten()
            .any(|c| c.type_ == "Ready" && c.status == "True"),
        _ => false,
    }
}

fn is_warning(event: &Event) -> bool {
    event.type_.as_deref() == Some("Warning")
}

/// The most recent time recorded on the event. Which fields are set depends
/// on the API the reporting component uses.
pub fn last_seen(event: &Event) -> Option<i64> {
    let series = event.series.as_ref();
    [
        series
            .and_then(|s| s.last_observed_time.as_ref())
            .map(|t| t.0.as_second()),
        event.last_timestamp.as_ref().map(|t| t.0.as_second()),
        event.event_time.as_ref().map(|t| t.0.as_second()),
        event.first_timestamp.as_ref().map(|t| t.0.as_second()),
    ]
    .into_iter()
    .flatten()
    .max()
}

/// The first of `texts` that is set and not blank.
fn first_text<const N: usize>(texts: [&Option<String>; N]) -> Option<&str> {
    texts
        .into_iter()
        .flatten()
        .map(|text| text.trim())
        .find(|text| !text.is_empty())
}

/// UIDs of the objects that have at least one warning event. Empty when the
/// events cannot be listed, so callers can treat this as optional detail.
pub async fn uids_with_warnings(client: &Client) -> HashSet<String> {
    let api: Api<Event> = Api::all(client.clone());
    let warnings_only = ListParams::default().fields("type=Warning");
    match api.list(&warnings_only).await {
        Ok(list) => warning_uids(&list.items),
        Err(_) => HashSet::new(),
    }
}

fn warning_uids(events: &[Event]) -> HashSet<String> {
    events
        .iter()
        .filter(|event| is_warning(event))
        .filter_map(|event| event.involved_object.uid.clone())
        .filter(|uid| !uid.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn node(name: &str, conditions: Value) -> Node {
        serde_json::from_value(json!({
            "metadata": {"name": name, "creationTimestamp": "2026-01-01T00:00:00Z"},
            "status": {"conditions": conditions}
        }))
        .unwrap()
    }

    fn pod(name: &str, phase: &str, ready: &str) -> Pod {
        serde_json::from_value(json!({
            "metadata": {"name": name, "namespace": "shop", "uid": format!("uid-{name}")},
            "status": {"phase": phase, "conditions": [{"type": "Ready", "status": ready}]}
        }))
        .unwrap()
    }

    fn event_about(kind: &str, name: &str, message: &str, last: &str) -> Event {
        serde_json::from_value(json!({
            "metadata": {"name": format!("{name}.1"), "namespace": "shop"},
            "type": "Warning",
            "reason": "BackOff",
            "message": message,
            "lastTimestamp": last,
            "involvedObject": {
                "kind": kind, "name": name, "namespace": "shop", "uid": format!("uid-{name}")
            }
        }))
        .unwrap()
    }

    fn unix(text: &str) -> Option<i64> {
        let time: k8s_openapi::apimachinery::pkg::apis::meta::v1::Time =
            serde_json::from_value(json!(text)).unwrap();
        Some(time.0.as_second())
    }

    const T1: &str = "2026-01-02T10:00:00Z";
    const T2: &str = "2026-01-02T11:00:00Z";
    const T3: &str = "2026-01-02T12:00:00Z";

    #[test]
    fn not_ready_node_is_an_issue_aged_by_its_transition() {
        let nodes = [node(
            "n1",
            json!([{
                "type": "Ready", "status": "False", "reason": "KubeletNotReady",
                "message": "network plugin is not ready",
                "lastHeartbeatTime": T3, "lastTransitionTime": T1
            }]),
        )];
        assert_eq!(
            current_issues(&nodes, &[], &[]),
            vec![IssueRow {
                kind: "NotReady".into(),
                object_group: String::new(),
                object_kind: "Node".into(),
                name: "n1".into(),
                namespace: String::new(),
                message: "network plugin is not ready".into(),
                created_unix: unix(T1),
            }]
        );
    }

    #[test]
    fn unreachable_or_unreported_node_is_not_ready() {
        let nodes = [
            node("lost", json!([{"type": "Ready", "status": "Unknown"}])),
            node("silent", json!([])),
        ];
        let issues = current_issues(&nodes, &[], &[]);
        assert_eq!(issues.len(), 2);
        assert!(issues
            .iter()
            .all(|i| i.kind == "NotReady" && !i.message.is_empty()));
    }

    #[test]
    fn documented_node_problems_are_reported_and_others_ignored() {
        let nodes = [node(
            "n1",
            json!([
                {"type": "Ready", "status": "True"},
                {"type": "DiskPressure", "status": "True", "lastTransitionTime": T1},
                {"type": "MemoryPressure", "status": "True", "lastTransitionTime": T2},
                {"type": "PIDPressure", "status": "False"},
                {"type": "NetworkUnavailable", "status": "True", "lastTransitionTime": T3},
                {"type": "VendorSpecific", "status": "True", "lastTransitionTime": T3}
            ]),
        )];
        let issues = current_issues(&nodes, &[], &[]);
        let kinds: Vec<&str> = issues.iter().map(|i| i.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["NetworkUnavailable", "MemoryPressure", "DiskPressure"]
        );
    }

    #[test]
    fn repeated_events_for_one_object_give_one_row_with_the_latest() {
        let pods = [pod("api", "Running", "False")];
        let events = [
            event_about("Pod", "api", "first", T1),
            event_about("Pod", "api", "latest", T3),
            event_about("Pod", "api", "middle", T2),
        ];
        let issues = current_issues(&[], &pods, &events);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].message, "latest");
        assert_eq!(issues[0].kind, "BackOff");
        assert_eq!(issues[0].object_kind, "Pod");
        assert_eq!(issues[0].namespace, "shop");
        assert_eq!(issues[0].created_unix, unix(T3));
    }

    #[test]
    fn normal_events_are_ignored() {
        let mut event = event_about("Deployment", "web", "scaled up", T1);
        event.type_ = Some("Normal".into());
        assert!(current_issues(&[], &[], &[event]).is_empty());
    }

    #[test]
    fn recovered_pod_is_left_out() {
        let pods = [pod("api", "Running", "True")];
        let events = [event_about("Pod", "api", "probe failed", T1)];
        assert!(current_issues(&[], &pods, &events).is_empty());
    }

    #[test]
    fn completed_pod_is_left_out() {
        let pods = [pod("job", "Succeeded", "False")];
        let events = [event_about("Pod", "job", "probe failed", T1)];
        assert!(current_issues(&[], &pods, &events).is_empty());
    }

    #[test]
    fn deleted_or_replaced_pod_is_left_out() {
        let events = [event_about("Pod", "db-0", "back-off", T1)];
        assert!(current_issues(&[], &[], &events).is_empty());

        // Same name, different object: the event is about the old pod.
        let mut replacement = pod("db-0", "Pending", "False");
        replacement.metadata.uid = Some("uid-new".into());
        assert!(current_issues(&[], &[replacement], &events).is_empty());
    }

    #[test]
    fn system_critical_pods_keep_their_events() {
        for class in ["system-cluster-critical", "system-node-critical"] {
            let mut healthy = pod("dns", "Running", "True");
            healthy.spec = Some(
                serde_json::from_value(json!({"containers": [], "priorityClassName": class}))
                    .unwrap(),
            );
            // Kubelet events about static pods carry another UID than the
            // mirror pod the API server lists.
            healthy.metadata.uid = Some("uid-mirror".into());
            let events = [event_about("Pod", "dns", "probe failed", T1)];
            assert_eq!(current_issues(&[], &[healthy], &events).len(), 1, "{class}");
        }
    }

    #[test]
    fn event_with_only_event_time_has_an_age() {
        let mut event = event_about("Deployment", "web", "m", T1);
        event.last_timestamp = None;
        event.event_time =
            Some(serde_json::from_value(json!("2026-01-02T11:00:00.000000Z")).unwrap());
        let issues = current_issues(&[], &[], &[event]);
        assert_eq!(issues[0].created_unix, unix(T2));
        assert_ne!(issues[0].age(), "-");
    }

    #[test]
    fn series_time_beats_the_first_observation() {
        let mut event = event_about("Deployment", "web", "m", T1);
        event.last_timestamp = None;
        event.event_time =
            Some(serde_json::from_value(json!("2026-01-02T10:00:00.000000Z")).unwrap());
        event.series = Some(
            serde_json::from_value(
                json!({"count": 4, "lastObservedTime": "2026-01-02T12:00:00.000000Z"}),
            )
            .unwrap(),
        );
        assert_eq!(current_issues(&[], &[], &[event])[0].created_unix, unix(T3));
    }

    #[test]
    fn nodes_come_first_then_events_newest_first() {
        let nodes = [
            node(
                "old",
                json!([{"type": "Ready", "status": "False", "lastTransitionTime": T1}]),
            ),
            node(
                "new",
                json!([{"type": "Ready", "status": "False", "lastTransitionTime": T2}]),
            ),
        ];
        let events = [
            event_about("Deployment", "d", "m", T2),
            event_about("Deployment", "c", "m", T2),
            event_about("Deployment", "a", "m", T2),
            event_about("Deployment", "b", "m", T3),
        ];
        let issues = current_issues(&nodes, &[], &events);
        let names: Vec<&str> = issues.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["new", "old", "b", "a", "c", "d"]);
    }

    #[test]
    fn warning_uids_are_collected_once_each() {
        let mut normal = event_about("Deployment", "fine", "m", T1);
        normal.type_ = Some("Normal".into());
        let mut without_uid = event_about("Deployment", "anon", "m", T1);
        without_uid.involved_object.uid = None;
        let events = [
            event_about("Deployment", "web", "m", T1),
            event_about("Deployment", "web", "m", T2),
            normal,
            without_uid,
        ];
        assert_eq!(
            warning_uids(&events),
            HashSet::from(["uid-web".to_string()])
        );
    }

    #[tokio::test]
    async fn warning_uids_are_empty_when_the_api_fails() {
        // Bind then release a loopback port, so that connecting is refused.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let config = kube::Config::new(format!("http://127.0.0.1:{port}").parse().unwrap());
        let client = Client::try_from(config).unwrap();
        assert!(uids_with_warnings(&client).await.is_empty());
    }
}
