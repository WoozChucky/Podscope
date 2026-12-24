//! What the details of a node show.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, ListParams};
use kube::Client;
use podscope_kube::summary::Tone;
use podscope_observability::metrics::{self, Usage};
use serde_json::Value;

use crate::model::{Context, Model};
use crate::rows::{self, RowView};

/// Stands for a value the node does not report.
const NOT_REPORTED: &str = "—";

/// What the Node object says, in words.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeFacts {
    /// Whether new pods are placed on it.
    pub scheduling: &'static str,
    /// Labels and values.
    pub info: Vec<(&'static str, String)>,
    /// Types and addresses.
    pub addresses: Vec<(String, String)>,
    /// By name.
    pub resources: Vec<NodeResource>,
    pub conditions: Vec<NodeCondition>,
    pub taints: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodeResource {
    pub name: String,
    pub capacity: String,
    /// The amount available for workloads.
    pub allocatable: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodeCondition {
    pub kind: String,
    pub state: String,
    pub tone: Tone,
    pub reason: Option<String>,
    pub message: Option<String>,
    pub last_transition: Option<String>,
}

fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(NOT_REPORTED)
        .to_string()
}

fn fields(value: Option<&Value>) -> Vec<(String, String)> {
    value
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(key, value)| (key.clone(), text(Some(value))))
                .collect()
        })
        .unwrap_or_default()
}

fn quantity(resource: &str, value: &str) -> String {
    let formatted = match resource {
        "cpu" => metrics::parse_cpu(value).map(metrics::fmt_cpu),
        "memory" | "ephemeral-storage" | "hugepages-2Mi" | "hugepages-1Gi" => {
            metrics::parse_bytes(value).map(metrics::fmt_mem)
        }
        _ => None,
    };
    formatted.unwrap_or_else(|| value.to_string())
}

fn condition_tone(kind: &str, status: &str) -> Tone {
    match (kind, status) {
        ("Ready", "True") => Tone::Ok,
        ("Ready", "False") => Tone::Error,
        ("Ready", _) => Tone::Warning,
        (_, "True") => Tone::Warning,
        (_, "False") => Tone::Ok,
        _ => Tone::Warning,
    }
}

