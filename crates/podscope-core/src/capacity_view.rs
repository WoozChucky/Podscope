//! What the capacity section of the Overview shows.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use podscope_observability::capacity::NodeCapacity;
use podscope_observability::cluster_history::{self, History, NodeUsage, Points};
use podscope_observability::is_absent;
use podscope_observability::metrics::{self, Usage};
use podscope_observability::prometheus::unix_now;

use crate::charts::{axis_ticks, runs, share, Frame, HOUR};
use crate::view_cache::ViewCache;

/// The time ranges to choose from, in seconds, and their names.
pub const RANGES: [(i64, &str); 4] = [
    (HOUR, "Last hour"),
    (6 * HOUR, "Last 6 hours"),
    (24 * HOUR, "Last 24 hours"),
    (7 * 24 * HOUR, "Last 7 days"),
];

/// What the requests of the pods mean.
pub const REQUESTED_HINT: &str =
    "What the pods reserve. A new pod only fits on a node if its requests are still free there.";
/// What the limits of the pods mean.
pub const LIMITS_HINT: &str =
    "What the pods may use at most, all together. Containers without a limit are not included.";

/// The nodes to show. Anything but these three is the name of a node.
pub const ALL: &str = "";
pub const CONTROL_PLANE: &str = "/control-plane";
pub const WORKERS: &str = "/workers";

/// Whether a node belongs to the chosen ones.
pub fn is_in(node: &NodeCapacity, scope: &str) -> bool {
    match scope {
        ALL => true,
        CONTROL_PLANE => node.is_control_plane,
        WORKERS => !node.is_control_plane,
        name => node.name == name,
    }
}

/// The groups of nodes to choose from and their names. Control plane and
/// workers are only there when the cluster has both.
pub fn node_groups(nodes: &[NodeCapacity]) -> Vec<(&'static str, String)> {
    let control_plane = nodes.iter().filter(|n| n.is_control_plane).count();
    let workers = nodes.len() - control_plane;
    let mut groups = vec![(ALL, format!("All {} nodes", nodes.len()))];
    if control_plane > 0 && workers > 0 {
        groups.push((CONTROL_PLANE, format!("Control plane ({control_plane})")));
        groups.push((WORKERS, format!("Workers ({workers})")));
    }
    groups
}

/// The chosen nodes, or all of them if the chosen node is gone.
pub fn known_scope(nodes: &[NodeCapacity], chosen: String) -> String {
    if nodes.iter().any(|node| is_in(node, &chosen)) {
        chosen
    } else {
        ALL.to_string()
    }
}

// ------------------------------------------------------------ history ---

/// Where a history comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Prometheus,
    /// What the metrics API reported while the page was open.
    Samples,
}

impl Source {
    /// Says where the history comes from.
    pub fn text(self) -> &'static str {
        match self {
            Self::Prometheus => "History from Prometheus",
            Self::Samples => "No Prometheus found, so this only shows the time this page was open",
        }
    }
}

/// How long to wait before the current usage is read again.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(cluster_history::SAMPLE_STEP as u64);
/// How long to wait before the history is read again.
pub const HISTORY_EVERY: Duration = Duration::from_secs(60);
/// How long Prometheus may take.
const HISTORY_TIMEOUT: Duration = Duration::from_secs(20);

/// Reads what the nodes use now and adds it to the samples of the connection.
/// Returns the current usage by node and all samples.
pub async fn sample_usage(
    client: &kube::Client,
    cache: &ViewCache,
) -> Result<(HashMap<String, Usage>, History), String> {
    let sample = metrics::fetch_nodes(client)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let mut samples = cache.usage_samples();
    cluster_history::add_sample(&mut samples, unix_now(), HOUR, &sample);
    cache.set_usage_samples(samples.clone());
    Ok((sample.into_iter().collect(), samples))
}

