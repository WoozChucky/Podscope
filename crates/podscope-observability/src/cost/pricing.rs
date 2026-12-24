//! What a node costs per hour, and what its cores and memory cost each.

use std::collections::HashMap;

use k8s_openapi::api::core::v1::Node;
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;

use crate::metrics::{parse_bytes, parse_cpu};
use crate::settings::{CostSettings, NodePrices};

// OpenCost's published default prices (US dollars, based on GCP us-central1):
// https://github.com/opencost/opencost/blob/develop/configs/default.json
pub const DEFAULT_CPU_PER_CORE_HOUR: f64 = 0.031611;
pub const DEFAULT_RAM_PER_GIB_HOUR: f64 = 0.004237;
pub const DEFAULT_GPU_PER_HOUR: f64 = 0.95;
const SPOT_CPU_PER_CORE_HOUR: f64 = 0.006655;

/// The share taken off a spot node's list price.
pub const DEFAULT_SPOT_DISCOUNT: f64 = 1.0 - SPOT_CPU_PER_CORE_HOUR / DEFAULT_CPU_PER_CORE_HOUR;

/// The share taken off an ARM node's list price.
pub const ARM_DISCOUNT: f64 = 0.20;

pub(crate) const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Extended resources that count as GPUs, as named by the vendors' device
/// plugins: <https://kubernetes.io/docs/tasks/manage-gpus/scheduling-gpus/>
const GPU_RESOURCES: [&str; 2] = ["nvidia.com/gpu", "amd.com/gpu"];

// https://kubernetes.io/docs/reference/labels-annotations-taints/
const INSTANCE_TYPE_LABELS: [&str; 2] = [
    "node.kubernetes.io/instance-type",
    "beta.kubernetes.io/instance-type",
];
const REGION_LABELS: [&str; 2] = [
    "topology.kubernetes.io/region",
    "failure-domain.beta.kubernetes.io/region",
];
const ARCH_LABELS: [&str; 2] = ["kubernetes.io/arch", "beta.kubernetes.io/arch"];

/// Labels that mark interruptible capacity, with the value that does so.
const SPOT_LABELS: [(&str, &str); 7] = [
    // https://docs.aws.amazon.com/eks/latest/userguide/managed-node-groups.html
    ("eks.amazonaws.com/capacityType", "spot"),
    // https://cloud.google.com/kubernetes-engine/docs/concepts/spot-vms
    ("cloud.google.com/gke-spot", "true"),
    ("cloud.google.com/gke-provisioning", "spot"),
    // https://cloud.google.com/kubernetes-engine/docs/how-to/preemptible-vms
    ("cloud.google.com/gke-preemptible", "true"),
    ("cloud.google.com/gke-provisioning", "preemptible"),
    // https://learn.microsoft.com/azure/aks/spot-node-pool
    ("kubernetes.azure.com/scalesetpriority", "spot"),
    // https://karpenter.sh/docs/concepts/scheduling/
    ("karpenter.sh/capacity-type", "spot"),
];

/// Node labels, looked up without regard to punctuation or case. That lets a
/// Kubernetes label be found under the name kube-state-metrics gives it, for
/// example `eks_amazonaws_com_capacity_type`.
#[derive(Default)]
struct Labels(HashMap<String, String>);

impl Labels {
    fn new<'a>(labels: impl Iterator<Item = (&'a str, &'a String)>) -> Self {
        Self(
            labels
                .filter(|(_, value)| !value.is_empty())
                .map(|(name, value)| (Self::fold(name), value.clone()))
                .collect(),
        )
    }

    fn fold(name: &str) -> String {
        name.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.0.get(&Self::fold(name)).map(String::as_str)
    }

    fn first(&self, names: &[&str]) -> Option<&str> {
        names.iter().find_map(|name| self.get(name))
    }
}

/// What about a node, other than its size, affects its price.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeProfile {
    /// The scheme of the node's provider ID, such as `aws`, `gce` or `azure`.
    cloud: Option<String>,
    region: Option<String>,
    instance_type: Option<String>,
    spot: bool,
    arm: bool,
}

impl NodeProfile {
    pub fn from_node(node: &Node) -> Self {
        let labels = node.metadata.labels.iter().flatten();
        let labels = Labels::new(labels.map(|(name, value)| (name.as_str(), value)));
        let provider_id = node.spec.as_ref().and_then(|s| s.provider_id.as_deref());
        let mut profile = Self::new(&labels, provider_id);
        profile.arm |= node
            .status
            .as_ref()
            .and_then(|s| s.node_info.as_ref())
            .is_some_and(|info| is_arm(&info.architecture));
        profile
    }

