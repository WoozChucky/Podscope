//! Metrics page: current CPU/memory usage per node and pod (metrics.k8s.io),
//! with sparkline history sampled client-side while the page is open.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use dioxus::prelude::*;

use crate::k8s::ClusterConn;
use crate::metrics::{self, Usage};
use crate::ui::loading::LoadingIndicator;

/// Samples kept per object for the locally sampled sparklines.
const HISTORY_LEN: usize = 60;
const POLL: Duration = Duration::from_secs(15);

/// One table row: object identity plus the latest usage sample.
#[derive(Clone)]
struct Row {
    key: String,
    namespace: String,
    name: String,
    usage: Usage,
}

#[component]
pub fn MetricsPage(conn: ClusterConn, ns_filter: Vec<String>) -> Element {
    let mut node_rows = use_signal(Vec::<Row>::new);
    let mut pod_rows = use_signal(Vec::<Row>::new);
    let mut nodes_loaded = use_signal(|| false);
    let mut pods_loaded = use_signal(|| false);
    let mut nodes_error = use_signal(|| None::<String>);
    let mut pods_error = use_signal(|| None::<String>);
    // Object key -> (cpu, mem) samples, oldest first.
    let mut history = use_signal(HashMap::<String, VecDeque<(f64, f64)>>::new);

    // Hold the client in a signal so the polling closure captures only a
    // Copy handle (use_future closures must be FnMut).
    let client = use_signal(|| conn.client.clone());

    use_future(move || async move {
        let client = client.read().clone();
        loop {
            match metrics::fetch_nodes(&client).await {
                Ok(ns) => {
                    let nr: Vec<Row> = ns
                        .iter()
                        .map(|(name, u)| Row {
                            key: format!("node/{name}"),
                            namespace: String::new(),
                            name: name.clone(),
                            usage: *u,
                        })
                        .collect();
                    record_history(&mut history.write(), "node/", &nr);
                    node_rows.set(nr);
                    nodes_loaded.set(true);
                    nodes_error.set(None);
                }
                Err(e) => nodes_error.set(Some(format!("{e:#}"))),
            }
            tokio::time::sleep(POLL).await;
        }
    });
    use_future(move || async move {
        let client = client.read().clone();
        loop {
            match metrics::fetch_pods(&client).await {
                Ok(ps) => {
                    let pr: Vec<Row> = ps
                        .iter()
                        .map(|p| Row {
                            key: format!("pod/{}/{}", p.namespace, p.name),
                            namespace: p.namespace.clone(),
                            name: p.name.clone(),
                            usage: p.usage,
                        })
                        .collect();
                    record_history(&mut history.write(), "pod/", &pr);
                    pod_rows.set(pr);
                    pods_loaded.set(true);
                    pods_error.set(None);
                }
                Err(e) => pods_error.set(Some(format!("{e:#}"))),
            }
            tokio::time::sleep(POLL).await;
        }
    });

    let node_error = nodes_error.read().clone();
    let pod_error = pods_error.read().clone();
    let hist = history.read().clone();
    let nodes = node_rows.read().clone();
    // Namespace scoping is client-side, like the resource lists (one fetch
    // covers all namespaces).
    let pods: Vec<Row> = pod_rows
        .read()
        .iter()
        .filter(|r| ns_filter.is_empty() || ns_filter.iter().any(|n| n == &r.namespace))
        .cloned()
        .collect();

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "Metrics" }
                div { class: "toolbar-spacer" }
                span { class: "toolbar-meta dim", "metrics.k8s.io · 15s polling" }
            }
            div { class: "page-body",
                div { class: "dim node-resource-hint", "Trends are sampled while this page is open; metrics-server may return the same sample on multiple polls. For historical node charts, open a node and select Metrics." }
                div { class: "ov-section-title", "Nodes" }
                if let Some(e) = &node_error {
                    div { class: "page-error", if nodes_loaded() { "Showing last successful node sample. " } "Node metrics: {e}" }
                } else if !nodes_loaded() {
                    LoadingIndicator { message: "Loading node metrics…".to_string() }
                }
                table { class: "res-table",
                    thead {
                        tr {
                            th { "Node" }
                            th { "CPU" }
                            th { "Memory" }
                            th { "CPU trend" }
                            th { "Memory trend" }
                        }
                    }
                    tbody {
                        {nodes.iter().map(|r| metric_row(r, &hist))}
                    }
                }
                if nodes.is_empty() && node_error.is_none() && nodes_loaded() {
                    div { class: "page-placeholder",
                        div { class: "placeholder-icon", "∿" }
                        div { "No node metrics" }
                    }
                }

                div { class: "ov-section-title", "Pods" }
                if let Some(e) = &pod_error {
                    div { class: "page-error", if pods_loaded() { "Showing last successful pod sample. " } "Pod metrics: {e}" }
                } else if !pods_loaded() {
                    LoadingIndicator { message: "Loading pod metrics…".to_string() }
                }
                table { class: "res-table",
                    thead {
                        tr {
                            th { "Namespace" }
                            th { "Name" }
                            th { "CPU" }
                            th { "Memory" }
                            th { "CPU trend" }
                            th { "Memory trend" }
                        }
                    }
                    tbody {
                        {pods.iter().map(|r| metric_row(r, &hist))}
                    }
                }
                if pods.is_empty() && pod_error.is_none() && pods_loaded() {
                    div { class: "page-placeholder",
                        div { class: "placeholder-icon", "∿" }
                        div { "No pod metrics" }
                    }
                }
            }
        }
    }
}

