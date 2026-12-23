//! CPU and memory use of the nodes over time, from Prometheus.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

use anyhow::Result;

use crate::metrics::Usage;
use crate::prometheus::{self, Series};

/// The queries of a resource, best first. The kubelet measures what the
/// metrics API reports too. Some installations leave that out, but have the
/// node exporter, which measures the whole machine.
struct Queries {
    cpu: [String; 2],
    memory: [String; 2],
}

fn queries(step: i64) -> Queries {
    // A rate needs a few scrapes, and must not skip any between two points.
    let window = step.max(300);
    Queries {
        cpu: [
            format!(
                "max by (instance, node) (rate(container_cpu_usage_seconds_total{{id=\"/\"}}[{window}s]))"
            ),
            format!(
                "sum by (instance, node) (rate(node_cpu_seconds_total{{mode!~\"idle|iowait\"}}[{window}s]))"
            ),
        ],
        memory: [
            "max by (instance, node) (container_memory_working_set_bytes{id=\"/\"})".to_string(),
            "max by (instance, node) (node_memory_MemTotal_bytes - node_memory_MemAvailable_bytes)"
                .to_string(),
        ],
    }
}

/// (Unix seconds, value) pairs, oldest first.
pub type Points = Vec<(i64, f64)>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeUsage {
    pub node: String,
    pub cpu: Points,
    pub memory: Points,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    pub start: i64,
    pub end: i64,
    /// Seconds between two points.
    pub step: i64,
    pub nodes: Vec<NodeUsage>,
}

/// How many steps a history has, whatever time it covers.
const STEPS: i64 = 120;

/// The last `seconds` of the given nodes, or `None` without a Prometheus.
pub async fn fetch(
    client: &kube::Client,
    nodes: &[(String, Vec<IpAddr>)],
    seconds: i64,
) -> Result<Option<History>> {
    let Some(handle) = prometheus::find_service(client).await? else {
        return Ok(None);
    };
    let step = (seconds / STEPS).max(15);
    // Full steps, so that the points stay where they are between refreshes.
    let end = prometheus::unix_now() / step * step;
    let start = end - seconds;
    let queries = queries(step);
    let run = |query: String| {
        let handle = &handle;
        async move { prometheus::query_range(client, handle, &query, start, end, step).await }
    };
    let [cpu, cpu_exporter] = queries.cpu;
    let [memory, memory_exporter] = queries.memory;
    let (cpu, cpu_exporter, memory, memory_exporter) = futures::future::try_join4(
        run(cpu),
        run(cpu_exporter),
        run(memory),
        run(memory_exporter),
    )
    .await?;
    let nodes = nodes.iter().map(|(name, addresses)| NodeUsage {
        node: name.clone(),
        cpu: points_of(&[&cpu, &cpu_exporter], name, addresses),
        memory: points_of(&[&memory, &memory_exporter], name, addresses),
    });
    Ok(Some(History {
        start,
        end,
        step,
        nodes: nodes.collect(),
    }))
}

/// Whether the labels of a series name this node.
fn is_from(series: &Series, name: &str, addresses: &[IpAddr]) -> bool {
    let label = |label: &str| series.metric.get(label).map_or("", String::as_str);
    if !label("node").is_empty() {
        return label("node") == name;
    }
    let instance = label("instance");
    let address = instance.parse::<SocketAddr>().map(|address| address.ip());
    if let Ok(address) = address.or_else(|_| instance.parse::<IpAddr>()) {
        return addresses.contains(&address);
    }
    instance == name
        || instance
            .rsplit_once(':')
            .is_some_and(|(host, _)| host == name)
}

/// The points of a node from the first source that has any.
fn points_of(sources: &[&Vec<Series>], name: &str, addresses: &[IpAddr]) -> Points {
    let points = sources.iter().map(|source| {
        // More than one is the same node scraped twice.
        let of_node = source.iter().filter(|s| is_from(s, name, addresses));
        let points = of_node.map(|series| {
            let values = series.values.iter();
            let valid = values.filter(|(_, value)| value.is_finite() && *value >= 0.0);
            valid.map(|(at, value)| (*at as i64, *value)).collect()
        });
        points.max_by_key(Points::len).unwrap_or_default()
    });
    points
        .into_iter()
        .find(|points| !points.is_empty())
        .unwrap_or_default()
}

