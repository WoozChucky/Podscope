//! Charts: scales, axes and labels, and the samples of CPU and memory behind
//! them.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::Duration;

use k8s_openapi::jiff::Timestamp;
use podscope_observability::cluster_history::{self, Points};
use podscope_observability::is_absent;
use podscope_observability::metrics::{self, PodMetric, Usage};
use podscope_observability::{node_history, pod_history};
use serde_json::Value;

/// The keys that move between the points of a chart.
pub use keyboard_types::Key;

/// Seconds in an hour.
pub const HOUR: i64 = 3600;

/// Round axis values from zero to at least `max`.
pub fn axis_ticks(max: f64) -> Vec<f64> {
    if !max.is_finite() || max <= 0.0 {
        return vec![0.0, 1.0];
    }
    let rough = max / 4.0;
    let magnitude = 10f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|factor| factor * magnitude)
        .find(|step| *step >= rough)
        .unwrap_or(10.0 * magnitude);
    let steps = (max / step).ceil() as usize;
    (0..=steps).map(|index| index as f64 * step).collect()
}

/// A part of a whole, unless there is no whole.
pub fn share(part: f64, whole: f64) -> Option<f64> {
    (whole > 0.0).then_some(part / whole)
}

// -------------------------------------------------------- time charts ---

/// The time a chart covers, in Unix seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub start: i64,
    pub end: i64,
    /// Seconds between two points.
    pub step: i64,
    /// Seconds to add for the time zone of the user.
    pub utc_offset: i64,
}

impl Frame {
    /// The time that a history covers.
    pub fn new(history: &cluster_history::History, utc_offset: i64) -> Self {
        Self {
            start: history.start,
            end: history.end,
            step: history.step,
            utc_offset,
        }
    }

    /// Where a moment is, from 0 to 100.
    pub fn x(&self, at: i64) -> f64 {
        (at - self.start) as f64 / (self.end - self.start).max(1) as f64 * 100.0
    }

    /// A moment in the time zone of the user.
    pub fn local(&self, at: i64, format: &str) -> String {
        let time = Timestamp::from_second(at + self.utc_offset);
        time.map_or(String::new(), |time| time.strftime(format).to_string())
    }

    /// The time of a single point, with seconds if the points are that close.
    pub fn moment(&self, at: i64) -> String {
        let format = if self.step < 60 {
            "%a %H:%M:%S"
        } else {
            "%a %H:%M"
        };
        self.local(at, format)
    }

    /// Round local times, away from the edges, where a label has no room.
    pub fn ticks(&self) -> Vec<(f64, String)> {
        let seconds = self.end - self.start;
        let (every, format) = if seconds <= HOUR {
            (HOUR / 6, "%H:%M")
        } else if seconds <= 6 * HOUR {
            (HOUR, "%H:%M")
        } else if seconds <= 24 * HOUR {
            (4 * HOUR, "%H:%M")
        } else {
            (24 * HOUR, "%-d %b")
        };
        let first = (self.start + self.utc_offset).div_euclid(every) * every - self.utc_offset;
        (1..=seconds / every + 1)
            .map(|index| first + index * every)
            .map(|at| (self.x(at), self.local(at, format)))
            .filter(|(x, _)| (3.0..=97.0).contains(x))
            .collect()
    }

    /// The time of the point after or before the selected one.
    pub fn moved(&self, points: &Points, selected: Option<i64>, key: &Key) -> Option<Option<i64>> {
        let (first, last) = (points.first()?.0, points.last()?.0);
        let to = match key {
            Key::ArrowLeft => match selected {
                Some(at) => points
                    .iter()
                    .rev()
                    .find(|p| p.0 < at)
                    .map_or(first, |p| p.0),
                None => last,
            },
            Key::ArrowRight => match selected {
                Some(at) => points.iter().find(|p| p.0 > at).map_or(last, |p| p.0),
                None => first,
            },
            Key::Home => first,
            Key::End => last,
            Key::Escape => return Some(None),
            _ => return None,
        };
        Some(Some(to))
    }
}