/// The last `seconds` from Prometheus, or the samples of the connection if the
/// cluster has no Prometheus. The nodes are given by name and addresses.
pub async fn load_history(
    client: &kube::Client,
    cache: &ViewCache,
    nodes: &[(String, Vec<IpAddr>)],
    seconds: i64,
) -> Result<(Source, History), String> {
    let fetch = cluster_history::fetch(client, nodes, seconds);
    match tokio::time::timeout(HISTORY_TIMEOUT, fetch).await {
        Ok(Ok(Some(found))) => Ok((Source::Prometheus, found)),
        Ok(Ok(None)) => Ok((Source::Samples, cache.usage_samples())),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(_) => Err("Prometheus did not answer in time".into()),
    }
}

/// Why there will be no line over time: neither source is there.
pub fn no_source_text(source: Source, usage_error: Option<&str>) -> Option<String> {
    let error = usage_error.filter(|error| is_absent(error))?;
    (source == Source::Samples).then(|| {
        format!("Nothing to show: {error}, and no Prometheus was found. Everything else works without them.")
    })
}

/// The sum of the shown nodes over time.
pub fn points_of(
    history: Option<&History>,
    shown: &[&NodeCapacity],
    pick: fn(&NodeUsage) -> &Points,
) -> Points {
    let nodes = history.into_iter().flat_map(|history| &history.nodes);
    let nodes = nodes.filter(|usage| shown.iter().any(|node| node.name == usage.node));
    cluster_history::sum(nodes.map(pick))
}

/// CPU cores and bytes of memory that the shown nodes use now, or `None` if
/// none of them reports it.
pub fn usage_now(usage: &HashMap<String, Usage>, shown: &[&NodeCapacity]) -> Option<(f64, f64)> {
    let used: Vec<&Usage> = shown.iter().filter_map(|n| usage.get(&n.name)).collect();
    (!used.is_empty()).then(|| {
        (
            used.iter().map(|u| u.cpu_cores).sum::<f64>(),
            used.iter().map(|u| u.mem_bytes).sum::<f64>(),
        )
    })
}

/// CPU cores and bytes of memory in use. Without the metrics API, the end of
/// the history is the best there is.
pub fn latest_usage(
    now: Option<(f64, f64)>,
    cpu: &Points,
    memory: &Points,
) -> (Option<f64>, Option<f64>) {
    (
        now.map(|(cpu, _)| cpu).or(cpu.last().map(|p| p.1)),
        now.map(|(_, memory)| memory).or(memory.last().map(|p| p.1)),
    )
}

/// Says that the current usage leaves out some of the shown nodes.
pub fn missing_text(usage: &HashMap<String, Usage>, shown: &[&NodeCapacity]) -> Option<String> {
    let missing = missing_count(usage, shown);
    (missing > 0).then(|| {
        format!(
            "⚠ In use leaves out nodes that report no metrics: {missing} of {}",
            shown.len()
        )
    })
}

/// How many of the shown nodes report no usage.
fn missing_count(usage: &HashMap<String, Usage>, shown: &[&NodeCapacity]) -> usize {
    let missing = shown.iter().filter(|n| !usage.contains_key(&n.name));
    missing.count()
}

// ------------------------------------------------------------- numbers ---

/// What an amount counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unit {
    Cores,
    Bytes,
}

const MIB: f64 = 1024.0 * 1024.0;
const GIB: f64 = 1024.0 * MIB;

impl Unit {
    /// An amount with its unit.
    pub fn text(self, value: f64) -> String {
        match self {
            Self::Cores if value < 10.0 => format!("{value:.2} cores"),
            Self::Cores => format!("{value:.1} cores"),
            Self::Bytes if value < GIB => format!("{:.0} MiB", value / MIB),
            Self::Bytes => format!("{:.1} GiB", value / GIB),
        }
    }

    /// What one step on the axis counts, and its name.
    pub fn axis(self, max: f64) -> (f64, &'static str) {
        match self {
            Self::Cores => (1.0, ""),
            Self::Bytes if max < GIB => (MIB, " MiB"),
            Self::Bytes => (GIB, " GiB"),
        }
    }
}

/// A share as text.
pub fn percent(share: f64) -> String {
    match share * 100.0 {
        p if p > 0.0 && p < 1.0 => "<1%".to_string(),
        p => format!("{p:.0}%"),
    }
}

