//! Estimating costs from Prometheus when no cost backend is installed.
//!
//! This follows the OpenCost specification
//! (<https://github.com/opencost/opencost/blob/develop/spec/opencost-specv01.md>):
//! a container is charged for the larger of what it requested and what it
//! used, and what is left of a node's capacity is idle.
//!
//! Every query returns one value per bucket (an hour or a day): the sum of
//! samples taken at a fixed interval inside that bucket. A time without data
//! has no samples, so it adds nothing and costs nothing.

use std::collections::HashMap;

use anyhow::{anyhow, Context, Result};
use futures::try_join;
use k8s_openapi::api::core::v1::Node;
use kube::api::ListParams;
use kube::{Api, Client};

use super::pricing::{recorded_gpu_resources, NodeProfile, NodeSize, PriceList, UnitPrices, GIB};
use super::{allocation, first_working, step_name, Allocation, Tally, Trend, TrendBucket};
use super::{Demand, Window, HOUR, IDLE};
use crate::prometheus::{self, query_range, Series};
use crate::service_proxy::{self, ServiceHandle};
use crate::settings::CostSettings;

/// A short label for figures from this source.
pub const QUALIFIER: &str = "List-price estimate";

/// What the figures from this source do and do not cover.
pub const EXPLANATION: &str = "Each workload is charged for the larger of what it requested and \
     what it used, at list prices for CPU, memory and GPU nodes, using data from the cluster's \
     Prometheus. Storage, network and load balancers are not included, and neither are \
     negotiated discounts, so the real bill will differ.";

// --------------------------------------------------------------- queries ---

/// The buckets of a window: whole hours or whole UTC days, up to the last one
/// that is complete.
#[derive(Clone, Copy, Debug)]
struct Grid {
    window: Window,
    /// Where the first bucket starts, in Unix seconds.
    start: i64,
}

impl Grid {
    fn new(window: Window, now: i64) -> Self {
        let end = now - now.rem_euclid(window.step);
        Self {
            window,
            start: end - window.buckets * window.step,
        }
    }

    fn end(&self) -> i64 {
        self.start + self.window.buckets * self.window.step
    }

    fn bucket_start(&self, index: usize) -> i64 {
        self.start + index as i64 * self.window.step
    }

    /// The bucket a query result belongs to. Results carry the time at which
    /// their bucket ends.
    fn index(&self, at: f64) -> Option<usize> {
        let index = (at as i64 - self.start) / self.window.step - 1;
        (0..self.window.buckets)
            .contains(&index)
            .then_some(index as usize)
    }

    /// Hours that one sample stands for.
    fn sample_hours(&self) -> f64 {
        self.window.resolution as f64 / HOUR as f64
    }

    /// The subquery range that samples one bucket.
    ///
    /// Subqueries are evaluated at multiples of their resolution. Prometheus 3
    /// leaves out a sample exactly at the start of a range and Prometheus 2
    /// does not, which would count bucket edges twice. Starting one second
    /// later gives the same samples in both.
    /// <https://prometheus.io/docs/prometheus/latest/migration/>
    fn subquery(&self) -> String {
        format!("[{}s:{}s]", self.window.step - 1, self.window.resolution)
    }
}

#[derive(Clone, Copy)]
enum Resource {
    Cpu,
    Memory,
}

/// The node of every running pod, as series of value 1.
///
/// kube-state-metrics keeps reporting a finished pod's requests until the pod
/// is deleted, hence the phase. `topk` picks one node if a pod that was
/// recreated elsewhere is briefly reported twice; two would fail the join.
const RUNNING_PODS: &str = "topk by (namespace, pod) (1, \
     max by (namespace, pod, node) (kube_pod_info{node!=\"\"})) \
     * on (namespace, pod) group_left () \
     (max by (namespace, pod) (kube_pod_status_phase{phase=\"Running\"}) == 1)";

/// Per container and node, summed over each bucket's samples. `max` merges
/// the copies left by scraping one exporter through several targets.
fn container_query(grid: &Grid, selected: &str) -> String {
    format!(
        "sum_over_time((max by (namespace, pod, container) ({selected}) \
         * on (namespace, pod) group_left (node) ({RUNNING_PODS})){})",
        grid.subquery()
    )
}

fn request_query(grid: &Grid, resource: Resource) -> String {
    let resource = match resource {
        Resource::Cpu => "cpu",
        Resource::Memory => "memory",
    };
    container_query(
        grid,
        &format!("kube_pod_container_resource_requests{{resource=\"{resource}\"}}"),
    )
}

