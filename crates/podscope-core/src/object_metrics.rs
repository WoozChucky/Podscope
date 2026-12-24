//! What the details of a pod or node show about its CPU and memory: the current
//! usage from the metrics API, and the last hour from Prometheus.

use std::collections::VecDeque;
use std::net::IpAddr;

use podscope_observability::metrics::{
    self, fmt_cpu, fmt_mem, parse_bytes, parse_cpu, NodeSample, Usage,
};
use podscope_observability::node_history::{self, node_addresses};
use podscope_observability::pod_history;
use serde_json::Value;

use crate::charts::{
    capacity_reference, chart_segments, fetch_node_history, fetch_pod_history, history_error_text,
    last_and_peak, node_capacity, sample_error_text, Note, HISTORY_LEN, HISTORY_REFRESH, POLL,
};
use crate::model::{Context, Model};
use crate::object_details::sum_container_quantity;
use crate::rows::RowView;

// ---------------------------------------------------------------- pod ---

/// What a pod uses now, sampled while it is shown.
pub struct PodUsage {
    client: kube::Client,
    namespace: String,
    name: String,
    usage: Option<Usage>,
    /// Whether it was read at least once.
    loaded: bool,
    error: Option<String>,
    /// CPU and memory, oldest first.
    samples: VecDeque<(f64, f64)>,
}

/// What to show about the usage of a pod.
#[derive(Debug, PartialEq)]
pub enum PodUsageView {
    Missing(Note),
    Loading(&'static str),
    Empty(&'static str),
    Known([UsageTrend; 2]),
}

/// The use of one resource with its samples.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageTrend {
    pub label: &'static str,
    pub value: String,
    /// What the containers request and may use at most.
    pub reference: String,
    pub samples: Vec<f64>,
}

impl PodUsage {
    pub const HINT: &'static str =
        "metrics.k8s.io · sampled every 15 seconds while this tab is open; samples can repeat.";

    pub fn new(client: kube::Client, pod: &RowView) -> Self {
        Self {
            client,
            namespace: pod.namespace.clone(),
            name: pod.name.clone(),
            usage: None,
            loaded: false,
            error: None,
            samples: VecDeque::new(),
        }
    }

    /// `pod` is the pod as it is now, for its requests and limits.
    pub fn view(&self, pod: &RowView) -> PodUsageView {
        if let Some(error) = &self.error {
            let text = sample_error_text(error, false);
            return PodUsageView::Missing(Note::new(error, text));
        }
        if !self.loaded {
            return PodUsageView::Loading("Loading metrics…");
        }
        let Some(usage) = self.usage else {
            return PodUsageView::Empty("No metrics reported for this pod yet");
        };
        PodUsageView::Known([
            UsageTrend {
                label: "CPU",
                value: fmt_cpu(usage.cpu_cores),
                reference: requests_and_limits(pod, "cpu", parse_cpu, fmt_cpu),
                samples: self.samples.iter().map(|sample| sample.0).collect(),
            },
            UsageTrend {
                label: "Memory",
                value: fmt_mem(usage.mem_bytes),
                reference: requests_and_limits(pod, "memory", parse_bytes, fmt_mem),
                samples: self.samples.iter().map(|sample| sample.1).collect(),
            },
        ])
    }
}

/// Like "req 100m · lim 500m", with "-" for what is not set.
fn requests_and_limits(
    pod: &RowView,
    resource: &str,
    parse: fn(&str) -> Option<f64>,
    fmt: fn(f64) -> String,
) -> String {
    let sum = |field| {
        let sum = sum_container_quantity(pod, field, resource, parse);
        sum.map_or_else(|| "-".to_string(), fmt)
    };
    format!("req {} · lim {}", sum("requests"), sum("limits"))
}

impl Model for PodUsage {
    type Message = anyhow::Result<Option<Usage>>;
    type Request = ();

    fn start(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let (namespace, name) = (self.namespace.clone(), self.name.clone());
        cx.start("usage", |out| async move {
            loop {
                out.send(metrics::fetch_pod(&client, &namespace, &name).await);
                tokio::time::sleep(POLL).await;
            }
        });
    }

