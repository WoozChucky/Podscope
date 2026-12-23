//! What the nodes offer and how much of it the pods on them reserve.
//!
//! Counted the way the scheduler does, see
//! <https://kubernetes.io/docs/concepts/scheduling-eviction/kube-scheduler/>
//! and, for init and sidecar containers,
//! <https://kubernetes.io/docs/concepts/workloads/pods/sidecar-containers/#resource-sharing-within-containers>.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::ops::AddAssign;

use k8s_openapi::api::core::v1::{Container, Node, Pod, ResourceRequirements};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;

use crate::metrics::{parse_bytes, parse_cpu};

/// CPU in cores, memory in bytes, and a number of pods.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Amounts {
    pub cpu: f64,
    pub memory: f64,
    pub pods: f64,
}

impl AddAssign for Amounts {
    fn add_assign(&mut self, other: Self) {
        self.cpu += other.cpu;
        self.memory += other.memory;
        self.pods += other.pods;
    }
}

impl Amounts {
    fn max(self, other: Self) -> Self {
        Self {
            cpu: self.cpu.max(other.cpu),
            memory: self.memory.max(other.memory),
            pods: self.pods.max(other.pods),
        }
    }
}

/// One node, or several added up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeCapacity {
    pub name: String,
    pub is_control_plane: bool,
    pub addresses: Vec<IpAddr>,
    pub capacity: Amounts,
    /// The part of the capacity that pods can use.
    pub allocatable: Amounts,
    /// What the pods reserve, and how many there are.
    pub requests: Amounts,
    /// What the pods may use at most. Containers without a limit do not count.
    pub limits: Amounts,
}

/// The nodes by name, with the pods that run on them.
pub fn of(nodes: &[Node], pods: &[Pod]) -> Vec<NodeCapacity> {
    let mut found: BTreeMap<&str, NodeCapacity> = nodes
        .iter()
        .filter_map(|node| Some((node.metadata.name.as_deref()?, node_capacity(node))))
        .collect();
    for pod in pods {
        let phase = pod.status.as_ref().and_then(|s| s.phase.as_deref());
        if matches!(phase, Some("Succeeded" | "Failed")) {
            continue;
        }
        let spec = pod.spec.as_ref();
        let node = spec.and_then(|spec| found.get_mut(spec.node_name.as_deref()?));
        if let Some(node) = node {
            node.requests += pod_amounts(pod, Bound::Requests);
            node.limits += pod_amounts(pod, Bound::Limits);
        }
    }
    found.into_values().collect()
}

pub fn total<'a>(nodes: impl IntoIterator<Item = &'a NodeCapacity>) -> NodeCapacity {
    let mut sum = NodeCapacity::default();
    for node in nodes {
        sum.capacity += node.capacity;
        sum.allocatable += node.allocatable;
        sum.requests += node.requests;
        sum.limits += node.limits;
    }
    sum
}

type Quantities = BTreeMap<String, Quantity>;

fn amounts(quantities: Option<&Quantities>) -> Amounts {
    let get = |name: &str, parse: fn(&str) -> Option<f64>| {
        let quantity = quantities.and_then(|all| all.get(name));
        quantity.and_then(|q| parse(&q.0)).unwrap_or_default()
    };
    Amounts {
        cpu: get("cpu", parse_cpu),
        memory: get("memory", parse_bytes),
        pods: get("pods", parse_bytes),
    }
}

