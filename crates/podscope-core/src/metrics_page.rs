//! The page with the CPU and memory that all nodes and pods use now.

use podscope_observability::is_absent;
use podscope_observability::metrics::{self, PodMetric, Usage};

use crate::charts::{
    in_namespaces, node_rows, pod_rows, record_history, table_error_text, usage_series, Note,
    Samples, UsageRow, NODE_PREFIX, POD_PREFIX, POLL,
};
use crate::grid::{Cell, Column, Grid, GridMessage, Sheet};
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
    /// What the tables show: all nodes, and the pods in the chosen namespaces.
    node_sheet: Sheet<UsageRow>,
    pod_sheet: Sheet<UsageRow>,
    samples: Samples,
}

pub enum MetricsMessage {
    Nodes(anyhow::Result<Vec<(String, Usage)>>),
    Pods(anyhow::Result<Vec<PodMetric>>),
    Namespaces(Vec<String>),
    /// Something about the columns of a table.
    Grid(UsageOf, GridMessage),
}

/// Whose usage a table is about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UsageOf {
    Nodes,
    Pods,
}

impl UsageOf {
    const COLUMNS: [&'static str; 6] = [
        "Namespace",
        "Name",
        "CPU",
        "Memory",
        CPU_TREND,
        MEMORY_TREND,
    ];

    fn sheet(self) -> Sheet<UsageRow> {
        let (key, first) = match self {
            Self::Nodes => ("metrics:nodes", 1),
            Self::Pods => ("metrics:pods", 0),
        };
        let columns = Self::COLUMNS[first..].iter().map(|name| match *name {
            "CPU" | "Memory" => Column::number(*name).at_least(100.0),
            CPU_TREND | MEMORY_TREND => Column::new(*name).at_least(150.0),
            _ => Column::new(*name),
        });
        Sheet::new(Grid::load(key, columns.collect()))
    }

    fn cells(self, row: &UsageRow) -> Vec<Cell> {
        let namespace = (self == Self::Pods).then(|| Cell::dim(&row.namespace));
        let usage = [
            Cell::text(&row.name),
            Cell::text(row.cpu()).sorted_by(row.usage.cpu_cores),
            Cell::text(row.memory()).sorted_by(row.usage.mem_bytes),
            // The trends are drawn, and sorted by what is used now.
            Cell::text("").sorted_by(row.usage.cpu_cores),
            Cell::text("").sorted_by(row.usage.mem_bytes),
        ];
        namespace.into_iter().chain(usage).collect()
    }
}

/// The columns with a line of the last samples.
pub const CPU_TREND: &str = "CPU trend";
pub const MEMORY_TREND: &str = "Memory trend";

/// One of the two tables of the page.
pub struct UsageTable<'a> {
    pub title: &'static str,
    /// Why the numbers are missing or old.
    pub note: Option<Note>,
    pub loading: Option<&'static str>,
    pub empty: Option<&'static str>,
    pub sheet: &'a Sheet<UsageRow>,
}