    /// From what kube-state-metrics recorded: the labels of the node's
    /// `kube_node_labels` series and the provider ID from `kube_node_info`.
    pub(crate) fn from_metrics(
        labels: Option<&HashMap<String, String>>,
        provider_id: Option<&str>,
    ) -> Self {
        let labels = labels.into_iter().flatten();
        let labels = Labels::new(
            labels.filter_map(|(name, value)| Some((name.strip_prefix("label_")?, value))),
        );
        Self::new(&labels, provider_id)
    }

    fn new(labels: &Labels, provider_id: Option<&str>) -> Self {
        Self {
            cloud: provider_id
                .and_then(|id| id.split_once("://"))
                .map(|(scheme, _)| scheme.to_string())
                .filter(|scheme| !scheme.is_empty()),
            region: labels.first(&REGION_LABELS).map(str::to_string),
            instance_type: labels.first(&INSTANCE_TYPE_LABELS).map(str::to_string),
            spot: SPOT_LABELS.iter().any(|(name, spot)| {
                labels
                    .get(name)
                    .is_some_and(|value| value.eq_ignore_ascii_case(spot))
            }),
            arm: labels.first(&ARCH_LABELS).is_some_and(is_arm),
        }
    }

    /// The node's key in the `node_prices` setting:
    /// `<cloud>/<region>/<instance type>/<spot|on-demand>`.
    pub fn price_key(&self, size: &NodeSize) -> String {
        let part = |value: &Option<String>| value.clone().unwrap_or_else(|| "-".to_string());
        let machine = self
            .instance_type
            .clone()
            .unwrap_or_else(|| format!("{:.0}cpu-{:.0}gib", size.cores, size.gib));
        let billing = if self.spot { "spot" } else { "on-demand" };
        format!(
            "{}/{}/{machine}/{billing}",
            part(&self.cloud),
            part(&self.region)
        )
    }
}

fn is_arm(architecture: &str) -> bool {
    architecture.to_ascii_lowercase().starts_with("arm")
}

/// A node's capacity.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeSize {
    pub cores: f64,
    pub gib: f64,
    pub gpus: f64,
}

impl NodeSize {
    pub fn from_node(node: &Node) -> Self {
        let capacity = node.status.as_ref().and_then(|s| s.capacity.as_ref());
        let read = |name: &str, parse: fn(&str) -> Option<f64>| {
            capacity
                .and_then(|c| c.get(name))
                .and_then(|Quantity(text)| parse(text))
                .unwrap_or(0.0)
        };
        Self {
            cores: read("cpu", parse_cpu),
            gib: read("memory", parse_bytes) / GIB,
            gpus: GPU_RESOURCES.iter().map(|r| read(r, parse_cpu)).sum(),
        }
    }
}

/// The GPU resources under the names kube-state-metrics gives them, where
/// every character Prometheus labels disallow becomes an underscore.
pub(crate) fn recorded_gpu_resources() -> [String; 2] {
    GPU_RESOURCES.map(|name| name.replace(['.', '/'], "_"))
}

/// The key under which a node's hourly price can be set in the `node_prices`
/// setting.
pub fn node_price_key(node: &Node) -> String {
    NodeProfile::from_node(node).price_key(&NodeSize::from_node(node))
}

/// Hourly prices of one core and one GiB on a particular node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitPrices {
    pub core: f64,
    pub gib: f64,
}

/// List prices with the user's overrides applied.
pub struct PriceList {
    core: f64,
    gib: f64,
    gpu: f64,
    spot_discount: f64,
    nodes: NodePrices,
}

impl PriceList {
    /// Overrides that are not a usable price fall back to the default.
    pub fn from_settings(settings: &CostSettings) -> Self {
        let rate = |value: Option<f64>, default| value.filter(|v| is_price(*v)).unwrap_or(default);
        let rates = &settings.rates;
        Self {
            core: rate(rates.cpu_per_core_hour, DEFAULT_CPU_PER_CORE_HOUR),
            gib: rate(rates.ram_per_gib_hour, DEFAULT_RAM_PER_GIB_HOUR),
            gpu: rate(rates.gpu_per_hour, DEFAULT_GPU_PER_HOUR),
            spot_discount: rate(rates.spot_discount, DEFAULT_SPOT_DISCOUNT).min(1.0),
            nodes: settings.node_prices.clone(),
        }
    }