fn node_capacity(node: &Node) -> NodeCapacity {
    let labels = node.metadata.labels.as_ref();
    let has = |label: &str| labels.is_some_and(|labels| labels.contains_key(label));
    let status = node.status.as_ref();
    let addresses = status.and_then(|s| s.addresses.as_ref());
    let addresses = addresses.into_iter().flatten();
    NodeCapacity {
        name: node.metadata.name.clone().unwrap_or_default(),
        // Clusters older than 1.24 use the second one.
        is_control_plane: has("node-role.kubernetes.io/control-plane")
            || has("node-role.kubernetes.io/master"),
        addresses: addresses.filter_map(|a| a.address.parse().ok()).collect(),
        capacity: amounts(status.and_then(|s| s.capacity.as_ref())),
        allocatable: amounts(status.and_then(|s| s.allocatable.as_ref())),
        ..NodeCapacity::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Bound {
    Requests,
    Limits,
}

impl Bound {
    fn of(self, resources: Option<&ResourceRequirements>) -> Amounts {
        amounts(resources.and_then(|resources| match self {
            Self::Requests => resources.requests.as_ref(),
            Self::Limits => resources.limits.as_ref(),
        }))
    }
}

/// The requests or the limits of a pod, and 1 for the pod itself.
fn pod_amounts(pod: &Pod, bound: Bound) -> Amounts {
    let Some(spec) = &pod.spec else {
        return Amounts::default();
    };
    let of = |container: &Container| bound.of(container.resources.as_ref());
    // Init containers run one after the other, next to the sidecars that were
    // started before them.
    let mut sidecars = Amounts::default();
    let mut starting = Amounts::default();
    for container in spec.init_containers.iter().flatten() {
        let mut needs = of(container);
        if container.restart_policy.as_deref() == Some("Always") {
            sidecars += needs;
            needs = Amounts::default();
        }
        needs += sidecars;
        starting = starting.max(needs);
    }
    let mut sum = sidecars;
    for container in &spec.containers {
        sum += of(container);
    }
    sum = sum.max(starting);
    // Set for the pod as a whole, they replace those of its containers.
    let whole = bound.of(spec.resources.as_ref());
    if whole.cpu > 0.0 {
        sum.cpu = whole.cpu;
    }
    if whole.memory > 0.0 {
        sum.memory = whole.memory;
    }
    // The overhead of the runtime class comes on top, except where there is no
    // limit to add it to.
    let overhead = amounts(spec.overhead.as_ref());
    if bound == Bound::Requests || sum.cpu > 0.0 {
        sum.cpu += overhead.cpu;
    }
    if bound == Bound::Requests || sum.memory > 0.0 {
        sum.memory += overhead.memory;
    }
    sum.pods = 1.0;
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const MI: f64 = 1024.0 * 1024.0;

    fn pod(spec: Value) -> Pod {
        serde_json::from_value(json!({"metadata": {"name": "p"}, "spec": spec})).unwrap()
    }

    fn container(cpu: &str, memory_limit: Option<&str>) -> Value {
        let mut resources = json!({"requests": {"cpu": cpu, "memory": "10Mi"}});
        if let Some(limit) = memory_limit {
            resources["limits"] = json!({"memory": limit});
        }
        json!({"name": "c", "resources": resources})
    }

    fn requested_cpu(spec: Value) -> f64 {
        let cpu = pod_amounts(&pod(spec), Bound::Requests).cpu;
        (cpu * 1000.0).round() / 1000.0
    }

    #[test]
    fn init_containers_count_when_they_need_more_and_sidecars_always() {
        let sidecar = |cpu: &str| {
            let mut sidecar = container(cpu, None);
            sidecar["restartPolicy"] = json!("Always");
            sidecar
        };
        let apps = json!([container("100m", None), container("200m", None)]);
        assert_eq!(requested_cpu(json!({"containers": apps})), 0.3);
        let small = json!([container("250m", None)]);
        assert_eq!(
            requested_cpu(json!({"containers": apps, "initContainers": small})),
            0.3
        );
        let large = json!([container("1", None)]);
        assert_eq!(
            requested_cpu(json!({"containers": apps, "initContainers": large})),
            1.0
        );
        let mixed = json!([sidecar("50m"), container("1", None), sidecar("70m")]);
        assert_eq!(
            requested_cpu(json!({"containers": apps, "initContainers": mixed})),
            1.05
        );
        assert_eq!(
            requested_cpu(json!({"containers": apps, "initContainers": [sidecar("50m")]})),
            0.35
        );
    }

    #[test]
    fn overhead_and_the_resources_of_the_pod_are_used() {
        let spec = json!({
            "containers": [container("100m", Some("20Mi"))],
            "resources": {"requests": {"cpu": "2"}},
            "overhead": {"cpu": "250m", "memory": "5Mi"}
        });
        let requests = pod_amounts(&pod(spec.clone()), Bound::Requests);
        assert_eq!((requests.cpu, requests.memory), (2.25, 15.0 * MI));
        // There is no CPU limit, so there is nothing to add to.
        let limits = pod_amounts(&pod(spec), Bound::Limits);
        assert_eq!((limits.cpu, limits.memory), (0.0, 25.0 * MI));
    }

    #[test]
    fn only_pods_that_hold_resources_on_a_known_node_count() {
        let node = |name: &str, role: Value| -> Node {
            serde_json::from_value(json!({
                "metadata": {"name": name, "labels": role},
                "status": {
                    "addresses": [
                        {"type": "InternalIP", "address": "10.0.0.1"},
                        {"type": "Hostname", "address": name}
                    ],
                    "capacity": {"cpu": "4", "memory": "8Gi", "pods": "110"},
                    "allocatable": {"cpu": "3500m", "memory": "7Gi", "pods": "110"}
                }
            }))
            .unwrap()
        };
        let on = |node: &str, phase: &str| {
            let mut pod = pod(json!({"nodeName": node, "containers": [container("100m", None)]}));
            pod.status = serde_json::from_value(json!({"phase": phase})).unwrap();
            pod
        };
        let nodes = [
            node("b", json!({})),
            node("a", json!({"node-role.kubernetes.io/control-plane": ""})),
        ];
        let pods = [
            on("a", "Running"),
            on("a", "Pending"),
            on("a", "Succeeded"),
            on("b", "Failed"),
            on("gone", "Running"),
            pod(json!({"containers": [container("1", None)]})),
        ];
        let found = of(&nodes, &pods);
        assert_eq!(found[0].name, "a");
        assert!(found[0].is_control_plane && !found[1].is_control_plane);
        assert_eq!(found[0].addresses.len(), 1);
        assert_eq!((found[0].requests.cpu, found[0].requests.pods), (0.2, 2.0));
        assert_eq!(found[1].requests, Amounts::default());
        let sum = total(&found);
        assert_eq!((sum.allocatable.cpu, sum.capacity.pods), (7.0, 220.0));
    }
}