/// cAdvisor also reports each pod as a whole, without a container name, and
/// the pause container, which has no name or is called POD.
fn usage_query(grid: &Grid, resource: Resource) -> String {
    const CONTAINERS: &str = "{container!=\"\",container!=\"POD\"}";
    let selected = match resource {
        // Each sample is the mean rate since the previous one.
        Resource::Cpu => format!(
            "rate(container_cpu_usage_seconds_total{CONTAINERS}[{}s])",
            grid.window.resolution
        ),
        Resource::Memory => format!("container_memory_working_set_bytes{CONTAINERS}"),
    };
    container_query(grid, &selected)
}

/// Per node and resource, summed over each bucket's samples.
fn capacity_query(grid: &Grid) -> String {
    format!(
        "sum_over_time((max by (node, resource) \
         (kube_node_status_capacity{{resource=~\"cpu|memory|{}\"}})){})",
        recorded_gpu_resources().join("|"),
        grid.subquery()
    )
}

/// How many of each bucket's samples a node was present in.
fn presence_query(grid: &Grid) -> String {
    format!(
        "count_over_time((max by (node) (kube_node_status_capacity{{resource=\"cpu\"}})){})",
        grid.subquery()
    )
}

/// The labels of an info-style metric seen at any time in the window.
fn seen_query(grid: &Grid, metric: &str) -> String {
    format!("last_over_time({metric}[{}s])", grid.window.step)
}

// ------------------------------------------------------------ public API ---

/// A Prometheus that has the node capacities an estimate starts from.
pub(super) async fn find(client: &Client) -> Result<Option<ServiceHandle>> {
    let services = prometheus::find_services(client).await?;
    let now = prometheus::unix_now();
    first_working(services, |service| async move {
        const QUERY: &str = "count(kube_node_status_capacity{resource=\"cpu\"})";
        service_proxy::check_ready(client, &service)
            .await
            .map_err(|e| anyhow!("Prometheus is installed but not ready to answer yet ({e})"))?;
        let series = query_range(client, &service, QUERY, now - HOUR, now, 300).await?;
        Ok(!series.is_empty())
    })
    .await
}

/// Estimate the cost of a window, as a whole and over time.
pub async fn estimate(
    client: &Client,
    handle: &ServiceHandle,
    window: &str,
    settings: &CostSettings,
) -> Result<(Allocation, Trend)> {
    let grid = Grid::new(Window::parse(window)?, prometheus::unix_now());
    let run = |query: String| async move {
        let step = grid.window.step;
        query_range(client, handle, &query, grid.start + step, grid.end(), step).await
    };
    let (cpu_requests, memory_requests, cpu_usage, memory_usage) = try_join!(
        run(request_query(&grid, Resource::Cpu)),
        run(request_query(&grid, Resource::Memory)),
        run(usage_query(&grid, Resource::Cpu)),
        run(usage_query(&grid, Resource::Memory)),
    )?;
    let (capacity, presence, node_labels, node_info, live_nodes) = try_join!(
        run(capacity_query(&grid)),
        run(presence_query(&grid)),
        run(seen_query(&grid, "kube_node_labels")),
        run(seen_query(&grid, "kube_node_info")),
        live_nodes(client),
    )?;
    let recorded = Recorded {
        cpu_requests,
        memory_requests,
        cpu_usage,
        memory_usage,
        capacity,
        presence,
    };
    let profiles = node_profiles(&node_labels, &node_info, &live_nodes);
    let prices = PriceList::from_settings(settings);
    Ok(charge(&grid, &recorded, &profiles, &prices))
}

/// The cluster's current nodes. Without permission to list them, prices rely
/// on what Prometheus recorded about them.
async fn live_nodes(client: &Client) -> Result<Vec<Node>> {
    match Api::all(client.clone()).list(&ListParams::default()).await {
        Ok(nodes) => Ok(nodes.items),
        Err(kube::Error::Api(status)) if status.code == 403 => Ok(Vec::new()),
        Err(e) => Err(e).context("listing nodes"),
    }
}