    /// Prices for a node nothing is known about.
    pub fn list_prices(&self) -> UnitPrices {
        UnitPrices {
            core: self.core,
            gib: self.gib,
        }
    }

    /// The node's whole hourly cost, spread over its cores and memory in
    /// proportion to their list prices. GPUs have no line of their own, so
    /// their cost is carried by the node's CPU and memory.
    pub fn unit_prices(&self, profile: &NodeProfile, size: &NodeSize) -> UnitPrices {
        let hourly = self.hourly(profile, size);
        // If both list prices were set to zero there is no proportion to
        // follow, so use that of the defaults.
        let own = (self.core, self.gib);
        let default = (DEFAULT_CPU_PER_CORE_HOUR, DEFAULT_RAM_PER_GIB_HOUR);
        [own, default]
            .into_iter()
            .find_map(|(core, gib)| {
                let listed = size.cores * core + size.gib * gib;
                (listed > 0.0).then_some(UnitPrices {
                    core: core * hourly / listed,
                    gib: gib * hourly / listed,
                })
            })
            .unwrap_or(self.list_prices())
    }

    fn hourly(&self, profile: &NodeProfile, size: &NodeSize) -> f64 {
        if let Some(price) = self.nodes.get(&profile.price_key(size)) {
            if is_price(*price) {
                return *price;
            }
        }
        let list = size.cores * self.core + size.gib * self.gib + size.gpus * self.gpu;
        let spot = if profile.spot {
            self.spot_discount
        } else {
            0.0
        };
        let arm = if profile.arm { ARM_DISCOUNT } else { 0.0 };
        list * (1.0 - spot) * (1.0 - arm)
    }
}