/// How a bar looks that gets close to its end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Normal,
    Warning,
    Error,
    /// The limits go beyond the whole, which is allowed.
    Over,
}

/// The look of a bar for its share of the whole.
pub fn tone(share: Option<f64>) -> Tone {
    match share {
        Some(share) if share >= 0.95 => Tone::Error,
        Some(share) if share >= 0.8 => Tone::Warning,
        _ => Tone::Normal,
    }
}

// --------------------------------------------------------------- bars ---

/// One bar and the amount beside it.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub text: String,
    pub share: Option<f64>,
    pub tone: Tone,
}

/// The pods on the nodes, of those that fit.
pub fn pods_bar(scheduled: f64, allocatable: f64) -> Bar {
    let share = share(scheduled, allocatable);
    Bar {
        text: scheduled.to_string(),
        share,
        tone: tone(share),
    }
}

/// How much of a resource is used, requested and allowed by limits.
#[derive(Clone, Debug, PartialEq)]
pub struct ResourceBars {
    /// What pods can use.
    pub total: String,
    pub total_hint: String,
    /// The risk, if the limits add up to more than the nodes have.
    pub overcommitted: Option<String>,
    pub used: Bar,
    pub requested: Bar,
    pub limits: Bar,
}

/// Puts the amounts of a resource in relation to what pods can use.
pub fn resource_bars(
    unit: Unit,
    used: Option<f64>,
    requested: f64,
    limits: f64,
    allocatable: f64,
    capacity: f64,
) -> ResourceBars {
    let used_share = used.and_then(|used| share(used, allocatable));
    let requested_share = share(requested, allocatable);
    let limits_share = share(limits, allocatable);
    let is_overcommitted = limits_share.is_some_and(|share| share > 1.0);
    let effect = match unit {
        Unit::Cores => "slowed down",
        Unit::Bytes => "stopped",
    };
    ResourceBars {
        total: unit.text(allocatable),
        total_hint: format!(
            "The nodes have {}, of which pods can use {}",
            unit.text(capacity),
            unit.text(allocatable)
        ),
        overcommitted: is_overcommitted.then(|| {
            format!(
                "The limits add up to more than the nodes have. If the pods need all of it at \
                 once, some are {effect}."
            )
        }),
        used: Bar {
            text: used.map_or("–".to_string(), |used| unit.text(used)),
            share: used_share,
            tone: tone(used_share),
        },
        requested: Bar {
            text: unit.text(requested),
            share: requested_share,
            tone: tone(requested_share),
        },
        limits: Bar {
            text: unit.text(limits),
            share: limits_share,
            tone: if is_overcommitted {
                Tone::Over
            } else {
                Tone::Normal
            },
        },
    }
}

// -------------------------------------------------------------- chart ---

/// A line across the chart.
#[derive(Clone, Debug, PartialEq)]
pub struct Tick {
    pub value: f64,
    /// Distance from the top, from 0 to 100.
    pub y: f64,
    pub label: String,
}

/// A single point of a chart that the user reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// Distance from the left, from 0 to 100.
    pub x: f64,
    /// Distance from the top, from 0 to 100.
    pub y: f64,
    pub value: String,
    pub time: String,
}

/// The use of a resource over time, scaled to a square of 100.
#[derive(Clone, Debug, PartialEq)]
pub struct UsagePlot {
    /// The points, in runs without a gap.
    pub runs: Vec<Vec<(f64, f64)>>,
    pub ticks: Vec<Tick>,
    /// The amount at the upper edge.
    pub top: f64,
    /// The latest amount.
    pub last: Option<String>,
    /// The chart in words, for screen readers.
    pub summary: String,
}