/// Profiles by node name. Labels are only recorded where kube-state-metrics
/// has been told to export them, so the live node is preferred.
fn node_profiles(
    node_labels: &[Series],
    node_info: &[Series],
    live: &[Node],
) -> HashMap<String, NodeProfile> {
    let mut recorded: HashMap<&str, (Option<&Series>, Option<&str>)> = HashMap::new();
    for series in node_labels {
        recorded.entry(label(series, "node")).or_default().0 = Some(series);
    }
    for series in node_info {
        recorded.entry(label(series, "node")).or_default().1 = Some(label(series, "provider_id"));
    }
    let recorded = recorded.into_iter().map(|(node, (labels, provider_id))| {
        let labels = labels.map(|series| &series.metric);
        (
            node.to_string(),
            NodeProfile::from_metrics(labels, provider_id),
        )
    });
    let live = live.iter().filter_map(|node| {
        let name = node.metadata.name.clone()?;
        Some((name, NodeProfile::from_node(node)))
    });
    recorded.chain(live).collect()
}

fn label<'a>(series: &'a Series, name: &str) -> &'a str {
    series.metric.get(name).map_or("", String::as_str)
}

// -------------------------------------------------------------- charging ---

/// The results of the queries above.
#[derive(Default)]
struct Recorded {
    cpu_requests: Vec<Series>,
    memory_requests: Vec<Series>,
    cpu_usage: Vec<Series>,
    memory_usage: Vec<Series>,
    capacity: Vec<Series>,
    presence: Vec<Series>,
}

#[derive(PartialEq, Eq, Hash)]
struct ContainerKey<'a> {
    namespace: &'a str,
    pod: &'a str,
    name: &'a str,
    node: &'a str,
}

impl<'a> ContainerKey<'a> {
    fn of(series: &'a Series) -> Self {
        Self {
            namespace: label(series, "namespace"),
            pod: label(series, "pod"),
            name: label(series, "container"),
            node: label(series, "node"),
        }
    }
}

/// What was recorded in one bucket, in core-hours, GiB-hours and GPU-hours.
#[derive(Default)]
struct Bucket<'a> {
    containers: HashMap<ContainerKey<'a>, ContainerUse>,
    nodes: HashMap<&'a str, NodeUse>,
}

#[derive(Default)]
struct ContainerUse {
    cpu: Demand,
    memory: Demand,
}

#[derive(Default)]
struct NodeUse {
    hours: f64,
    /// Capacity times the hours it was available.
    capacity: NodeSize,
    charged_cpu: f64,
    charged_ram: f64,
}

/// Hand each sample to `add` with its bucket, converted to hours.
fn fill<'a, 'b>(
    grid: &Grid,
    buckets: &mut [Bucket<'b>],
    series: &'a [Series],
    mut add: impl FnMut(&mut Bucket<'b>, &'a Series, f64),
) {
    for one in series {
        for (at, value) in &one.values {
            if let Some(index) = grid.index(*at).filter(|_| value.is_finite()) {
                add(&mut buckets[index], one, value * grid.sample_hours());
            }
        }
    }
}

fn gather<'a>(grid: &Grid, recorded: &'a Recorded) -> Vec<Bucket<'a>> {
    let mut buckets: Vec<Bucket<'a>> = Vec::new();
    buckets.resize_with(grid.window.buckets as usize, Bucket::default);

    for (series, is_memory, is_request) in [
        (&recorded.cpu_requests, false, true),
        (&recorded.cpu_usage, false, false),
        (&recorded.memory_requests, true, true),
        (&recorded.memory_usage, true, false),
    ] {
        fill(grid, &mut buckets, series, |bucket, series, amount| {
            let container = bucket
                .containers
                .entry(ContainerKey::of(series))
                .or_default();
            let (demand, amount) = if is_memory {
                (&mut container.memory, amount / GIB)
            } else {
                (&mut container.cpu, amount)
            };
            if is_request {
                demand.add(amount, None);
            } else {
                demand.add(0.0, Some(amount));
            }
        });
    }
    fill(grid, &mut buckets, &recorded.capacity, |b, s, v| {
        let capacity = &mut b.nodes.entry(label(s, "node")).or_default().capacity;
        match label(s, "resource") {
            "cpu" => capacity.cores += v,
            "memory" => capacity.gib += v / GIB,
            _ => capacity.gpus += v,
        }
    });
    fill(grid, &mut buckets, &recorded.presence, |b, s, v| {
        b.nodes.entry(label(s, "node")).or_default().hours += v;
    });
    buckets
}

impl NodeUse {
    fn size(&self) -> NodeSize {
        NodeSize {
            cores: self.capacity.cores / self.hours,
            gib: self.capacity.gib / self.hours,
            gpus: self.capacity.gpus / self.hours,
        }
    }
}