/// The points in runs without a gap, scaled to a square of 100.
pub fn runs(points: &Points, frame: &Frame, top: f64) -> Vec<Vec<(f64, f64)>> {
    let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut last = None::<i64>;
    for &(at, value) in points {
        if at < frame.start || at > frame.end {
            continue;
        }
        // A sample can be late.
        if last.is_none_or(|last| at - last > frame.step * 5 / 2) {
            runs.push(Vec::new());
        }
        last = Some(at);
        if let Some(run) = runs.last_mut() {
            run.push((frame.x(at), 100.0 - value / top * 100.0));
        }
    }
    runs.retain(|run| run.len() > 1);
    runs
}

// ------------------------------------------------- history of an object ---

/// Seconds between two points in the history of a node or pod.
const STEP_SECONDS: i64 = 60;
/// How long to wait before the history of a node or pod is read again.
pub const HISTORY_REFRESH: Duration = Duration::from_secs(60);
/// How long Prometheus may take for the history of a node or pod.
const HISTORY_TIMEOUT: Duration = Duration::from_secs(20);

/// The last hour of a node from Prometheus.
pub async fn fetch_node_history(
    client: &kube::Client,
    addresses: &[IpAddr],
) -> Result<node_history::History, String> {
    in_time(node_history::fetch_history(client, addresses)).await
}

/// The last hour of a pod from Prometheus.
pub async fn fetch_pod_history(
    client: &kube::Client,
    namespace: &str,
    name: &str,
) -> Result<pod_history::History, String> {
    in_time(pod_history::fetch_history(client, namespace, name)).await
}

async fn in_time<T>(
    fetch: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    match tokio::time::timeout(HISTORY_TIMEOUT, fetch).await {
        Ok(result) => result,
        Err(_) => Err("Prometheus request timed out.".to_string()),
    }
}

/// The points in runs, with gaps where scrapes are missing. Both coordinates go
/// from 0 to 1: `x` over the time range, `y` up to the highest value.
pub fn chart_segments(points: &[(f64, f64)], start: i64, end: i64) -> Vec<Vec<(f64, f64)>> {
    if end <= start {
        return Vec::new();
    }
    let max = points
        .iter()
        .map(|(_, v)| *v)
        .fold(0.0f64, f64::max)
        .max(1e-9);
    let mut segments: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut last = None::<f64>;
    for &(ts, value) in points {
        if !ts.is_finite()
            || !value.is_finite()
            || value < 0.0
            || ts < start as f64
            || ts > end as f64
        {
            continue;
        }
        if last.is_none_or(|previous| ts - previous > (STEP_SECONDS as f64 * 1.5) || ts <= previous)
        {
            segments.push(Vec::new());
        }
        let x = (ts - start as f64) / (end - start) as f64;
        let y = value / max;
        segments.last_mut().unwrap().push((x, y));
        last = Some(ts);
    }
    segments.retain(|segment| segment.len() > 1);
    segments
}

/// The last and the highest value of a history, as text.
pub fn last_and_peak(
    points: &[(f64, f64)],
    fmt: fn(f64) -> String,
) -> (Option<String>, Option<String>) {
    let last = points.last().map(|(_, value)| fmt(*value));
    let peak = points
        .iter()
        .map(|(_, value)| *value)
        .reduce(f64::max)
        .map(fmt);
    (last, peak)
}

/// CPU cores and bytes of memory that a node reports to have.
pub fn node_capacity(node: &Value) -> (Option<f64>, Option<f64>) {
    let text = |path| node.pointer(path).and_then(Value::as_str);
    (
        text("/status/capacity/cpu").and_then(metrics::parse_cpu),
        text("/status/capacity/memory").and_then(metrics::parse_bytes),
    )
}

/// Usage as a share of the capacity, if the capacity is known.
pub fn capacity_reference(
    usage: f64,
    capacity: Option<f64>,
    fmt: fn(f64) -> String,
) -> Option<String> {
    let capacity = capacity.filter(|value| *value > 0.0 && value.is_finite())?;
    Some(format!(
        "of {} capacity · {:.1}%",
        fmt(capacity),
        usage / capacity * 100.0
    ))
}

