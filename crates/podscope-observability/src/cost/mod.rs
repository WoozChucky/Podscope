//! What a cluster costs, per namespace and over time.
//!
//! Figures come from Kubecost or OpenCost when one of them is installed, and
//! otherwise from an estimate based on the cluster's own Prometheus.

pub mod backend;
pub mod estimate;
pub mod pricing;

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use anyhow::{anyhow, Result};
use futures::future::BoxFuture;
use futures::FutureExt;

pub use crate::service_proxy::ServiceHandle;
use crate::settings::{PROVIDER_AUTO, PROVIDER_OFF};
pub use backend::{fetch_allocation, fetch_trend, measured_provider, KUBECOST, OPEN_COST};

/// The name OpenCost gives to capacity no workload was charged for.
pub const IDLE: &str = "__idle__";

// --------------------------------------------------------------- windows ---

/// The look-back periods on offer.
pub const WINDOWS: [&str; 3] = ["24h", "7d", "30d"];
pub const DEFAULT_WINDOW: &str = WINDOWS[0];

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

/// How a look-back period is divided up.
#[derive(Clone, Copy, Debug)]
struct Window {
    name: &'static str,
    /// Seconds per trend bucket.
    step: i64,
    buckets: i64,
    /// Seconds between the samples read within a bucket. Longer windows are
    /// sampled more coarsely to keep Prometheus queries affordable.
    resolution: i64,
}

impl Window {
    fn parse(name: &str) -> Result<Self> {
        let (name, step, buckets, resolution) = match name {
            "24h" => (WINDOWS[0], HOUR, 24, 5 * 60),
            "7d" => (WINDOWS[1], DAY, 7, 10 * 60),
            "30d" => (WINDOWS[2], DAY, 30, 30 * 60),
            other => return Err(anyhow!("there is no cost window \"{other}\"")),
        };
        Ok(Self {
            name,
            step,
            buckets,
            resolution,
        })
    }
}

fn step_name(step: i64) -> &'static str {
    if step == HOUR {
        "1h"
    } else {
        "1d"
    }
}

// --------------------------------------------------------------- figures ---

/// A cluster's cost over one window.
#[derive(Clone, Debug, PartialEq)]
pub struct Allocation {
    pub window: String,
    pub currency: String,
    pub total_cost: f64,
    /// Most expensive first. Includes idle capacity, marked `is_idle`.
    pub namespaces: Vec<NamespaceCost>,
    pub efficiency: Option<ClusterEfficiency>,
}

/// One namespace's cost. Each efficiency is usage as a share of requests, and
/// `None` when nothing was requested or usage is unknown.
#[derive(Clone, Debug, PartialEq)]
pub struct NamespaceCost {
    pub namespace: String,
    pub cpu_cost: f64,
    pub ram_cost: f64,
    pub pv_cost: f64,
    pub network_cost: f64,
    pub total_cost: f64,
    /// CPU and memory efficiency, weighted by what each cost.
    pub efficiency: Option<f64>,
    pub cpu_efficiency: Option<f64>,
    pub ram_efficiency: Option<f64>,
    pub is_idle: bool,
}

/// Usage as a share of requests across all namespaces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClusterEfficiency {
    pub cpu: Option<f64>,
    pub ram: Option<f64>,
}

/// Cost over time.
#[derive(Clone, Debug, PartialEq)]
pub struct Trend {
    pub window: String,
    /// `1h` or `1d`.
    pub step: String,
    /// Oldest first.
    pub buckets: Vec<TrendBucket>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrendBucket {
    /// Unix milliseconds.
    pub started_at: i64,
    /// Includes idle capacity, under [`IDLE`].
    pub cost_by_namespace: HashMap<String, f64>,
}

/// How much of a resource was requested and used, in resource-hours.
#[derive(Clone, Copy, Debug, Default)]
struct Demand {
    requested: f64,
    /// `None` until a usage figure is seen.
    used: Option<f64>,
}

impl Demand {
    fn add(&mut self, requested: f64, used: Option<f64>) {
        self.requested += requested;
        if let Some(used) = used {
            *self.used.get_or_insert(0.0) += used;
        }
    }

