//! Metrics page: current CPU/memory usage per node and pod (metrics.k8s.io),
//! with sparkline history sampled client-side while the page is open.

use dioxus::prelude::*;
use podscope_core::charts::{
    in_namespaces, node_rows as rows_of_nodes, pod_rows as rows_of_pods, record_history,
    sparkline_heights, table_error_text, usage_series, Samples, UsageRow, NODE_PREFIX, POD_PREFIX,
    POLL,
};

use podscope_observability::is_absent;

use crate::k8s::ClusterConn;
use crate::metrics;
use crate::ui::loading::LoadingIndicator;

#[component]
pub fn MetricsPage(conn: ClusterConn, ns_filter: Vec<String>) -> Element {
    let mut node_rows = use_signal(Vec::<UsageRow>::new);
    let mut pod_rows = use_signal(Vec::<UsageRow>::new);
    let mut nodes_loaded = use_signal(|| false);
    let mut pods_loaded = use_signal(|| false);
    let mut nodes_error = use_signal(|| None::<String>);
    let mut pods_error = use_signal(|| None::<String>);
    // Object key -> (cpu, mem) samples, oldest first.
    let mut history = use_signal(Samples::new);

    // Hold the client in a signal so the polling closure captures only a
    // Copy handle (use_future closures must be FnMut).
    let client = use_signal(|| conn.client.clone());

    use_future(move || async move {
        let client = client.read().clone();
        loop {
            match metrics::fetch_nodes(&client).await {
                Ok(ns) => {
                    let nr = rows_of_nodes(&ns);
                    record_history(&mut history.write(), NODE_PREFIX, &nr);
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
                    let pr = rows_of_pods(&ps);
                    record_history(&mut history.write(), POD_PREFIX, &pr);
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
    // Without the metrics API there is nothing to list, and nothing is broken.
    let absent = |error: &Option<String>| error.clone().filter(|error| is_absent(error));
    let nothing_yet = !nodes_loaded() && !pods_loaded();
    if let (Some(reason), Some(_), true) = (absent(&node_error), absent(&pod_error), nothing_yet) {
        return rsx! {
            div { class: "page",
                div { class: "page-toolbar", h2 { "Metrics" } }
                div { class: "page-placeholder",
                    div { class: "placeholder-icon", "∿" }
                    div { "Nothing to show: {reason}" }
                    div { class: "dim", "This page shows the CPU and memory that nodes and pods use now. Everything else works without it." }
                }
            }
        };
    }
    let hist = history.read().clone();
    let nodes = node_rows.read().clone();
    // Namespace scoping is client-side, like the resource lists (one fetch
    // covers all namespaces).
    let pods = in_namespaces(&pod_rows.read(), &ns_filter);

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
                    div { class: error_class(e), {table_error_text("node", e, nodes_loaded())} }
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
                    div { class: error_class(e), {table_error_text("pod", e, pods_loaded())} }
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

/// Red is for errors only.
fn error_class(error: &str) -> &'static str {
    if is_absent(error) {
        "dim node-resource-hint"
    } else {
        "page-error"
    }
}

/// One node/pod row: identity, current usage and the two sparklines.
fn metric_row(r: &UsageRow, hist: &Samples) -> Element {
    let key = r.key.clone();
    let ns = r.namespace.clone();
    let name = r.name.clone();
    let cpu = metrics::fmt_cpu(r.usage.cpu_cores);
    let mem = metrics::fmt_mem(r.usage.mem_bytes);
    let (cpu_series, mem_series) = usage_series(hist, &key);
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
    let Some(heights) = sparkline_heights(samples) else {
        return rsx! { span { class: "dim", title: "Waiting for another sample", "—" } };
    };
    let step = W / (heights.len() as f64 - 1.0);
    let points = heights
        .iter()
        .enumerate()
        .map(|(i, height)| {
            let y = H - 1.0 - height * (H - 2.0);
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