/// The sum of several nodes. Times at which one of them is between two of its
/// points but has none are left out, because the sum would show a drop.
pub fn sum<'a>(nodes: impl IntoIterator<Item = &'a Points>) -> Points {
    let nodes: Vec<&Points> = nodes.into_iter().filter(|p| !p.is_empty()).collect();
    let mut sums: BTreeMap<i64, (f64, usize)> = BTreeMap::new();
    for (at, value) in nodes.iter().copied().flatten() {
        let sum = sums.entry(*at).or_default();
        sum.0 += value;
        sum.1 += 1;
    }
    let expected = |at: i64| {
        let covers = |points: &&&Points| points[0].0 <= at && at <= points[points.len() - 1].0;
        nodes.iter().filter(covers).count()
    };
    sums.into_iter()
        .filter(|(at, (_, count))| *count == expected(*at))
        .map(|(at, (sum, _))| (at, sum))
        .collect()
}

/// Seconds between two of our own samples.
pub const SAMPLE_STEP: i64 = 15;

/// Add what the metrics API reports now, for clusters without Prometheus.
pub fn add_sample(history: &mut History, now: i64, seconds: i64, usage: &[(String, Usage)]) {
    let at = now / SAMPLE_STEP * SAMPLE_STEP;
    history.step = SAMPLE_STEP;
    history.end = at;
    history.start = at - seconds;
    for (name, usage) in usage {
        let index = history.nodes.iter().position(|node| node.node == *name);
        let index = index.unwrap_or_else(|| {
            history.nodes.push(NodeUsage {
                node: name.clone(),
                ..NodeUsage::default()
            });
            history.nodes.len() - 1
        });
        let node = &mut history.nodes[index];
        for (points, value) in [
            (&mut node.cpu, usage.cpu_cores),
            (&mut node.memory, usage.mem_bytes),
        ] {
            points.retain(|(time, _)| (history.start..at).contains(time));
            points.push((at, value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(labels: &[(&str, &str)], values: &[(f64, f64)]) -> Series {
        let labels = labels.iter();
        Series {
            metric: labels
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            values: values.to_vec(),
        }
    }

    #[test]
    fn series_are_matched_to_nodes_by_name_or_address() {
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let is_n1 = |labels: &[(&str, &str)]| is_from(&series(labels, &[]), "n1", &[ip]);
        assert!(is_n1(&[("node", "n1"), ("instance", "10.9.9.9:10250")]));
        assert!(!is_n1(&[("node", "n2"), ("instance", "10.0.0.1:10250")]));
        assert!(is_n1(&[("instance", "10.0.0.1:9100")]));
        assert!(!is_n1(&[("instance", "10.0.0.10:9100")]));
        assert!(is_n1(&[("instance", "n1")]));
        assert!(is_n1(&[("instance", "n1:9100")]));
        assert!(!is_n1(&[("instance", "n10")]) && !is_n1(&[]));
    }

    #[test]
    fn the_second_source_is_used_when_the_first_has_nothing() {
        let kubelet = vec![series(
            &[("instance", "n1")],
            &[(1.0, f64::NAN), (2.0, 3.0)],
        )];
        let exporter = vec![
            series(&[("instance", "n1:9100")], &[(1.0, 9.0)]),
            series(&[("instance", "n2:9100")], &[(1.0, 4.0)]),
        ];
        let sources = [&kubelet, &exporter];
        assert_eq!(points_of(&sources, "n1", &[]), [(2, 3.0)]);
        assert_eq!(points_of(&sources, "n2", &[]), [(1, 4.0)]);
        assert!(points_of(&sources, "n3", &[]).is_empty());
    }

    #[test]
    fn a_sum_leaves_out_gaps_but_follows_nodes_that_come_and_go() {
        let first = vec![(1, 1.0), (2, 1.0), (3, 1.0), (4, 1.0)];
        let gap = vec![(1, 2.0), (3, 2.0)];
        assert_eq!(sum([&first, &gap]), [(1, 3.0), (3, 3.0), (4, 1.0)]);
        assert_eq!(sum([&first, &Vec::new()]), first);
        assert!(sum([]).is_empty());
    }

    #[test]
    fn samples_replace_the_same_moment_and_expire() {
        let usage = |cpu_cores| {
            let mem_bytes = 5.0;
            vec![(
                "n1".to_string(),
                Usage {
                    cpu_cores,
                    mem_bytes,
                },
            )]
        };
        let mut history = History::default();
        add_sample(&mut history, 1000, 60, &usage(1.0));
        add_sample(&mut history, 1003, 60, &usage(2.0));
        add_sample(&mut history, 1020, 60, &usage(3.0));
        assert_eq!(history.nodes[0].cpu, [(990, 2.0), (1020, 3.0)]);
        add_sample(&mut history, 1065, 60, &usage(4.0));
        assert_eq!(history.nodes[0].cpu, [(1020, 3.0), (1065, 4.0)]);
        assert_eq!((history.start, history.end), (1005, 1065));
    }
}