impl MetricsPage {
    pub fn new(client: kube::Client, namespaces: Vec<String>) -> Self {
        Self {
            client,
            namespaces,
            nodes: Source::default(),
            pods: Source::default(),
            node_sheet: UsageOf::Nodes.sheet(),
            pod_sheet: UsageOf::Pods.sheet(),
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

    pub fn table(&self, of: UsageOf) -> UsageTable<'_> {
        let (Source { loaded, error, .. }, sheet) = match of {
            UsageOf::Nodes => (&self.nodes, &self.node_sheet),
            UsageOf::Pods => (&self.pods, &self.pod_sheet),
        };
        let (title, kind, loading, empty) = match of {
            UsageOf::Nodes => ("Nodes", "node", "Loading node metrics…", "No node metrics"),
            UsageOf::Pods => ("Pods", "pod", "Loading pod metrics…", "No pod metrics"),
        };
        UsageTable {
            title,
            note: note(kind, error.as_deref(), *loaded),
            loading: (!loaded && error.is_none()).then_some(loading),
            empty: (*loaded && error.is_none() && sheet.is_empty()).then_some(empty),
            sheet,
        }
    }

    fn fill_pods(&mut self) {
        let rows = in_namespaces(&self.pods.rows, &self.namespaces);
        fill(&mut self.pod_sheet, UsageOf::Pods, rows);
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

    fn update(&mut self, message: MetricsMessage, cx: &mut Context<Self>) {
        let (source, prefix, rows) = match message {
            MetricsMessage::Nodes(Ok(nodes)) => (&mut self.nodes, NODE_PREFIX, node_rows(&nodes)),
            MetricsMessage::Pods(Ok(pods)) => (&mut self.pods, POD_PREFIX, pod_rows(&pods)),
            MetricsMessage::Nodes(Err(e)) => return self.nodes.failed(&e),
            MetricsMessage::Pods(Err(e)) => return self.pods.failed(&e),
            MetricsMessage::Namespaces(namespaces) => {
                self.namespaces = namespaces;
                return self.fill_pods();
            }
            MetricsMessage::Grid(of, message) => {
                return match of {
                    UsageOf::Nodes => self.node_sheet.update(message, cx),
                    UsageOf::Pods => self.pod_sheet.update(message, cx),
                }
            }
        };
        record_history(&mut self.samples, prefix, &rows);
        *source = Source {
            rows,
            loaded: true,
            error: None,
        };
        if prefix == NODE_PREFIX {
            fill(
                &mut self.node_sheet,
                UsageOf::Nodes,
                self.nodes.rows.clone(),
            );
        } else {
            self.fill_pods();
        }
    }
}

fn fill(sheet: &mut Sheet<UsageRow>, of: UsageOf, rows: Vec<UsageRow>) {
    let rows = rows.into_iter().map(|row| {
        let cells = of.cells(&row);
        (row, cells)
    });
    sheet.set_rows(rows.collect());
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
        assert!(page.table(UsageOf::Nodes).loading.is_some());
        let absent = || error(metrics::NOT_INSTALLED);
        send(&mut page, MetricsMessage::Nodes(Err(absent())));
        assert_eq!(page.nothing_text(), None);
        assert!(!page.table(UsageOf::Nodes).note.unwrap().is_error);
        send(&mut page, MetricsMessage::Pods(Err(absent())));
        let (text, _) = page.nothing_text().unwrap();
        assert_eq!(text, "Nothing to show: this cluster has no metrics-server");
        // The numbers can come later.
        send(&mut page, pods(&["shop"]));
        assert_eq!(page.nothing_text(), None);
        assert_eq!(page.table(UsageOf::Pods).sheet.len(), 1);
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
        let table = page.table(UsageOf::Nodes);
        let note = table.note.unwrap();
        assert!(note.is_error);
        assert_eq!(
            note.text,
            "Showing last successful node sample. Node metrics: down"
        );
        assert_eq!(page.trends(table.sheet.row(0).unwrap().0).0, [0.5, 0.5]);
        send(&mut page, nodes());
        assert_eq!(page.table(UsageOf::Nodes).note, None);
    }

    #[test]
    fn pods_are_limited_to_the_chosen_namespaces() {
        let mut page = page();
        send(&mut page, pods(&["shop", "infra"]));
        assert_eq!(page.table(UsageOf::Pods).sheet.len(), 2);
        let only = |name: &str| MetricsMessage::Namespaces(vec![name.into()]);
        send(&mut page, only("infra"));
        assert_eq!(
            page.table(UsageOf::Pods).sheet.row(0).unwrap().0.namespace,
            "infra"
        );
        assert_eq!(page.table(UsageOf::Pods).empty, None);
        send(&mut page, only("other"));
        assert_eq!(page.table(UsageOf::Pods).empty, Some("No pod metrics"));
    }
}