    fn efficiency(&self) -> Option<f64> {
        self.used
            .filter(|_| self.requested > 0.0)
            .map(|used| used / self.requested)
    }
}

/// Running totals for one namespace.
#[derive(Clone, Copy, Debug, Default)]
struct Tally {
    cpu_cost: f64,
    ram_cost: f64,
    pv_cost: f64,
    network_cost: f64,
    total_cost: f64,
    cpu: Demand,
    ram: Demand,
}

impl Tally {
    fn into_cost(self, namespace: String) -> NamespaceCost {
        let is_idle = namespace == IDLE;
        let known = |demand: Demand| demand.efficiency().filter(|_| !is_idle);
        let (cpu, ram) = (known(self.cpu), known(self.ram));
        NamespaceCost {
            namespace,
            cpu_cost: self.cpu_cost,
            ram_cost: self.ram_cost,
            pv_cost: self.pv_cost,
            network_cost: self.network_cost,
            total_cost: self.total_cost,
            efficiency: weighted_mean([(cpu, self.cpu_cost), (ram, self.ram_cost)]),
            cpu_efficiency: cpu,
            ram_efficiency: ram,
            is_idle,
        }
    }
}

/// The mean of the known values, by weight.
fn weighted_mean(values: [(Option<f64>, f64); 2]) -> Option<f64> {
    let (mut sum, mut weights) = (0.0, 0.0);
    for (value, weight) in values {
        if let Some(value) = value {
            sum += value * weight;
            weights += weight;
        }
    }
    (weights > 0.0).then_some(sum / weights)
}

fn allocation(window: Window, tallies: HashMap<String, Tally>) -> Allocation {
    let (mut cpu, mut ram) = (Demand::default(), Demand::default());
    for (_, tally) in tallies.iter().filter(|(name, _)| *name != IDLE) {
        // Requests with unknown usage would make the cluster look idle.
        for (total, part) in [(&mut cpu, tally.cpu), (&mut ram, tally.ram)] {
            if part.used.is_some() {
                total.add(part.requested, part.used);
            }
        }
    }
    let efficiency = ClusterEfficiency {
        cpu: cpu.efficiency(),
        ram: ram.efficiency(),
    };
    let mut namespaces: Vec<NamespaceCost> = tallies
        .into_iter()
        .map(|(name, tally)| tally.into_cost(name))
        .collect();
    namespaces.sort_by(|a, b| {
        b.total_cost
            .total_cmp(&a.total_cost)
            .then_with(|| a.namespace.cmp(&b.namespace))
    });
    Allocation {
        window: window.name.to_string(),
        currency: "USD".to_string(),
        total_cost: namespaces.iter().map(|n| n.total_cost).sum(),
        namespaces,
        efficiency: (efficiency.cpu.is_some() || efficiency.ram.is_some()).then_some(efficiency),
    }
}

// ------------------------------------------------------------- detection ---

/// The outcome of looking for a cost source.
#[derive(Clone, Debug, PartialEq)]
pub enum Detection {
    /// Cost monitoring is turned off.
    Off,
    /// No source works, and at least one could not be checked.
    Failed(String),
    /// The cluster has no cost source.
    NotDetected,
    Detected {
        provider_id: String,
        display_name: String,
        /// The service to read from.
        handle: Option<ServiceHandle>,
        /// Whether figures come from a cost backend, not from the estimate.
        measured: bool,
    },
}

/// A place cost figures can come from.
#[derive(Clone, Copy)]
struct Source {
    id: &'static str,
    display_name: &'static str,
    measured: bool,
}

/// In order of preference.
const SOURCES: [Source; 3] = [
    Source {
        id: KUBECOST.id,
        display_name: KUBECOST.display_name,
        measured: true,
    },
    Source {
        id: OPEN_COST.id,
        display_name: OPEN_COST.display_name,
        measured: true,
    },
    Source {
        id: "estimated",
        display_name: "Estimate",
        measured: false,
    },
];

/// A source that hangs must not keep the next one from being tried.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// Find the cost source the `provider` setting asks for. A source counts as
/// found once it has answered a small query.
pub async fn detect_source(client: &kube::Client, provider: &str) -> Detection {
    detect(provider, |source| {
        async move {
            let probe = async {
                match measured_provider(source.id) {
                    Some(provider) => backend::find(client, provider).await,
                    None => estimate::find(client).await,
                }
            };
            tokio::time::timeout(PROBE_TIMEOUT, probe)
                .await
                .unwrap_or_else(|_| Err(anyhow!("{} did not answer in time", source.display_name)))
        }
        .boxed()
    })
    .await
}

async fn detect<'a>(
    provider: &str,
    probe: impl Fn(Source) -> BoxFuture<'a, Result<Option<ServiceHandle>>>,
) -> Detection {
    if provider == PROVIDER_OFF {
        return Detection::Off;
    }
    let wanted = SOURCES
        .iter()
        .filter(|source| provider == PROVIDER_AUTO || provider == source.id);
    let mut failures: Vec<String> = Vec::new();
    for source in wanted {
        match probe(*source).await {
            Ok(Some(handle)) => {
                return Detection::Detected {
                    provider_id: source.id.to_string(),
                    display_name: source.display_name.to_string(),
                    handle: Some(handle),
                    measured: source.measured,
                }
            }
            Ok(None) => {}
            Err(e) => {
                // Without access to services, every source fails alike.
                let failure = format!("{e:#}");
                if !failures.contains(&failure) {
                    failures.push(failure);
                }
            }
        }
    }
    if failures.is_empty() {
        Detection::NotDetected
    } else {
        Detection::Failed(failures.join("; "))
    }
}