fn resource_keys(capacity: &[(String, String)], allocatable: &[(String, String)]) -> Vec<String> {
    let mut keys: Vec<String> = capacity
        .iter()
        .chain(allocatable)
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

fn condition(condition: &Value) -> NodeCondition {
    let kind = text(condition.get("type"));
    let state = text(condition.get("status"));
    let reported = |key: &str| Some(text(condition.get(key))).filter(|text| text != NOT_REPORTED);
    NodeCondition {
        tone: condition_tone(&kind, &state),
        reason: reported("reason"),
        message: reported("message"),
        last_transition: reported("lastTransitionTime"),
        kind,
        state,
    }
}

fn taint(taint: &Value) -> String {
    let key = text(taint.get("key"));
    let value = taint
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let effect = text(taint.get("effect"));
    if value.is_empty() {
        format!("{key}: {effect}")
    } else {
        format!("{key}={value}: {effect}")
    }
}

/// Reads a Node object.
pub fn node_facts(object: &Value) -> NodeFacts {
    let status = object.get("status");
    let spec = object.get("spec");
    let node_info = status.and_then(|s| s.get("nodeInfo"));
    let info = vec![
        (
            "Operating system",
            text(node_info.and_then(|v| v.get("osImage"))),
        ),
        (
            "Kernel",
            text(node_info.and_then(|v| v.get("kernelVersion"))),
        ),
        (
            "Architecture",
            text(node_info.and_then(|v| v.get("architecture"))),
        ),
        (
            "Container runtime",
            text(node_info.and_then(|v| v.get("containerRuntimeVersion"))),
        ),
        (
            "Kubelet",
            text(node_info.and_then(|v| v.get("kubeletVersion"))),
        ),
        (
            "Kube-proxy",
            text(node_info.and_then(|v| v.get("kubeProxyVersion"))),
        ),
        ("Pod CIDR", text(spec.and_then(|v| v.get("podCIDR")))),
        ("Provider ID", text(spec.and_then(|v| v.get("providerID")))),
    ];
    let unschedulable = spec
        .and_then(|v| v.get("unschedulable"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let addresses = status
        .and_then(|s| s.get("addresses"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| (text(item.get("type")), text(item.get("address"))))
                .collect()
        })
        .unwrap_or_default();
    let capacity = fields(status.and_then(|s| s.get("capacity")));
    let allocatable = fields(status.and_then(|s| s.get("allocatable")));
    let resources = resource_keys(&capacity, &allocatable)
        .into_iter()
        .map(|name| {
            let amount = |all: &[(String, String)]| {
                all.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| quantity(&name, value))
                    .unwrap_or_else(|| NOT_REPORTED.to_string())
            };
            NodeResource {
                capacity: amount(&capacity),
                allocatable: amount(&allocatable),
                name,
            }
        })
        .collect();
    let conditions = status
        .and_then(|s| s.get("conditions"))
        .and_then(Value::as_array)
        .map(|items| items.iter().map(condition).collect())
        .unwrap_or_default();
    let taints = spec
        .and_then(|s| s.get("taints"))
        .and_then(Value::as_array)
        .map(|items| items.iter().map(taint).collect())
        .unwrap_or_default();
    NodeFacts {
        scheduling: if unschedulable {
            "Disabled (cordoned)"
        } else {
            "Enabled"
        },
        info,
        addresses,
        resources,
        conditions,
        taints,
    }
}

// ---------------------------------------------------------------- pods ---

fn pod_rows_for_node(items: &[Pod], name: &str) -> Vec<RowView> {
    let mut rows: Vec<_> = items
        .iter()
        .filter(|pod| pod.spec.as_ref().and_then(|spec| spec.node_name.as_deref()) == Some(name))
        .map(rows::pod_row)
        .collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    rows
}

/// The pods on a node, in all namespaces.
async fn pods_on_node(client: &Client, name: &str) -> kube::Result<Vec<RowView>> {
    let api: Api<Pod> = Api::all(client.clone());
    let params = ListParams::default().fields(&format!("spec.nodeName={name}"));
    let list = api.list(&params).await?;
    Ok(pod_rows_for_node(&list.items, name))
}

/// What pods use, by namespace and name.
type PodUsage = HashMap<(String, String), Usage>;

/// What all pods of the cluster use now.
async fn pod_usage(client: &Client) -> Result<PodUsage> {
    let values = metrics::fetch_pods(client).await?;
    Ok(values
        .into_iter()
        .map(|p| ((p.namespace, p.name), p.usage))
        .collect())
}

/// A pod in the details of its node.
#[derive(Clone, Debug, PartialEq)]
pub struct NodePod {
    pub name: String,
    pub namespace: String,
    pub ready: String,
    pub cpu: String,
    pub memory: String,
    pub status: String,
}

/// What to show of a pod from [`pods_on_node`].
fn node_pod(row: &RowView, usage: &PodUsage) -> NodePod {
    let metric = usage.get(&(row.namespace.clone(), row.name.clone()));
    NodePod {
        name: row.name.clone(),
        namespace: row.namespace.clone(),
        ready: row
            .cells
            .get(1)
            .map(|c| c.text.clone())
            .unwrap_or_else(|| NOT_REPORTED.to_string()),
        cpu: metric
            .map(|m| metrics::fmt_cpu(m.cpu_cores))
            .unwrap_or_else(|| "N/A".to_string()),
        memory: metric
            .map(|m| metrics::fmt_mem(m.mem_bytes))
            .unwrap_or_else(|| "N/A".to_string()),
        status: row
            .cells
            .first()
            .map(|c| c.text.clone())
            .unwrap_or_else(|| "Unknown".to_string()),
    }
}

pub const POD_COLUMNS: [&str; 6] = ["Name", "Namespace", "Ready", "CPU", "Memory", "Status"];
pub const PODS_HINT: &str = "Pods scheduled on this node, across all namespaces.";

/// The pods on a node, read again and again while they are shown.
pub struct NodePods {
    client: Client,
    node: String,
    /// `None` until they were read once.
    pods: Option<Vec<RowView>>,
    error: Option<String>,
    usage: PodUsage,
    usage_error: Option<String>,
}

pub enum NodePodsMessage {
    Pods(kube::Result<Vec<RowView>>),
    Usage(Result<PodUsage>),
}

impl NodePods {
    pub fn new(client: Client, node: String) -> Self {
        Self {
            client,
            node,
            pods: None,
            error: None,
            usage: PodUsage::new(),
            usage_error: None,
        }
    }

    pub fn pods(&self) -> Vec<NodePod> {
        let pods = self.pods.iter().flatten();
        pods.map(|row| node_pod(row, &self.usage)).collect()
    }

    pub fn error_text(&self) -> Option<String> {
        let error = self.error.as_ref()?;
        let earlier = match self.pods {
            Some(_) => "Showing last successful pod list. ",
            None => "",
        };
        Some(format!("{earlier}Could not load pods: {error}"))
    }

    pub fn loading_text(&self) -> Option<&'static str> {
        let loading = self.pods.is_none() && self.error.is_none();
        loading.then_some("Loading node pods…")
    }

    pub fn usage_text(&self) -> Option<String> {
        let error = self.usage_error.as_ref()?;
        Some(format!("Pod metrics unavailable: {error}"))
    }

    pub fn empty_text(&self) -> Option<&'static str> {
        let empty = self.pods.as_ref().is_some_and(Vec::is_empty);
        empty.then_some("No pods scheduled on this node")
    }
}