impl UsagePlot {
    /// Scales the points of a resource called `label`.
    pub fn new(label: &str, unit: Unit, points: &Points, frame: &Frame) -> Self {
        let values = || points.iter().map(|(_, value)| *value);
        let max = values().fold(0.0, f64::max);
        let min = values().fold(f64::INFINITY, f64::min);
        let (scale, suffix) = unit.axis(max);
        let ticks = axis_ticks(max / scale);
        let top = ticks.last().copied().unwrap_or(1.0) * scale;
        let ticks = ticks.into_iter().map(|value| Tick {
            value,
            y: 100.0 - value * scale / top * 100.0,
            label: format!("{}{suffix}", (value * 1000.0).round() / 1000.0),
        });
        Self {
            runs: runs(points, frame, top),
            ticks: ticks.collect(),
            top,
            last: points.last().map(|(_, value)| unit.text(*value)),
            summary: format!(
                "{label} from {} to {}: lowest {}, highest {}. \
                 Use the arrow keys to read single values.",
                frame.local(frame.start, "%-d %b %H:%M"),
                frame.local(frame.end, "%-d %b %H:%M"),
                unit.text(min),
                unit.text(max),
            ),
        }
    }

    /// Where an amount is, from 0 at the top to 100.
    pub fn y(&self, value: f64) -> f64 {
        100.0 - value / self.top * 100.0
    }

    /// The point at a moment. The same moment is marked in all charts, and a
    /// chart can have no point there.
    pub fn mark(&self, unit: Unit, points: &Points, frame: &Frame, at: i64) -> Option<Mark> {
        let (at, value) = points.iter().find(|p| p.0 == at).copied()?;
        Some(Mark {
            x: frame.x(at),
            y: self.y(value),
            value: unit.text(value),
            time: frame.moment(at),
        })
    }
}