/// The first service that passes a check, or the first failure if none does.
async fn first_working<F, Fut>(
    services: Vec<ServiceHandle>,
    check: F,
) -> Result<Option<ServiceHandle>>
where
    F: Fn(ServiceHandle) -> Fut,
    Fut: Future<Output = Result<bool>>,
{
    let mut failure = None;
    for service in services {
        match check(service.clone()).await {
            Ok(true) => return Ok(Some(service)),
            Ok(false) => {}
            Err(e) => failure = failure.or(Some(e)),
        }
    }
    failure.map_or(Ok(None), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;

    fn handle(name: &str) -> ServiceHandle {
        ServiceHandle::for_test(name)
    }

    /// Detect with a fixed outcome per source, and report what was found.
    fn outcome(provider: &str, probe: fn(&str) -> Result<Option<ServiceHandle>>) -> Detection {
        block_on(detect(provider, |source| {
            async move { probe(source.id) }.boxed()
        }))
    }

    fn found(detection: &Detection) -> Option<(&str, bool)> {
        match detection {
            Detection::Detected {
                provider_id,
                measured,
                ..
            } => Some((provider_id, *measured)),
            _ => None,
        }
    }

    #[test]
    fn auto_prefers_kubecost_then_opencost_then_the_estimate() {
        let all = outcome("auto", |id| Ok(Some(handle(id))));
        assert_eq!(found(&all), Some(("kubecost", true)));
        let two = outcome("auto", |id| Ok((id != "kubecost").then(|| handle(id))));
        assert_eq!(found(&two), Some(("opencost", true)));
        let one = outcome("auto", |id| Ok((id == "estimated").then(|| handle(id))));
        assert_eq!(found(&one), Some(("estimated", false)));
        assert_eq!(outcome("auto", |_| Ok(None)), Detection::NotDetected);
    }

    #[test]
    fn a_failing_source_does_not_hide_a_working_one() {
        let works = outcome("auto", |id| match id {
            "kubecost" => Err(anyhow!("down")),
            _ => Ok(Some(handle(id))),
        });
        assert_eq!(found(&works), Some(("opencost", true)));
        let fails = outcome("auto", |id| match id {
            "estimated" => Ok(None),
            _ => Err(anyhow!("denied")),
        });
        assert_eq!(fails, Detection::Failed("denied".to_string()));
    }

    #[test]
    fn a_setting_limits_the_search() {
        let all = |provider| outcome(provider, |id| Ok(Some(handle(id))));
        assert_eq!(all("off"), Detection::Off);
        assert_eq!(all("something-else"), Detection::NotDetected);
        for id in ["kubecost", "opencost", "estimated"] {
            assert_eq!(found(&all(id)).unwrap().0, id);
        }
    }

    #[test]
    fn a_second_service_is_tried_when_the_first_fails() {
        let services = || vec![handle("old"), handle("empty"), handle("good")];
        let check = |last: Result<bool, &'static str>| {
            block_on(first_working(services(), |service| async move {
                match service.name.as_str() {
                    "old" => Err(anyhow!("down")),
                    "empty" => Ok(false),
                    _ => last.map_err(|e| anyhow!(e)),
                }
            }))
        };
        assert_eq!(check(Ok(true)).unwrap(), Some(handle("good")));
        assert_eq!(check(Err("late")).unwrap_err().to_string(), "down");
    }

    #[test]
    fn efficiency_is_unknown_when_nothing_was_requested() {
        let mut demand = Demand::default();
        demand.add(0.0, Some(3.0));
        assert_eq!(demand.efficiency(), None);
        demand.add(2.0, None);
        assert_eq!(demand.efficiency(), Some(1.5));
    }

    #[test]
    fn windows_are_hourly_for_a_day_and_daily_beyond() {
        for (name, step, buckets) in [("24h", HOUR, 24), ("7d", DAY, 7), ("30d", DAY, 30)] {
            let window = Window::parse(name).unwrap();
            assert_eq!((window.step, window.buckets), (step, buckets));
            assert_eq!(window.step % window.resolution, 0);
        }
        assert!(Window::parse("1y").is_err());
        assert_eq!(DEFAULT_WINDOW, "24h");
    }
}
