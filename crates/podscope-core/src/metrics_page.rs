//! The page with the CPU and memory that all nodes and pods use now.

use podscope_observability::is_absent;
use podscope_observability::metrics::{self, PodMetric, Usage};

use crate::charts::{
    in_namespaces, node_rows, pod_rows, record_history, table_error_text, usage_series, Note,
    Samples, UsageRow, NODE_PREFIX, POD_PREFIX, POLL,
};
use crate::model::{Context, Model};

/// What the page needs of the cluster and how often it asks.
pub const SOURCE_TEXT: &str = "metrics.k8s.io · 15s polling";
pub const HINT: &str = "Trends are sampled while this page is open; metrics-server may return the same sample on multiple polls. For historical node charts, open a node and select Metrics.";

/// The usage of all nodes or all pods.
#[derive(Default)]
struct Source {
    rows: Vec<UsageRow>,
    /// Whether it was read at least once.
    loaded: bool,
    error: Option<String>,
}

impl Source {
    fn failed(&mut self, error: &anyhow::Error) {
        self.error = Some(format!("{error:#}"));
    }

    /// Why there is nothing, if the cluster just does not have the numbers.
    fn absent(&self) -> Option<&str> {
        let error = self.error.as_deref()?;
        (!self.loaded && is_absent(error)).then_some(error)
    }
}

pub struct MetricsPage {
    client: kube::Client,
    /// The namespaces to show, or none for all.
    namespaces: Vec<String>,
    nodes: Source,
    pods: Source,
    /// The pods in the chosen namespaces.
    shown_pods: Vec<UsageRow>,
    samples: Samples,
}

pub enum MetricsMessage {
    Nodes(anyhow::Result<Vec<(String, Usage)>>),
    Pods(anyhow::Result<Vec<PodMetric>>),
    Namespaces(Vec<String>),
}

/// One of the two tables of the page.
pub struct UsageTable<'a> {
    pub title: &'static str,
    pub columns: &'static [&'static str],
    /// Why the numbers are missing or old.
    pub note: Option<Note>,
    pub loading: Option<&'static str>,
    pub empty: Option<&'static str>,
    pub rows: &'a [UsageRow],
}

impl MetricsPage {
    pub fn new(client: kube::Client, namespaces: Vec<String>) -> Self {
        Self {
            client,
            namespaces,
            nodes: Source::default(),
            pods: Source::default(),
            shown_pods: Vec::new(),
            samples: Samples::new(),
        }
    }

    /// What to say instead of the tables. Without the metrics API there is
    /// nothing to list, and nothing is broken.
    pub fn nothing_text(&self) -> Option<(String, &'static str)> {
        self.pods.absent()?;
        let reason = self.nodes.absent()?;
        Some((
            format!("Nothing to show: {reason}"),
            "This page shows the CPU and memory that nodes and pods use now. Everything else works without it.",
        ))
    }

    pub fn nodes(&self) -> UsageTable<'_> {
        let Source {
            rows,
            loaded,
            error,
        } = &self.nodes;
        UsageTable {
            title: "Nodes",
            columns: &["Node", "CPU", "Memory", "CPU trend", "Memory trend"],
            note: note("node", error.as_deref(), *loaded),
            loading: (!loaded && error.is_none()).then_some("Loading node metrics…"),
            empty: (*loaded && error.is_none() && rows.is_empty()).then_some("No node metrics"),
            rows,
        }
    }

    pub fn pods(&self) -> UsageTable<'_> {
        let Source { loaded, error, .. } = &self.pods;
        let rows = &self.shown_pods;
        UsageTable {
            title: "Pods",
            columns: &[
                "Namespace",
                "Name",
                "CPU",
                "Memory",
                "CPU trend",
                "Memory trend",
            ],
            note: note("pod", error.as_deref(), *loaded),
            loading: (!loaded && error.is_none()).then_some("Loading pod metrics…"),
            empty: (*loaded && error.is_none() && rows.is_empty()).then_some("No pod metrics"),
            rows,
        }
    }

    /// The CPU and the memory samples of a row, oldest first.
    pub fn trends(&self, row: &UsageRow) -> (Vec<f64>, Vec<f64>) {
        usage_series(&self.samples, &row.key)
    }
}

fn note(kind: &str, error: Option<&str>, loaded: bool) -> Option<Note> {
    let error = error?;
    Some(Note::new(error, table_error_text(kind, error, loaded)))
}

impl Model for MetricsPage {
    type Message = MetricsMessage;
    type Request = ();