/// Said instead of a chart that has no line to draw.
pub fn no_line_text(source: Source) -> &'static str {
    match source {
        Source::Samples => "The first points appear in half a minute",
        Source::Prometheus => {
            "Prometheus has too little data about these nodes for this time range"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cluster_without_sources_says_so_once() {
        let absent = Some(metrics::NOT_INSTALLED);
        assert!(no_source_text(Source::Samples, absent).is_some());
        assert_eq!(no_source_text(Source::Prometheus, absent), None);
        assert_eq!(no_source_text(Source::Samples, Some("down")), None);
        assert_eq!(no_source_text(Source::Samples, None), None);
    }

    fn node(name: &str, is_control_plane: bool) -> NodeCapacity {
        NodeCapacity {
            name: name.to_string(),
            is_control_plane,
            ..NodeCapacity::default()
        }
    }

    #[test]
    fn bars_say_when_little_is_left() {
        assert_eq!(share(1.0, 0.0), None);
        assert_eq!(tone(None), Tone::Normal);
        assert_eq!(tone(share(79.0, 100.0)), Tone::Normal);
        assert_eq!(tone(share(80.0, 100.0)), Tone::Warning);
        assert_eq!(tone(share(120.0, 100.0)), Tone::Error);
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(0.004), "<1%");
        assert_eq!(percent(5.883), "588%");
    }

    #[test]
    fn amounts_are_short() {
        assert_eq!(Unit::Cores.text(0.334), "0.33 cores");
        assert_eq!(Unit::Cores.text(141.2), "141.2 cores");
        assert_eq!(Unit::Bytes.text(300.0 * MIB), "300 MiB");
        assert_eq!(Unit::Bytes.text(15.31 * GIB), "15.3 GiB");
    }

    #[test]
    fn groups_need_both_kinds_of_nodes() {
        let nodes = [node("a", true), node("b", false), node("c", false)];
        let names = |nodes| -> Vec<String> {
            let groups = node_groups(nodes);
            groups.into_iter().map(|(_, name)| name).collect()
        };
        assert_eq!(
            names(&nodes),
            ["All 3 nodes", "Control plane (1)", "Workers (2)"]
        );
        assert_eq!(names(&nodes[1..]), ["All 2 nodes"]);
        assert!(is_in(&nodes[0], CONTROL_PLANE) && !is_in(&nodes[0], WORKERS));
        assert_eq!(known_scope(&nodes, "b".to_string()), "b");
        assert_eq!(known_scope(&nodes, "gone".to_string()), ALL);
    }

    #[test]
    fn only_the_shown_nodes_count() {
        let nodes = [node("a", false), node("b", false)];
        let usage = HashMap::from(["a", "c"].map(|name| {
            let usage = Usage {
                cpu_cores: 1.0,
                mem_bytes: 2.0,
            };
            (name.to_string(), usage)
        }));
        let shown: Vec<&NodeCapacity> = nodes.iter().collect();
        assert_eq!(usage_now(&usage, &shown), Some((1.0, 2.0)));
        assert_eq!(missing_count(&usage, &shown), 1);
        assert_eq!(
            missing_text(&usage, &shown).as_deref(),
            Some("⚠ In use leaves out nodes that report no metrics: 1 of 2")
        );
        assert_eq!(missing_text(&usage, &shown[..1]), None);
        assert_eq!(usage_now(&usage, &shown[1..]), None);
        let history = History {
            nodes: ["a", "c"]
                .map(|name| NodeUsage {
                    node: name.to_string(),
                    cpu: vec![(0, 1.0)],
                    memory: Vec::new(),
                })
                .to_vec(),
            ..History::default()
        };
        assert_eq!(points_of(Some(&history), &shown, |n| &n.cpu), [(0, 1.0)]);
        assert!(points_of(None, &shown, |n| &n.cpu).is_empty());
    }

    #[test]
    fn the_history_stands_in_for_unknown_current_usage() {
        let cpu = vec![(0, 1.0), (60, 2.0)];
        let none = Points::new();
        assert_eq!(
            latest_usage(Some((3.0, 4.0)), &cpu, &none),
            (Some(3.0), Some(4.0))
        );
        assert_eq!(latest_usage(None, &cpu, &none), (Some(2.0), None));
    }

    #[test]
    fn limits_may_go_beyond_what_the_nodes_have() {
        let bars = resource_bars(Unit::Cores, None, 3.5, 6.0, 4.0, 4.5);
        assert_eq!(bars.total, "4.00 cores");
        assert_eq!(
            bars.total_hint,
            "The nodes have 4.50 cores, of which pods can use 4.00 cores"
        );
        assert_eq!((bars.used.text.as_str(), bars.used.share), ("–", None));
        assert_eq!(bars.requested.tone, Tone::Warning);
        assert_eq!(bars.limits.tone, Tone::Over);
        assert_eq!(
            bars.overcommitted.unwrap(),
            "The limits add up to more than the nodes have. If the pods need all of it at once, \
             some are slowed down."
        );
        let bars = resource_bars(Unit::Cores, None, 0.0, 4.0, 4.0, 4.5);
        assert_eq!((bars.overcommitted, bars.limits.tone), (None, Tone::Normal));
        assert_eq!(pods_bar(12.0, 110.0).text, "12");
    }

    #[test]
    fn a_plot_has_an_axis_in_the_unit_of_its_values() {
        let frame = Frame {
            start: 0,
            end: HOUR,
            step: 60,
            utc_offset: 0,
        };
        let points = vec![(0, 2.0 * GIB), (60, 4.0 * GIB)];
        let plot = UsagePlot::new("Memory", Unit::Bytes, &points, &frame);
        assert_eq!(plot.top, 4.0 * GIB);
        assert_eq!(plot.y(GIB), 75.0);
        let labels: Vec<&str> = plot.ticks.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["0 GiB", "1 GiB", "2 GiB", "3 GiB", "4 GiB"]);
        assert_eq!((plot.ticks[0].y, plot.ticks[4].y), (100.0, 0.0));
        assert_eq!(plot.last.as_deref(), Some("4.0 GiB"));
        let mark = plot.mark(Unit::Bytes, &points, &frame, 60).unwrap();
        assert_eq!((mark.x, mark.y), (frame.x(60), 0.0));
        assert_eq!(
            (mark.value.as_str(), mark.time.as_str()),
            ("4.0 GiB", "Thu 00:01")
        );
        assert_eq!(plot.mark(Unit::Bytes, &points, &frame, 61), None);
        assert_eq!(
            plot.summary,
            "Memory from 1 Jan 00:00 to 1 Jan 01:00: lowest 2.0 GiB, highest 4.0 GiB. \
             Use the arrow keys to read single values."
        );
    }
}