/// What a container pays for: the larger of its requests and its usage.
fn charged(demand: &Demand) -> f64 {
    demand.requested.max(demand.used.unwrap_or(0.0))
}

fn charge(
    grid: &Grid,
    recorded: &Recorded,
    profiles: &HashMap<String, NodeProfile>,
    prices: &PriceList,
) -> (Allocation, Trend) {
    let mut totals: HashMap<String, Tally> = HashMap::new();
    let mut trend = Vec::new();
    for (index, bucket) in gather(grid, recorded).into_iter().enumerate() {
        let tallies = charge_bucket(bucket, profiles, prices);
        trend.push(TrendBucket {
            started_at: grid.bucket_start(index) * 1000,
            cost_by_namespace: tallies
                .iter()
                .map(|(name, tally)| (name.to_string(), tally.total_cost))
                .collect(),
        });
        for (name, tally) in tallies {
            let total = totals.entry(name.to_string()).or_default();
            total.charge(tally.cpu_cost, tally.ram_cost);
            total.cpu.add(tally.cpu.requested, tally.cpu.used);
            total.ram.add(tally.ram.requested, tally.ram.used);
        }
    }
    let trend = Trend {
        window: grid.window.name.to_string(),
        step: step_name(grid.window.step).to_string(),
        buckets: trend,
    };
    (allocation(grid.window, totals), trend)
}

fn charge_bucket<'a>(
    bucket: Bucket<'a>,
    profiles: &HashMap<String, NodeProfile>,
    prices: &PriceList,
) -> HashMap<&'a str, Tally> {
    let mut nodes = bucket.nodes;
    nodes.retain(|_, node| node.hours > 0.0);
    let unknown = NodeProfile::default();
    let unit_prices: HashMap<&str, UnitPrices> = nodes
        .iter()
        .map(|(name, node)| {
            let profile = profiles.get(*name).unwrap_or(&unknown);
            (*name, prices.unit_prices(profile, &node.size()))
        })
        .collect();

    let mut tallies: HashMap<&str, Tally> = HashMap::new();
    for (container, ContainerUse { cpu, memory }) in &bucket.containers {
        let (cores, gib) = (charged(cpu), charged(memory));
        let price = unit_prices
            .get(container.node)
            .copied()
            .unwrap_or(prices.list_prices());
        if let Some(node) = nodes.get_mut(container.node) {
            node.charged_cpu += cores;
            node.charged_ram += gib;
        }
        let tally = tallies.entry(container.namespace).or_default();
        tally.charge(cores * price.core, gib * price.gib);
        tally.cpu.add(cpu.requested, cpu.used);
        tally.ram.add(memory.requested, memory.used);
    }
    for (name, node) in &nodes {
        let price = unit_prices[name];
        let cores = (node.capacity.cores - node.charged_cpu).max(0.0);
        let gib = (node.capacity.gib - node.charged_ram).max(0.0);
        tallies
            .entry(IDLE)
            .or_default()
            .charge(cores * price.core, gib * price.gib);
    }
    tallies
}

impl Tally {
    fn charge(&mut self, cpu_cost: f64, ram_cost: f64) {
        self.cpu_cost += cpu_cost;
        self.ram_cost += ram_cost;
        self.total_cost += cpu_cost + ram_cost;
    }
}

#[cfg(test)]
mod tests {
    use super::super::pricing::{DEFAULT_CPU_PER_CORE_HOUR, DEFAULT_RAM_PER_GIB_HOUR};
    use super::*;

    const CPU: f64 = DEFAULT_CPU_PER_CORE_HOUR;
    const RAM: f64 = DEFAULT_RAM_PER_GIB_HOUR;
    /// 2024-01-02T13:20:00Z, in the middle of an hour and of a day.
    const NOW: i64 = 1_704_201_600;

    fn day() -> Grid {
        Grid::new(Window::parse("24h").unwrap(), NOW)
    }

    /// A series holding `level` during the given shares of the first buckets.
    fn series(grid: &Grid, labels: &[(&str, &str)], level: f64, shares: &[f64]) -> Series {
        let samples = (grid.window.step / grid.window.resolution) as f64;
        Series {
            metric: labels
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            values: shares
                .iter()
                .enumerate()
                .filter(|(_, share)| **share > 0.0)
                .map(|(i, share)| (grid.bucket_start(i + 1) as f64, level * samples * share))
                .collect(),
        }
    }