fn is_price(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(labels: &[(&str, &str)], arch: &str) -> Node {
        let labels: HashMap<_, _> = labels.iter().copied().collect();
        serde_json::from_value(serde_json::json!({
            "metadata": {"name": "n", "labels": labels},
            "spec": {"providerID": "aws:///eu-west-1a/i-0abc"},
            "status": {
                "capacity": {"cpu": "4", "memory": "16116152Ki", "nvidia.com/gpu": "2"},
                "nodeInfo": {
                    "architecture": arch, "bootID": "", "containerRuntimeVersion": "",
                    "kernelVersion": "", "kubeProxyVersion": "", "kubeletVersion": "",
                    "machineID": "", "operatingSystem": "linux", "osImage": "", "systemUUID": ""
                }
            }
        }))
        .unwrap()
    }

    const SIZE: NodeSize = NodeSize {
        cores: 4.0,
        gib: 16.0,
        gpus: 0.0,
    };

    fn cost(prices: &PriceList, profile: &NodeProfile, size: &NodeSize) -> f64 {
        let unit = prices.unit_prices(profile, size);
        unit.core * size.cores + unit.gib * size.gib
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn list_cost() -> f64 {
        4.0 * DEFAULT_CPU_PER_CORE_HOUR + 16.0 * DEFAULT_RAM_PER_GIB_HOUR
    }

    #[test]
    fn plain_nodes_cost_list_price_and_overrides_replace_it() {
        let mut settings = CostSettings::new();
        let plain = NodeProfile::default();
        let prices = PriceList::from_settings(&settings);
        assert_eq!(prices.unit_prices(&plain, &SIZE), prices.list_prices());

        settings.rates.cpu_per_core_hour = Some(1.0);
        settings.rates.ram_per_gib_hour = Some(f64::NAN);
        let unit = PriceList::from_settings(&settings).unit_prices(&plain, &SIZE);
        assert!(close(unit.core, 1.0) && close(unit.gib, DEFAULT_RAM_PER_GIB_HOUR));
    }

    #[test]
    fn spot_and_arm_nodes_are_discounted() {
        let mut settings = CostSettings::new();
        let spot = NodeProfile {
            spot: true,
            ..Default::default()
        };
        let unit = PriceList::from_settings(&settings).unit_prices(&spot, &SIZE);
        assert!(close(unit.core, 0.006655));

        let arm = NodeProfile {
            arm: true,
            ..Default::default()
        };
        let prices = PriceList::from_settings(&settings);
        assert!(close(cost(&prices, &arm, &SIZE), 0.8 * list_cost()));

        settings.rates.spot_discount = Some(0.5);
        let prices = PriceList::from_settings(&settings);
        assert!(close(cost(&prices, &spot, &SIZE), 0.5 * list_cost()));
        settings.rates.spot_discount = Some(7.0);
        let prices = PriceList::from_settings(&settings);
        assert_eq!(cost(&prices, &spot, &SIZE), 0.0);
    }

    #[test]
    fn gpu_cost_is_shared_in_proportion_to_list_prices() {
        let prices = PriceList::from_settings(&CostSettings::new());
        let size = NodeSize { gpus: 2.0, ..SIZE };
        let unit = prices.unit_prices(&NodeProfile::default(), &size);
        assert!(close(
            unit.core * 4.0 + unit.gib * 16.0,
            list_cost() + 2.0 * DEFAULT_GPU_PER_HOUR
        ));
        assert!(close(
            unit.core / unit.gib,
            DEFAULT_CPU_PER_CORE_HOUR / DEFAULT_RAM_PER_GIB_HOUR
        ));
    }

    #[test]
    fn a_node_price_replaces_the_list_price_and_every_discount() {
        let node = node(
            &[
                ("node.kubernetes.io/instance-type", "g5g.xlarge"),
                ("topology.kubernetes.io/region", "eu-west-1"),
                ("eks.amazonaws.com/capacityType", "SPOT"),
            ],
            "arm64",
        );
        assert_eq!(node_price_key(&node), "aws/eu-west-1/g5g.xlarge/spot");
        let (profile, size) = (NodeProfile::from_node(&node), NodeSize::from_node(&node));
        assert!(profile.arm);
        assert_eq!(size.gpus, 2.0);

        let mut settings = CostSettings::new();
        settings.node_prices.insert(node_price_key(&node), 3.0);
        let prices = PriceList::from_settings(&settings);
        assert!(close(cost(&prices, &profile, &size), 3.0));
        // Still shared out when the list prices give no proportion.
        settings.rates.cpu_per_core_hour = Some(0.0);
        settings.rates.ram_per_gib_hour = Some(0.0);
        let prices = PriceList::from_settings(&settings);
        assert!(close(cost(&prices, &profile, &size), 3.0));
    }

    #[test]
    fn keys_describe_nodes_without_an_instance_type_by_size() {
        assert_eq!(
            node_price_key(&node(&[], "amd64")),
            "aws/-/4cpu-15gib/on-demand"
        );
        let unknown = NodeProfile::default().price_key(&SIZE);
        assert_eq!(unknown, "-/-/4cpu-16gib/on-demand");
    }

    #[test]
    fn every_documented_spot_label_is_recognized() {
        for (name, value) in [
            ("eks.amazonaws.com/capacityType", "SPOT"),
            ("cloud.google.com/gke-spot", "true"),
            ("cloud.google.com/gke-preemptible", "true"),
            ("cloud.google.com/gke-provisioning", "spot"),
            ("kubernetes.azure.com/scalesetpriority", "spot"),
            ("karpenter.sh/capacity-type", "spot"),
        ] {
            assert!(NodeProfile::from_node(&node(&[(name, value)], "amd64")).spot);
        }
        for (name, value) in [
            ("eks.amazonaws.com/capacityType", "ON_DEMAND"),
            ("karpenter.sh/capacity-type", "on-demand"),
            ("cloud.google.com/gke-spot", "false"),
        ] {
            assert!(!NodeProfile::from_node(&node(&[(name, value)], "amd64")).spot);
        }
    }

    #[test]
    fn recorded_metrics_describe_a_node_like_its_live_object() {
        // kube-state-metrics replaces punctuation and splits camel case.
        let recorded: HashMap<String, String> = [
            ("node", "n"),
            ("label_node_kubernetes_io_instance_type", "m7g.large"),
            ("label_topology_kubernetes_io_region", "eu-west-1"),
            ("label_eks_amazonaws_com_capacity_type", "SPOT"),
            ("label_kubernetes_io_arch", "arm64"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        let live = node(
            &[
                ("node.kubernetes.io/instance-type", "m7g.large"),
                ("topology.kubernetes.io/region", "eu-west-1"),
                ("eks.amazonaws.com/capacityType", "SPOT"),
            ],
            "arm64",
        );
        assert_eq!(
            NodeProfile::from_metrics(Some(&recorded), Some("aws:///eu-west-1a/i-0abc")),
            NodeProfile::from_node(&live)
        );
        assert_eq!(
            NodeProfile::from_metrics(None, None),
            NodeProfile::default()
        );
    }
}