    fn start(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.start("nodes", |out| async move {
            loop {
                out.send(MetricsMessage::Nodes(metrics::fetch_nodes(&client).await));
                tokio::time::sleep(POLL).await;
            }
        });
        let client = self.client.clone();
        cx.start("pods", |out| async move {
            loop {
                out.send(MetricsMessage::Pods(metrics::fetch_pods(&client).await));
                tokio::time::sleep(POLL).await;
            }
        });
    }

    fn update(&mut self, message: MetricsMessage, _cx: &mut Context<Self>) {
        let (source, prefix, rows) = match message {
            MetricsMessage::Nodes(Ok(nodes)) => (&mut self.nodes, NODE_PREFIX, node_rows(&nodes)),
            MetricsMessage::Pods(Ok(pods)) => (&mut self.pods, POD_PREFIX, pod_rows(&pods)),
            MetricsMessage::Nodes(Err(e)) => return self.nodes.failed(&e),
            MetricsMessage::Pods(Err(e)) => return self.pods.failed(&e),
            MetricsMessage::Namespaces(namespaces) => {
                self.namespaces = namespaces;
                return;
            }
        };
        record_history(&mut self.samples, prefix, &rows);
        *source = Source {
            rows,
            loaded: true,
            error: None,
        };
    }

    fn settle(&mut self) {
        self.shown_pods = in_namespaces(&self.pods.rows, &self.namespaces);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::conn;

    const USAGE: Usage = Usage {
        cpu_cores: 0.5,
        mem_bytes: 1024.0,
    };

    fn page() -> MetricsPage {
        let mut page = MetricsPage::new(conn().client, Vec::new());
        let mut cx = Context::default();
        page.start(&mut cx);
        assert_eq!(cx.started(), ["nodes", "pods"]);
        page
    }

    fn send(page: &mut MetricsPage, message: MetricsMessage) {
        page.update(message, &mut Context::default());
        page.settle();
    }

    fn error(text: &str) -> anyhow::Error {
        anyhow::anyhow!(text.to_string())
    }

    fn pods(namespaces: &[&str]) -> MetricsMessage {
        let pods = namespaces.iter().map(|namespace| PodMetric {
            namespace: namespace.to_string(),
            name: "web".into(),
            usage: USAGE,
        });
        MetricsMessage::Pods(Ok(pods.collect()))
    }

    #[test]
    fn a_cluster_without_metrics_is_said_once_and_quietly() {
        let mut page = page();
        assert!(page.nodes().loading.is_some());
        let absent = || error(metrics::NOT_INSTALLED);
        send(&mut page, MetricsMessage::Nodes(Err(absent())));
        assert_eq!(page.nothing_text(), None);
        assert!(!page.nodes().note.unwrap().is_error);
        send(&mut page, MetricsMessage::Pods(Err(absent())));
        let (text, _) = page.nothing_text().unwrap();
        assert_eq!(text, "Nothing to show: this cluster has no metrics-server");
        // The numbers can come later.
        send(&mut page, pods(&["shop"]));
        assert_eq!(page.nothing_text(), None);
        assert_eq!(page.pods().rows.len(), 1);
    }

    #[test]
    fn a_failure_keeps_the_last_numbers_and_says_so() {
        let mut page = page();
        let nodes = || MetricsMessage::Nodes(Ok(vec![("a".into(), USAGE)]));
        send(&mut page, nodes());
        send(&mut page, nodes());
        send(&mut page, MetricsMessage::Nodes(Err(error("down"))));
        send(&mut page, MetricsMessage::Pods(Err(error("down"))));
        assert_eq!(page.nothing_text(), None);
        let table = page.nodes();
        let note = table.note.unwrap();
        assert!(note.is_error);
        assert_eq!(
            note.text,
            "Showing last successful node sample. Node metrics: down"
        );
        assert_eq!(page.trends(&table.rows[0]).0, [0.5, 0.5]);
        send(&mut page, nodes());
        assert_eq!(page.nodes().note, None);
    }

    #[test]
    fn pods_are_limited_to_the_chosen_namespaces() {
        let mut page = page();
        send(&mut page, pods(&["shop", "infra"]));
        assert_eq!(page.pods().rows.len(), 2);
        let only = |name: &str| MetricsMessage::Namespaces(vec![name.into()]);
        send(&mut page, only("infra"));
        assert_eq!(page.pods().rows[0].namespace, "infra");
        assert_eq!(page.pods().empty, None);
        send(&mut page, only("other"));
        assert_eq!(page.pods().empty, Some("No pod metrics"));
    }
}