    fn container<'a>(namespace: &'a str, name: &'a str) -> [(&'a str, &'a str); 4] {
        [
            ("namespace", namespace),
            ("pod", "pod"),
            ("container", name),
            ("node", "n1"),
        ]
    }

    /// A node of 4 cores and 16 GiB, present for the given shares.
    fn with_node(grid: &Grid, shares: &[f64]) -> Recorded {
        let capacity = |resource, amount| {
            series(
                grid,
                &[("node", "n1"), ("resource", resource)],
                amount,
                shares,
            )
        };
        Recorded {
            capacity: vec![capacity("cpu", 4.0), capacity("memory", 16.0 * GIB)],
            presence: vec![series(grid, &[("node", "n1")], 1.0, shares)],
            ..Default::default()
        }
    }

    fn run(grid: &Grid, recorded: &Recorded) -> (Allocation, Trend) {
        let prices = PriceList::from_settings(&CostSettings::new());
        charge(grid, recorded, &HashMap::new(), &prices)
    }

    fn row<'a>(allocation: &'a Allocation, name: &str) -> &'a super::super::NamespaceCost {
        let found = allocation.namespaces.iter().find(|n| n.namespace == name);
        found.unwrap_or_else(|| panic!("no row for {name}"))
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn a_container_pays_for_the_larger_of_requests_and_usage() {
        let grid = day();
        let mut recorded = with_node(&grid, &[1.0]);
        // CPU: "calm" requests more than it uses, "busy" uses more. Taking the
        // maximum of the namespace's sums would give 3 cores, not 4.
        recorded.cpu_requests = vec![
            series(&grid, &container("shop", "calm"), 2.0, &[1.0]),
            series(&grid, &container("shop", "busy"), 0.5, &[1.0]),
        ];
        recorded.cpu_usage = vec![
            series(&grid, &container("shop", "calm"), 1.0, &[1.0]),
            series(&grid, &container("shop", "busy"), 2.0, &[1.0]),
        ];
        // Memory is decided separately, here by usage alone.
        recorded.memory_usage = vec![series(&grid, &container("shop", "calm"), 3.0 * GIB, &[1.0])];
        let (allocation, _) = run(&grid, &recorded);
        let shop = row(&allocation, "shop");
        assert!(close(shop.cpu_cost, 4.0 * CPU));
        assert!(close(shop.ram_cost, 3.0 * RAM));
        assert!(close(shop.total_cost, shop.cpu_cost + shop.ram_cost));
        assert!(close(shop.cpu_efficiency.unwrap(), 3.0 / 2.5));
    }

    #[test]
    fn idle_is_what_charges_leave_of_capacity_and_never_negative() {
        let grid = day();
        let mut recorded = with_node(&grid, &[1.0]);
        // More CPU used than the node has, and a quarter of its memory.
        recorded.cpu_usage = vec![series(&grid, &container("shop", "app"), 5.0, &[1.0])];
        recorded.memory_requests =
            vec![series(&grid, &container("shop", "app"), 4.0 * GIB, &[1.0])];
        let (allocation, _) = run(&grid, &recorded);
        let idle = row(&allocation, IDLE);
        assert!(idle.is_idle);
        assert_eq!(idle.cpu_cost, 0.0);
        assert!(close(idle.ram_cost, 12.0 * RAM));
        assert_eq!(idle.efficiency, None);
    }

    #[test]
    fn only_hours_with_data_are_billed() {
        let grid = day();
        let hourly = 4.0 * CPU + 16.0 * RAM;
        let (six_hours, trend) = run(&grid, &with_node(&grid, &[1.0; 6]));
        assert!(close(six_hours.total_cost, 6.0 * hourly));
        assert_eq!(trend.buckets.len(), 24);

        let nothing = run(&grid, &Recorded::default()).0;
        assert_eq!((nothing.total_cost, nothing.namespaces.len()), (0.0, 0));
    }

    #[test]
    fn gaps_are_not_billed() {
        let grid = day();
        let hourly = 4.0 * CPU + 16.0 * RAM;
        // An hour missing altogether, then half of one.
        let mut recorded = with_node(&grid, &[1.0, 0.0, 0.5, 1.0]);
        // NaN is a missing sample too.
        recorded.capacity[0]
            .values
            .push((grid.bucket_start(6) as f64, f64::NAN));
        let (allocation, trend) = run(&grid, &recorded);
        assert!(close(allocation.total_cost, 2.5 * hourly));
        assert!(trend.buckets[1].cost_by_namespace.is_empty());
        assert!(close(
            trend.buckets[2].cost_by_namespace[IDLE],
            0.5 * hourly
        ));
    }

    #[test]
    fn a_removed_node_keeps_the_price_of_its_recorded_capacity() {
        let grid = day();
        let recorded = with_node(&grid, &[1.0; 3]);
        // The node is not among the live ones; all that is left is metrics.
        let labels = [("node", "n1"), ("label_karpenter_sh_capacity_type", "spot")];
        let labels = [series(&grid, &labels, 1.0, &[1.0])];
        let info = [("node", "n1"), ("provider_id", "aws:///eu-west-1a/i-0abc")];
        let info = [series(&grid, &info, 1.0, &[1.0])];
        let prices = PriceList::from_settings(&CostSettings::new());
        let list = 3.0 * (4.0 * CPU + 16.0 * RAM);

        let unlabeled = node_profiles(&[], &info, &[]);
        let cost = charge(&grid, &recorded, &unlabeled, &prices).0.total_cost;
        assert!(close(cost, list));
        let spot = node_profiles(&labels, &info, &[]);
        let cost = charge(&grid, &recorded, &spot, &prices).0.total_cost;
        assert!(close(cost, list * 0.006655 / CPU));

        // Its recorded size also finds a price set for the node type.
        let mut settings = CostSettings::new();
        let key = "aws/-/4cpu-16gib/on-demand".to_string();
        settings.node_prices.insert(key, 2.0);
        let prices = PriceList::from_settings(&settings);
        let cost = charge(&grid, &recorded, &unlabeled, &prices).0.total_cost;
        assert!(close(cost, 6.0));
    }

    #[test]
    fn trend_adds_up_to_the_allocation() {
        let grid = Grid::new(Window::parse("7d").unwrap(), NOW);
        let mut recorded = with_node(&grid, &[0.3, 1.0, 1.0, 0.0, 1.0, 1.0, 1.0]);
        recorded.cpu_requests = vec![
            series(&grid, &container("a", "x"), 1.0, &[0.3, 1.0, 1.0]),
            series(&grid, &container("b", "x"), 0.5, &[0.0, 0.2, 1.0]),
        ];
        recorded.cpu_usage = vec![series(&grid, &container("a", "x"), 1.7, &[0.0, 1.0])];
        let (allocation, trend) = run(&grid, &recorded);
        let summed: f64 = trend
            .buckets
            .iter()
            .flat_map(|b| b.cost_by_namespace.values())
            .sum();
        assert!(allocation.total_cost > 0.0);
        assert!(close(summed, allocation.total_cost));
        assert_eq!((trend.step.as_str(), trend.buckets.len()), ("1d", 7));
        // Whole UTC days, up to midnight.
        assert_eq!(trend.buckets[6].started_at, 1_704_067_200_000);
    }

    #[test]
    fn efficiency_is_unknown_without_requests_or_without_usage() {
        let grid = day();
        let mut recorded = with_node(&grid, &[1.0]);
        recorded.cpu_usage = vec![series(&grid, &container("free", "x"), 1.0, &[1.0])];
        recorded.memory_requests = vec![series(&grid, &container("quiet", "x"), GIB, &[1.0])];
        let (allocation, _) = run(&grid, &recorded);
        for name in ["free", "quiet"] {
            let row = row(&allocation, name);
            assert_eq!((row.cpu_efficiency, row.ram_efficiency), (None, None));
            assert_eq!(row.efficiency, None);
        }
        assert_eq!(allocation.efficiency, None);
    }

    #[test]
    fn queries_sample_each_bucket_once_and_skip_what_must_not_count() {
        let grid = day();
        assert_eq!(grid.end(), 1_704_200_400);
        assert_eq!(grid.subquery(), "[3599s:300s]");
        for resource in [Resource::Cpu, Resource::Memory] {
            let usage = usage_query(&grid, resource);
            assert!(usage.contains(r#"container!="",container!="POD""#));
            for query in [usage, request_query(&grid, resource)] {
                assert!(query.contains(r#"kube_pod_status_phase{phase="Running"}"#));
            }
        }
        assert!(capacity_query(&grid).contains("cpu|memory|nvidia_com_gpu|amd_com_gpu"));
    }
}