impl Model for NodePods {
    type Message = NodePodsMessage;
    type Request = ();

    fn start(&mut self, cx: &mut Context<Self>) {
        const PAUSE: Duration = Duration::from_secs(15);
        let (client, node) = (self.client.clone(), self.node.clone());
        cx.start("pods", move |out| async move {
            while out.send(NodePodsMessage::Pods(pods_on_node(&client, &node).await)) {
                tokio::time::sleep(PAUSE).await;
            }
        });
        let client = self.client.clone();
        cx.start("usage", move |out| async move {
            while out.send(NodePodsMessage::Usage(pod_usage(&client).await)) {
                tokio::time::sleep(PAUSE).await;
            }
        });
    }

    fn update(&mut self, message: NodePodsMessage, _: &mut Context<Self>) {
        match message {
            NodePodsMessage::Pods(Ok(pods)) => {
                self.pods = Some(pods);
                self.error = None;
            }
            NodePodsMessage::Pods(Err(e)) => self.error = Some(format!("{e:#}")),
            // Old samples are not kept: they would look like current ones.
            NodePodsMessage::Usage(result) => {
                (self.usage, self.usage_error) = match result {
                    Ok(usage) => (usage, None),
                    Err(e) => (PodUsage::new(), Some(format!("{e:#}"))),
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{conn, row};

    #[test]
    fn resources_preserve_unknown_values_and_missing_fields() {
        let cap = fields(Some(
            &serde_json::json!({"cpu":"4", "memory":"2Gi", "example.com/gpu":"2"}),
        ));
        let alloc = fields(Some(&serde_json::json!({"cpu":"3500m", "pods":"100"})));
        assert_eq!(
            resource_keys(&cap, &alloc),
            vec!["cpu", "example.com/gpu", "memory", "pods"]
        );
        assert_eq!(quantity("cpu", "3500m"), "3.50");
        assert_eq!(quantity("memory", "2Gi"), "2.00Gi");
        assert_eq!(quantity("example.com/gpu", "2"), "2");
        assert_eq!(quantity("memory", "unrecognized"), "unrecognized");
        assert!(fields(None).is_empty());
    }

    #[test]
    fn node_condition_indicators_do_not_treat_unknown_as_healthy() {
        assert_eq!(condition_tone("Ready", "True"), Tone::Ok);
        assert_eq!(condition_tone("Ready", "False"), Tone::Error);
        assert_eq!(condition_tone("Ready", "Unknown"), Tone::Warning);
        assert_eq!(condition_tone("MemoryPressure", "True"), Tone::Warning);
        assert_eq!(condition_tone("MemoryPressure", "False"), Tone::Ok);
    }

    #[test]
    fn a_node_is_described_with_what_it_reports() {
        let facts = node_facts(&serde_json::json!({
            "spec": {
                "unschedulable": true,
                "taints": [
                    {"key": "gpu", "value": "yes", "effect": "NoSchedule"},
                    {"key": "spot", "effect": "NoExecute"},
                ],
            },
            "status": {
                "nodeInfo": {"kubeletVersion": "v1.37.0"},
                "addresses": [{"type": "InternalIP", "address": "10.0.0.1"}],
                "capacity": {"cpu": "4", "pods": "110"},
                "allocatable": {"cpu": "3500m"},
                "conditions": [{"type": "Ready", "status": "True", "reason": "KubeletReady", "message": ""}],
            },
        }));
        assert_eq!(facts.scheduling, "Disabled (cordoned)");
        assert!(facts.info.contains(&("Kubelet", "v1.37.0".to_string())));
        assert!(facts.info.contains(&("Kernel", "—".to_string())));
        assert_eq!(
            facts.addresses,
            [("InternalIP".to_string(), "10.0.0.1".to_string())]
        );
        let resources: Vec<_> = facts
            .resources
            .iter()
            .map(|r| [&*r.name, &*r.capacity, &*r.allocatable])
            .collect();
        assert_eq!(resources, [["cpu", "4.00", "3.50"], ["pods", "110", "—"]]);
        let ready = &facts.conditions[0];
        assert_eq!(ready.tone, Tone::Ok);
        assert_eq!(ready.reason.as_deref(), Some("KubeletReady"));
        assert_eq!((&ready.message, &ready.last_transition), (&None, &None));
        assert_eq!(facts.taints, ["gpu=yes: NoSchedule", "spot: NoExecute"]);

        let empty = node_facts(&Value::Null);
        assert_eq!(empty.scheduling, "Enabled");
        assert!(empty.addresses.is_empty() && empty.resources.is_empty());
        assert!(empty.conditions.is_empty() && empty.taints.is_empty());
    }

    #[test]
    fn pod_rows_are_scoped_to_the_selected_node() {
        let pod = |name: &str, namespace: &str, node: &str| -> Pod {
            serde_json::from_value(serde_json::json!({"metadata": {"name": name, "namespace": namespace}, "spec": {"containers": [], "nodeName": node}})).unwrap()
        };
        let pods = vec![
            pod("z", "b", "node-1"),
            pod("a", "a", "node-1"),
            pod("other", "a", "node-2"),
        ];
        let rows = pod_rows_for_node(&pods, "node-1");
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            vec!["a", "z"]
        );
        assert!(pod_rows_for_node(&pods, "missing").is_empty());
    }

    #[test]
    fn earlier_pods_stay_when_a_list_fails() {
        let mut node = NodePods::new(conn().client, "node-1".into());
        let send = |node: &mut NodePods, message| node.update(message, &mut Context::default());
        let failed = || NodePodsMessage::Pods(Err(kube::Error::LinesCodecMaxLineLengthExceeded));
        assert!(node.loading_text().is_some() && node.empty_text().is_none());
        send(&mut node, failed());
        assert_eq!(node.loading_text(), None);
        let text = node.error_text().unwrap();
        assert!(text.starts_with("Could not load pods: "), "{text}");

        send(
            &mut node,
            NodePodsMessage::Pods(Ok(vec![row("shop", "web")])),
        );
        assert_eq!((node.error_text(), node.empty_text()), (None, None));
        send(&mut node, failed());
        assert_eq!(node.pods().len(), 1);
        let text = node.error_text().unwrap();
        assert!(text.starts_with("Showing last successful pod list. Could"));

        send(&mut node, NodePodsMessage::Pods(Ok(Vec::new())));
        assert!(node.empty_text().is_some());
    }

    #[test]
    fn old_usage_is_not_kept() {
        let mut node = NodePods::new(conn().client, "node-1".into());
        let send = |node: &mut NodePods, message| node.update(message, &mut Context::default());
        send(
            &mut node,
            NodePodsMessage::Pods(Ok(vec![row("shop", "web")])),
        );
        let usage = Usage {
            cpu_cores: 0.5,
            mem_bytes: 1024.0 * 1024.0,
        };
        let usage = PodUsage::from([(("shop".into(), "web".into()), usage)]);
        send(&mut node, NodePodsMessage::Usage(Ok(usage)));
        assert_ne!(node.pods()[0].cpu, "N/A");
        send(
            &mut node,
            NodePodsMessage::Usage(Err(anyhow::anyhow!("gone"))),
        );
        assert_eq!(node.pods()[0].cpu, "N/A");
        assert_eq!(
            node.usage_text().as_deref(),
            Some("Pod metrics unavailable: gone")
        );
    }

    #[test]
    fn a_pod_without_metrics_says_so() {
        let row = RowView {
            namespace: "shop".into(),
            name: "web".into(),
            cells: Vec::new(),
            object: Value::Null,
            ts: 0,
        };
        let pod = node_pod(&row, &PodUsage::new());
        assert_eq!([&*pod.cpu, &*pod.memory], ["N/A", "N/A"]);
        assert_eq!([&*pod.ready, &*pod.status], ["—", "Unknown"]);
    }
}