/// Says that the history of a node or pod could not be read, and whether an
/// older one is still shown.
pub fn history_error_text(error: &str, has_history: bool) -> String {
    let shown = if has_history {
        "Showing last successful history. "
    } else {
        ""
    };
    if is_absent(error) {
        return format!("{shown}No history: {error}");
    }
    format!("{shown}History refresh failed: {error}")
}

// ----------------------------------------------------- missing numbers ---

/// Says why numbers are missing.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub text: String,
    /// Whether something failed. A cluster that just has no such source is
    /// normal, so that is said quietly.
    pub is_error: bool,
}

impl Note {
    /// Says `text` because of `error`.
    pub fn new(error: &str, text: String) -> Self {
        Self {
            text,
            is_error: !is_absent(error),
        }
    }
}

// -------------------------------------------------------- current usage ---

/// Says that the current usage of a node could not be read, and whether an
/// older sample is still shown.
pub fn sample_error_text(error: &str, has_sample: bool) -> String {
    let shown = if has_sample {
        "Showing last successful sample. "
    } else {
        ""
    };
    format!("{shown}Current metrics unavailable: {error}")
}

/// Says that the usage of all objects of a `kind`, "node" or "pod", could not
/// be read, and whether an older sample is still shown.
pub fn table_error_text(kind: &str, error: &str, has_sample: bool) -> String {
    let shown = if has_sample {
        format!("Showing last successful {kind} sample. ")
    } else {
        String::new()
    };
    let name = if kind == "node" { "Node" } else { "Pod" };
    format!("{shown}{name} metrics: {error}")
}

/// Samples kept per object for the locally sampled sparklines.
pub const HISTORY_LEN: usize = 60;
/// How long to wait before the current usage is read again.
pub const POLL: Duration = Duration::from_secs(15);

/// CPU and memory samples by the key of their object, oldest first.
pub type Samples = HashMap<String, VecDeque<(f64, f64)>>;

/// One table row: object identity plus the latest usage sample.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageRow {
    pub key: String,
    /// Empty for a node.
    pub namespace: String,
    pub name: String,
    pub usage: Usage,
}

impl UsageRow {
    pub fn cpu(&self) -> String {
        metrics::fmt_cpu(self.usage.cpu_cores)
    }

    pub fn memory(&self) -> String {
        metrics::fmt_mem(self.usage.mem_bytes)
    }
}

/// What the keys of nodes start with.
pub const NODE_PREFIX: &str = "node/";
/// What the keys of pods start with.
pub const POD_PREFIX: &str = "pod/";

/// The rows of nodes.
pub fn node_rows(nodes: &[(String, Usage)]) -> Vec<UsageRow> {
    nodes
        .iter()
        .map(|(name, usage)| UsageRow {
            key: format!("{NODE_PREFIX}{name}"),
            namespace: String::new(),
            name: name.clone(),
            usage: *usage,
        })
        .collect()
}

/// The rows of pods.
pub fn pod_rows(pods: &[PodMetric]) -> Vec<UsageRow> {
    pods.iter()
        .map(|p| UsageRow {
            key: format!("{POD_PREFIX}{}/{}", p.namespace, p.name),
            namespace: p.namespace.clone(),
            name: p.name.clone(),
            usage: p.usage,
        })
        .collect()
}

/// The rows in the chosen namespaces, or all rows if none is chosen.
pub fn in_namespaces(rows: &[UsageRow], namespaces: &[String]) -> Vec<UsageRow> {
    rows.iter()
        .filter(|r| namespaces.is_empty() || namespaces.iter().any(|n| n == &r.namespace))
        .cloned()
        .collect()
}

/// Adds the latest samples of the objects whose keys start with `prefix`, and
/// forgets those of objects that are gone.
pub fn record_history(history: &mut Samples, prefix: &str, rows: &[UsageRow]) {
    let keys: std::collections::HashSet<&str> = rows.iter().map(|row| row.key.as_str()).collect();
    history.retain(|key, _| !key.starts_with(prefix) || keys.contains(key.as_str()));
    for row in rows {
        let values = history.entry(row.key.clone()).or_default();
        values.push_back((row.usage.cpu_cores, row.usage.mem_bytes));
        while values.len() > HISTORY_LEN {
            values.pop_front();
        }
    }
}