fn record_history(history: &mut HashMap<String, VecDeque<(f64, f64)>>, prefix: &str, rows: &[Row]) {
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

/// One node/pod row: identity, current usage and the two sparklines.
fn metric_row(r: &Row, hist: &HashMap<String, VecDeque<(f64, f64)>>) -> Element {
    let key = r.key.clone();
    let ns = r.namespace.clone();
    let name = r.name.clone();
    let cpu = metrics::fmt_cpu(r.usage.cpu_cores);
    let mem = metrics::fmt_mem(r.usage.mem_bytes);
    let samples = hist.get(&key).cloned().unwrap_or_default();
    let cpu_series: Vec<f64> = samples.iter().map(|s| s.0).collect();
    let mem_series: Vec<f64> = samples.iter().map(|s| s.1).collect();
    rsx! {
        tr {
            key: "{key}",
            if !ns.is_empty() {
                td { span { class: "dim", "{ns}" } }
            }
            td { "{name}" }
            td { "{cpu}" }
            td { "{mem}" }
            td { {sparkline(&cpu_series, "var(--accent)")} }
            td { {sparkline(&mem_series, "var(--ok)")} }
        }
    }
}

/// Tiny inline SVG line chart, normalized to its own series maximum.
pub(crate) fn sparkline(samples: &[f64], color: &str) -> Element {
    const W: f64 = 120.0;
    const H: f64 = 26.0;
    if samples.len() < 2 {
        return rsx! { span { class: "dim", title: "Waiting for another sample", "—" } };
    }
    let max = samples.iter().fold(0.0f64, |a, &b| a.max(b)).max(1e-9);
    let step = W / (samples.len() as f64 - 1.0);
    let points = samples
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let y = H - 1.0 - (v / max) * (H - 2.0);
            format!("{:.1},{:.1}", i as f64 * step, y)
        })
        .collect::<Vec<_>>()
        .join(" ");
    rsx! {
        svg { class: "spark", view_box: "0 0 120 26",
            // Stretched charts (drawer Metrics tab) need non-uniform scaling.
            preserve_aspect_ratio: "none",
            polyline {
                points: "{points}",
                stroke: "{color}",
                fill: "none",
                stroke_width: 1.5
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updating_one_source_does_not_discard_the_other_sources_history() {
        let mut history = HashMap::new();
        let node = Row {
            key: "node/a".into(),
            namespace: String::new(),
            name: "a".into(),
            usage: Usage {
                cpu_cores: 1.0,
                mem_bytes: 10.0,
            },
        };
        let pod = Row {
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
}