    fn update(&mut self, message: Self::Message, _cx: &mut Context<Self>) {
        match message {
            Ok(usage) => {
                self.loaded = true;
                self.error = None;
                self.usage = usage;
                if let Some(usage) = usage {
                    self.samples.push_back((usage.cpu_cores, usage.mem_bytes));
                    while self.samples.len() > HISTORY_LEN {
                        self.samples.pop_front();
                    }
                }
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

// --------------------------------------------------------------- node ---

/// What a node uses now.
pub struct NodeUsage {
    client: kube::Client,
    name: String,
    sample: Option<NodeSample>,
    loaded: bool,
    error: Option<String>,
}

/// What to show about the usage of a node.
#[derive(Debug, PartialEq)]
pub struct NodeUsageView {
    /// Why the numbers are missing or old.
    pub note: Option<Note>,
    pub usage: NodeUsageNow,
}

#[derive(Debug, PartialEq)]
pub enum NodeUsageNow {
    Loading(&'static str),
    Empty(&'static str),
    /// Only the note is there.
    Nothing,
    Known {
        amounts: [NodeAmount; 2],
        /// When and how it was measured.
        details: Vec<String>,
    },
}

/// The use of one resource, and how much of the capacity that is.
#[derive(Debug, PartialEq)]
pub struct NodeAmount {
    pub label: &'static str,
    pub value: String,
    pub reference: Option<String>,
}

impl NodeUsage {
    pub const TITLE: &'static str = "Current usage";
    pub const HINT: &'static str = "metrics.k8s.io · refreshed every 15 seconds";

    pub fn new(client: kube::Client, node: &Value) -> Self {
        let name = node.pointer("/metadata/name").and_then(Value::as_str);
        Self {
            client,
            name: name.unwrap_or_default().to_string(),
            sample: None,
            loaded: false,
            error: None,
        }
    }

    /// `node` is the node as it is now, for its capacity.
    pub fn view(&self, node: &Value) -> NodeUsageView {
        let (cpu, memory) = node_capacity(node);
        let error = self.error.as_deref();
        let note = error.map(|error| {
            let text = sample_error_text(error, self.sample.is_some());
            Note::new(error, text)
        });
        let usage = match &self.sample {
            _ if !self.loaded => NodeUsageNow::Loading("Loading current metrics…"),
            Some(sample) => {
                let Usage {
                    cpu_cores,
                    mem_bytes,
                } = sample.usage;
                let taken = sample.timestamp.iter().map(|at| format!("Sample: {at}"));
                let window = sample.window.iter();
                let window = window.map(|window| format!("Measurement window: {window}"));
                NodeUsageNow::Known {
                    amounts: [
                        NodeAmount {
                            label: "CPU",
                            value: fmt_cpu(cpu_cores),
                            reference: capacity_reference(cpu_cores, cpu, fmt_cpu),
                        },
                        NodeAmount {
                            label: "Memory",
                            value: fmt_mem(mem_bytes),
                            reference: capacity_reference(mem_bytes, memory, fmt_mem),
                        },
                    ],
                    details: taken.chain(window).collect(),
                }
            }
            None if error.is_none() => NodeUsageNow::Empty(
                "No current node metrics reported; the metrics API or this sample may be unavailable.",
            ),
            None => NodeUsageNow::Nothing,
        };
        NodeUsageView { note, usage }
    }
}

impl Model for NodeUsage {
    type Message = anyhow::Result<Option<NodeSample>>;
    type Request = ();

    fn start(&mut self, cx: &mut Context<Self>) {
        let (client, name) = (self.client.clone(), self.name.clone());
        cx.start("usage", |out| async move {
            loop {
                out.send(metrics::fetch_node(&client, &name).await);
                tokio::time::sleep(POLL).await;
            }
        });
    }

    fn update(&mut self, message: Self::Message, _cx: &mut Context<Self>) {
        self.loaded = true;
        match message {
            Ok(sample) => {
                self.sample = sample;
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

// ------------------------------------------------------------ history ---

/// Whose history it is.
#[derive(Clone)]
enum Subject {
    Pod { namespace: String, name: String },
    Node(Vec<IpAddr>),
}

/// The last hour of a pod or node.
#[derive(Debug, Default)]
pub struct Hour {
    start: i64,
    end: i64,
    cpu: Vec<(f64, f64)>,
    memory: Vec<(f64, f64)>,
    /// Where it comes from, if that differs.
    source: Option<String>,
    note: Option<String>,
}

impl From<node_history::History> for Hour {
    fn from(history: node_history::History) -> Self {
        Self {
            start: history.start,
            end: history.end,
            cpu: history.cpu,
            memory: history.memory,
            source: None,
            note: history.note,
        }
    }
}

impl From<pod_history::History> for Hour {
    fn from(history: pod_history::History) -> Self {
        Self {
            start: history.start,
            end: history.end,
            cpu: history.cpu,
            memory: history.memory,
            source: Some(history.source),
            note: history.note,
        }
    }
}

/// The history of a pod or node, read again and again while it is shown.
pub struct ObjectHistory {
    client: kube::Client,
    subject: Subject,
    found: Option<Hour>,
    error: Option<String>,
}

/// The colour of a line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineColor {
    Accent,
    Green,
    Purple,
}

/// The line of one resource over the last hour.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryChart {
    pub label: &'static str,
    pub color: LineColor,
    /// The points in runs without a gap, from 0 to 1. `y` goes up.
    pub segments: Vec<Vec<(f64, f64)>>,
    pub last: Option<String>,
    pub peak: Option<String>,
}

impl HistoryChart {
    /// Said instead of a line.
    pub const EMPTY: &'static str = "Not enough historical samples";
}

/// What was found about the last hour.
#[derive(Debug, PartialEq)]
pub struct HourView {
    /// Where it comes from and what is special about it.
    pub notes: Vec<String>,
    pub charts: [HistoryChart; 2],
    /// How the numbers were made.
    pub explanation: &'static str,
}

impl ObjectHistory {
    pub fn of_pod(client: kube::Client, pod: &RowView) -> Self {
        let subject = Subject::Pod {
            namespace: pod.namespace.clone(),
            name: pod.name.clone(),
        };
        Self::new(client, subject)
    }

    pub fn of_node(client: kube::Client, node: &Value) -> Self {
        Self::new(client, Subject::Node(node_addresses(node)))
    }

    fn new(client: kube::Client, subject: Subject) -> Self {
        Self {
            client,
            subject,
            found: None,
            error: None,
        }
    }

    pub fn title(&self) -> &'static str {
        match self.subject {
            Subject::Pod { .. } => "Pod history",
            Subject::Node(_) => "History",
        }
    }

    pub fn hint(&self) -> &'static str {
        match self.subject {
            Subject::Pod { .. } => {
                "Prometheus · hour ending at last successful fetch · 1 minute intervals"
            }
            Subject::Node(_) => {
                "Prometheus node-exporter · hour ending at last successful fetch · 1 minute intervals"
            }
        }
    }

    pub fn loading_text(&self) -> Option<&'static str> {
        let is_loading = self.found.is_none() && self.error.is_none();
        is_loading.then_some(match self.subject {
            Subject::Pod { .. } => "Loading historical pod metrics…",
            Subject::Node(_) => "Loading historical metrics…",
        })
    }

    /// Why the history is missing or old.
    pub fn note(&self) -> Option<Note> {
        let error = self.error.as_deref()?;
        let text = history_error_text(error, self.found.is_some());
        Some(Note::new(error, text))
    }

    pub fn hour(&self) -> Option<HourView> {
        let hour = self.found.as_ref()?;
        let (memory_color, explanation) = match self.subject {
            Subject::Pod { .. } => (LineColor::Purple, "Pod total: container CPU 5-minute rate and memory working set. Matched by namespace and pod name, so earlier pod instances with the same name may appear. Values may differ from metrics-server."),
            Subject::Node(_) => (LineColor::Green, "CPU: non-idle cores (5-minute rate). Memory: total minus available. Historical values may differ from metrics-server."),
        };
        let chart = |label, color, points: &[(f64, f64)], fmt| {
            let (last, peak) = last_and_peak(points, fmt);
            HistoryChart {
                label,
                color,
                segments: chart_segments(points, hour.start, hour.end),
                last,
                peak,
            }
        };
        let source = hour.source.iter().map(|source| format!("Source: {source}"));
        Some(HourView {
            notes: source.chain(hour.note.clone()).collect(),
            charts: [
                chart("CPU", LineColor::Accent, &hour.cpu, fmt_cpu),
                chart("Memory", memory_color, &hour.memory, fmt_mem),
            ],
            explanation,
        })
    }
}

async fn fetch_hour(client: &kube::Client, subject: &Subject) -> Result<Hour, String> {
    match subject {
        Subject::Pod { namespace, name } => {
            let history = fetch_pod_history(client, namespace, name).await?;
            Ok(history.into())
        }
        Subject::Node(addresses) => Ok(fetch_node_history(client, addresses).await?.into()),
    }
}

impl Model for ObjectHistory {
    type Message = Result<Hour, String>;
    type Request = ();

    fn start(&mut self, cx: &mut Context<Self>) {
        let (client, subject) = (self.client.clone(), self.subject.clone());
        cx.start("history", |out| async move {
            loop {
                out.send(fetch_hour(&client, &subject).await);
                tokio::time::sleep(HISTORY_REFRESH).await;
            }
        });
    }

    fn update(&mut self, message: Self::Message, _cx: &mut Context<Self>) {
        match message {
            Ok(hour) => {
                self.found = Some(hour);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use podscope_observability::prometheus;
    use serde_json::json;

    use super::*;
    use crate::test_support::{conn, row};

    const USAGE: Usage = Usage {
        cpu_cores: 0.5,
        mem_bytes: 1024.0 * 1024.0,
    };

    fn send<T: Model>(model: &mut T, message: T::Message) {
        model.update(message, &mut Context::default());
    }

    fn started<T: Model>(model: &mut T) -> Vec<&'static str> {
        let mut cx = Context::default();
        model.start(&mut cx);
        cx.started()
    }

    #[test]
    fn the_usage_of_a_pod_comes_with_its_requests_and_limits() {
        let mut pod = row("shop", "web");
        pod.object["spec"] = json!({"containers": [
            {"resources": {"requests": {"cpu": "100m"}, "limits": {"memory": "1Mi"}}},
            {"resources": {"requests": {"cpu": "200m"}}},
        ]});
        let mut usage = PodUsage::new(conn().client, &pod);
        assert_eq!(started(&mut usage), ["usage"]);
        assert_eq!(usage.view(&pod), PodUsageView::Loading("Loading metrics…"));
        send(&mut usage, Ok(None));
        assert!(matches!(usage.view(&pod), PodUsageView::Empty(_)));
        for _ in 0..HISTORY_LEN + 5 {
            send(&mut usage, Ok(Some(USAGE)));
        }
        let PodUsageView::Known([cpu, memory]) = usage.view(&pod) else {
            panic!("the usage is known");
        };
        assert_eq!(cpu.value, fmt_cpu(0.5));
        assert_eq!(cpu.reference, format!("req {} · lim -", fmt_cpu(0.1 + 0.2)));
        assert_eq!(
            memory.reference,
            format!("req - · lim {}", fmt_mem(1024.0 * 1024.0))
        );
        assert_eq!(cpu.samples.len(), HISTORY_LEN);
    }

    #[test]
    fn a_missing_source_is_said_quietly_and_a_failure_is_not() {
        let pod = row("shop", "web");
        let mut usage = PodUsage::new(conn().client, &pod);
        let mut is_error = |error: &str| {
            send(&mut usage, Err(anyhow::anyhow!(error.to_string())));
            match usage.view(&pod) {
                PodUsageView::Missing(note) => note.is_error,
                other => panic!("{other:?}"),
            }
        };
        assert!(!is_error(metrics::NOT_INSTALLED));
        assert!(is_error("connection refused"));

        let mut history = ObjectHistory::of_pod(conn().client, &pod);
        send(&mut history, Err(prometheus::NOT_FOUND.into()));
        let note = history.note().unwrap();
        assert_eq!(note.text, "No history: this cluster has no Prometheus");
        assert!(!note.is_error && history.loading_text().is_none());
    }

    #[test]
    fn a_node_keeps_its_last_sample_when_a_read_fails() {
        let node = json!({
            "metadata": {"name": "n1"},
            "status": {"capacity": {"cpu": "2", "memory": "4Mi"}},
        });
        let mut usage = NodeUsage::new(conn().client, &node);
        assert_eq!(started(&mut usage), ["usage"]);
        assert!(matches!(usage.view(&node).usage, NodeUsageNow::Loading(_)));
        send(&mut usage, Err(anyhow::anyhow!("down")));
        assert_eq!(usage.view(&node).usage, NodeUsageNow::Nothing);
        send(&mut usage, Ok(None));
        assert!(matches!(usage.view(&node).usage, NodeUsageNow::Empty(_)));
        let sample = NodeSample {
            usage: USAGE,
            timestamp: Some("now".into()),
            window: None,
        };
        send(&mut usage, Ok(Some(sample)));
        send(&mut usage, Err(anyhow::anyhow!("down")));
        let NodeUsageView { note, usage } = usage.view(&node);
        assert_eq!(
            note.unwrap().text,
            "Showing last successful sample. Current metrics unavailable: down"
        );
        let NodeUsageNow::Known { amounts, details } = usage else {
            panic!("the last sample is shown");
        };
        assert_eq!(
            amounts[0].reference.as_deref(),
            Some("of 2.00 capacity · 25.0%")
        );
        assert_eq!(details, ["Sample: now"]);
    }

    #[test]
    fn a_history_survives_a_failed_read() {
        let pod = row("shop", "web");
        let mut history = ObjectHistory::of_pod(conn().client, &pod);
        assert_eq!(started(&mut history), ["history"]);
        assert!(history.loading_text().is_some() && history.hour().is_none());
        let hour = Hour {
            start: 0,
            end: 120,
            cpu: vec![(0.0, 1.0), (60.0, 2.0)],
            source: Some("monitoring/prometheus".into()),
            ..Hour::default()
        };
        send(&mut history, Ok(hour));
        send(&mut history, Err("down".into()));
        assert!(history.note().unwrap().is_error);
        let hour = history.hour().unwrap();
        assert_eq!(hour.notes, ["Source: monitoring/prometheus"]);
        let [cpu, memory] = hour.charts;
        assert_eq!(cpu.segments, [[(0.0, 0.5), (0.5, 1.0)]]);
        assert_eq!(cpu.last, Some(fmt_cpu(2.0)));
        assert!(memory.segments.is_empty() && memory.last.is_none());
        assert_eq!(memory.color, LineColor::Purple);
    }
}