/// The CPU and the memory samples of an object.
pub fn usage_series(samples: &Samples, key: &str) -> (Vec<f64>, Vec<f64>) {
    samples.get(key).into_iter().flatten().copied().unzip()
}

/// What the dash means that is there instead of a line.
pub const WAITING: &str = "Waiting for another sample";

/// How high a line goes at each sample, from 0 to 1 for the highest one.
/// `None` until there are two samples to connect.
pub fn sparkline_heights(samples: &[f64]) -> Option<Vec<f64>> {
    if samples.len() < 2 {
        return None;
    }
    let max = samples.iter().fold(0.0f64, |a, &b| a.max(b)).max(1e-9);
    Some(samples.iter().map(|v| v / max).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Frame = Frame {
        start: 0,
        end: HOUR,
        step: 60,
        utc_offset: 0,
    };

    #[test]
    fn the_axis_uses_round_steps_and_covers_the_maximum() {
        assert_eq!(axis_ticks(7.0), [0.0, 2.0, 4.0, 6.0, 8.0]);
        assert_eq!(axis_ticks(4.0), [0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(axis_ticks(0.0), [0.0, 1.0]);
        for max in [0.00031, 0.3, 11.0, 99.9, 123456.0] {
            let ticks = axis_ticks(max);
            assert!(*ticks.last().unwrap() >= max, "{max}: {ticks:?}");
            assert!((3..=6).contains(&ticks.len()), "{max}: {ticks:?}");
        }
    }

    #[test]
    fn there_is_no_share_of_nothing() {
        assert_eq!(share(1.0, 4.0), Some(0.25));
        assert_eq!(share(0.0, 0.0), None);
    }

    #[test]
    fn lines_break_at_gaps() {
        let points = vec![
            (0, 1.0),
            (60, 2.0),
            (120, 2.0),
            (600, 4.0),
            (660, 4.0),
            (1200, 1.0),
        ];
        let runs = runs(&points, &FRAME, 4.0);
        assert_eq!(runs.iter().map(Vec::len).collect::<Vec<_>>(), [3, 2]);
        assert_eq!(runs[0][0], (0.0, 75.0));
        assert_eq!(runs[1][0].1, 0.0);
    }

    #[test]
    fn times_are_round_in_the_zone_of_the_user() {
        let ticks = FRAME.ticks();
        assert_eq!(ticks[0].1, "00:10");
        assert_eq!(ticks.len(), 5);
        let day = Frame {
            end: 24 * HOUR,
            step: 1440,
            utc_offset: 5 * HOUR + 1800,
            ..FRAME
        };
        let ticks: Vec<String> = day.ticks().into_iter().map(|t| t.1).collect();
        assert_eq!(
            ticks,
            ["08:00", "12:00", "16:00", "20:00", "00:00", "04:00"]
        );
    }

    #[test]
    fn keys_move_between_points() {
        let points = vec![(0, 1.0), (60, 1.0), (300, 1.0)];
        let moved = |selected, key| FRAME.moved(&points, selected, &key);
        assert_eq!(moved(None, Key::ArrowLeft), Some(Some(300)));
        assert_eq!(moved(Some(300), Key::ArrowLeft), Some(Some(60)));
        assert_eq!(moved(Some(0), Key::ArrowLeft), Some(Some(0)));
        assert_eq!(moved(Some(60), Key::ArrowRight), Some(Some(300)));
        assert_eq!(moved(Some(60), Key::Escape), Some(None));
        assert_eq!(moved(Some(60), Key::Enter), None);
        assert_eq!(FRAME.moved(&Vec::new(), None, &Key::Home), None);
    }

    #[test]
    fn updating_one_source_does_not_discard_the_other_sources_history() {
        let mut history = HashMap::new();
        let node = UsageRow {
            key: "node/a".into(),
            namespace: String::new(),
            name: "a".into(),
            usage: Usage {
                cpu_cores: 1.0,
                mem_bytes: 10.0,
            },
        };
        let pod = UsageRow {
            key: "pod/ns/p".into(),
            namespace: "ns".into(),
            name: "p".into(),
            usage: Usage {
                cpu_cores: 0.1,
                mem_bytes: 1.0,
            },
        };
        record_history(&mut history, "node/", std::slice::from_ref(&node));
        record_history(&mut history, "pod/", &[pod]);
        record_history(&mut history, "node/", &[node]);
        assert_eq!(history["node/a"].len(), 2);
        assert_eq!(history["pod/ns/p"].len(), 1);
        record_history(&mut history, "node/", &[]);
        assert!(!history.contains_key("node/a"));
        assert!(history.contains_key("pod/ns/p"));
    }

    #[test]
    fn capacity_percent_is_explicit_and_never_divides_by_zero() {
        assert_eq!(
            capacity_reference(2.0, Some(4.0), metrics::fmt_cpu).as_deref(),
            Some("of 4.00 capacity · 50.0%")
        );
        assert_eq!(capacity_reference(2.0, Some(0.0), metrics::fmt_cpu), None);
        assert_eq!(capacity_reference(2.0, None, metrics::fmt_cpu), None);
    }

    #[tokio::test]
    #[ignore = "requires PODSCOPE_LIVE_TEST_CONTEXT and a cluster with Prometheus/node-exporter"]
    async fn live_prometheus_history_matches_a_kubernetes_node() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let context =
            std::env::var("PODSCOPE_LIVE_TEST_CONTEXT").expect("set PODSCOPE_LIVE_TEST_CONTEXT");
        let contexts = crate::k8s::load_contexts().list;
        let context = contexts.iter().find(|c| c.name == context).unwrap();
        let conn = crate::k8s::connect(context).await.unwrap();
        let api: kube::Api<k8s_openapi::api::core::v1::Node> = kube::Api::all(conn.client.clone());
        let nodes = api.list(&Default::default()).await.unwrap();
        let mut matched = false;
        for node in nodes.items {
            let object = serde_json::to_value(node).unwrap();
            let addresses = node_history::node_addresses(&object);
            let history = tokio::time::timeout(
                Duration::from_secs(30),
                node_history::fetch_history(&conn.client, &addresses),
            )
            .await
            .unwrap()
            .unwrap();
            if history.cpu.len() >= 2 && history.memory.len() >= 2 {
                let name = object
                    .pointer("/metadata/name")
                    .and_then(Value::as_str)
                    .unwrap();
                assert!(metrics::fetch_node(&conn.client, name)
                    .await
                    .unwrap()
                    .is_some());
                matched = true;
                break;
            }
        }
        assert!(matched, "no node had both CPU and memory history");
    }

    #[test]
    fn charts_leave_gaps_and_do_not_invent_history() {
        let segments = chart_segments(
            &[(0.0, 1.0), (60.0, 2.0), (300.0, 3.0), (360.0, 4.0)],
            0,
            3600,
        );
        assert_eq!(segments.len(), 2);
        assert!(chart_segments(&[(0.0, 1.0)], 0, 3600).is_empty());
    }

    #[tokio::test]
    #[ignore = "requires PODSCOPE_LIVE_TEST_CONTEXT, PODSCOPE_LIVE_TEST_NAMESPACE and PODSCOPE_LIVE_TEST_POD"]
    async fn live_pod_history_uses_the_selected_resource() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let context = std::env::var("PODSCOPE_LIVE_TEST_CONTEXT").unwrap();
        let namespace = std::env::var("PODSCOPE_LIVE_TEST_NAMESPACE").unwrap();
        let pod = std::env::var("PODSCOPE_LIVE_TEST_POD").unwrap();
        let contexts = crate::k8s::load_contexts().list;
        let context = contexts.iter().find(|c| c.name == context).unwrap();
        let conn = crate::k8s::connect(context).await.unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            pod_history::fetch_history(&conn.client, &namespace, &pod),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            result.cpu.len() >= 2 && result.memory.len() >= 2,
            "pod history unavailable: {:?}",
            result.note
        );
        let absent = pod_history::fetch_history(
            &conn.client,
            &namespace,
            "podscope-definitely-not-a-real-pod",
        )
        .await
        .unwrap();
        assert!(absent.cpu.is_empty() && absent.memory.is_empty());
    }

    #[test]
    fn single_points_have_seconds_only_when_they_are_close() {
        assert_eq!(FRAME.moment(90), "Thu 00:01");
        assert_eq!(Frame { step: 30, ..FRAME }.moment(90), "Thu 00:01:30");
    }

    #[test]
    fn segments_are_scaled_to_the_range_and_the_highest_value() {
        assert_eq!(
            chart_segments(&[(0.0, 1.0), (60.0, 2.0)], 0, 120),
            [[(0.0, 0.5), (0.5, 1.0)]]
        );
        assert_eq!(
            last_and_peak(&[(0.0, 2.0), (60.0, 1.0)], metrics::fmt_cpu),
            (Some(metrics::fmt_cpu(1.0)), Some(metrics::fmt_cpu(2.0)))
        );
        assert_eq!(last_and_peak(&[], metrics::fmt_cpu), (None, None));
    }

    #[test]
    fn errors_say_when_older_values_are_shown() {
        assert_eq!(
            history_error_text("down", true),
            "Showing last successful history. History refresh failed: down"
        );
        assert_eq!(
            history_error_text("down", false),
            "History refresh failed: down"
        );
        let absent = podscope_observability::prometheus::NOT_FOUND;
        assert_eq!(
            history_error_text(absent, false),
            "No history: this cluster has no Prometheus"
        );
        assert_eq!(
            sample_error_text("down", true),
            "Showing last successful sample. Current metrics unavailable: down"
        );
        assert_eq!(
            sample_error_text("down", false),
            "Current metrics unavailable: down"
        );
        assert_eq!(
            table_error_text("node", "down", true),
            "Showing last successful node sample. Node metrics: down"
        );
        assert_eq!(table_error_text("pod", "down", false), "Pod metrics: down");
    }

    #[test]
    fn a_missing_source_is_no_error() {
        let is_error = |error| Note::new(error, String::new()).is_error;
        assert!(!is_error(metrics::NOT_INSTALLED));
        assert!(!is_error(metrics::NOT_ALLOWED));
        assert!(!is_error(podscope_observability::prometheus::NOT_FOUND));
        assert!(is_error("connection refused"));
    }

    #[test]
    fn capacity_of_a_node_can_be_unknown() {
        let node = serde_json::json!({"status": {"capacity": {"cpu": "4", "memory": "1Ki"}}});
        assert_eq!(node_capacity(&node), (Some(4.0), Some(1024.0)));
        assert_eq!(node_capacity(&Value::Null), (None, None));
    }

    #[test]
    fn rows_are_limited_to_the_chosen_namespaces() {
        let pod = |namespace: &str| PodMetric {
            namespace: namespace.into(),
            name: "p".into(),
            usage: Usage {
                cpu_cores: 1.0,
                mem_bytes: 2.0,
            },
        };
        let rows = pod_rows(&[pod("a"), pod("b")]);
        assert_eq!(rows[1].key, "pod/b/p");
        assert_eq!(in_namespaces(&rows, &[]).len(), 2);
        assert_eq!(in_namespaces(&rows, &["b".to_string()]), rows[1..]);
    }

    #[test]
    fn sparklines_need_two_samples() {
        let mut samples = Samples::new();
        let rows = node_rows(&[(
            "a".to_string(),
            Usage {
                cpu_cores: 1.0,
                mem_bytes: 2.0,
            },
        )]);
        record_history(&mut samples, NODE_PREFIX, &rows);
        assert_eq!(usage_series(&samples, "node/a"), (vec![1.0], vec![2.0]));
        assert_eq!(usage_series(&samples, "node/b"), (vec![], vec![]));
        assert_eq!(sparkline_heights(&[1.0]), None);
        assert_eq!(sparkline_heights(&[1.0, 4.0]), Some(vec![0.25, 1.0]));
        assert_eq!(sparkline_heights(&[0.0, 0.0]), Some(vec![0.0, 0.0]));
    }
}
