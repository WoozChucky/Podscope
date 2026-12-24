//! Node CPU and memory: current metrics-server samples and, when available,
//! historical node-exporter data queried read-only through Prometheus.

use dioxus::prelude::*;
use podscope_core::charts::{
    capacity_reference, chart_segments, fetch_node_history, last_and_peak, node_capacity,
    HISTORY_REFRESH, POLL,
};
use podscope_observability::node_history::{node_addresses, History};
use serde_json::Value;

use crate::k8s::ClusterConn;
use crate::metrics::{self, NodeSample};
use crate::ui::loading::LoadingIndicator;

#[component]
pub(crate) fn HistoryChart(
    label: &'static str,
    color: &'static str,
    points: Vec<(f64, f64)>,
    start: i64,
    end: i64,
) -> Element {
    let segments: Vec<String> = chart_segments(&points, start, end)
        .iter()
        .map(|segment| {
            let points = segment
                .iter()
                .map(|(x, y)| format!("{:.1},{:.1}", x * 400.0, 100.0 - y * 95.0));
            points.collect::<Vec<_>>().join(" ")
        })
        .collect();
    let fmt = if label == "CPU" {
        metrics::fmt_cpu
    } else {
        metrics::fmt_mem
    };
    let (last, peak) = last_and_peak(&points, fmt);
    rsx! {
        div { class: "node-history-chart",
            div { class: "metric-head", span { class: "metric-label", "{label}" } if let Some(last) = last { span { class: "metric-ref", "Last: {last}" } } }
            if segments.is_empty() {
                div { class: "dim", "Not enough historical samples" }
            } else {
                svg { view_box: "0 0 400 100", preserve_aspect_ratio: "none", role: "img", "aria-label": "{label} history, last hour",
                    line { x1: "0", y1: "99", x2: "400", y2: "99", stroke: "var(--border-faint)", stroke_width: "1" }
                    for segment in segments {
                        polyline { points: "{segment}", stroke: "{color}", fill: "none", stroke_width: "2", vector_effect: "non-scaling-stroke" }
                    }
                }
                div { class: "node-history-axis", span { "Range start" } span { "Range end" } }
                div { class: "node-history-axis", span { "Scale: 0" } if let Some(peak) = peak { span { "Peak: {peak}" } } }
            }
        }
    }
}

#[component]
pub fn NodeMetrics(conn: ClusterConn, object: Value) -> Element {
    let name = object
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let addresses = node_addresses(&object);
    let (cpu_capacity, memory_capacity) = node_capacity(&object);
    let mut usage = use_signal(|| None::<NodeSample>);
    let mut usage_done = use_signal(|| false);
    let mut usage_error = use_signal(|| None::<String>);
    let mut history = use_signal(|| None::<History>);
    let mut history_error = use_signal(|| None::<String>);
    let mut history_loading = use_signal(|| true);
    let client = conn.client.clone();
    let history_client = client.clone();
    use_future(move || {
        let client = client.clone();
        let name = name.clone();
        async move {
            loop {
                match metrics::fetch_node(&client, &name).await {
                    Ok(result) => {
                        usage.set(result);
                        usage_done.set(true);
                        usage_error.set(None);
                    }
                    Err(e) => {
                        usage_error.set(Some(format!("{e:#}")));
                        usage_done.set(true);
                    }
                }
                tokio::time::sleep(POLL).await;
            }
        }
    });
    use_future(move || {
        let client = history_client.clone();
        let addresses = addresses.clone();
        async move {
            loop {
                match fetch_node_history(&client, &addresses).await {
                    Ok(result) => {
                        history.set(Some(result));
                        history_error.set(None);
                    }
                    Err(e) => history_error.set(Some(e)),
                }
                history_loading.set(false);
                tokio::time::sleep(HISTORY_REFRESH).await;
            }
        }
    });
    let current = usage();
    let cpu_reference = current.as_ref().and_then(|sample| {
        capacity_reference(sample.usage.cpu_cores, cpu_capacity, metrics::fmt_cpu)
    });
    let memory_reference = current.as_ref().and_then(|sample| {
        capacity_reference(sample.usage.mem_bytes, memory_capacity, metrics::fmt_mem)
    });
    let error = usage_error();
    let history_value = history();
    let history_error_value = history_error();
    rsx! {
        div { class: "drawer-metrics",
            div { class: "drawer-section-title", "Current usage" }
            div { class: "dim node-resource-hint", "metrics.k8s.io · refreshed every 15 seconds" }
            if let Some(error) = error {
                div { class: "drawer-tab-error", if current.is_some() { "Showing last successful sample. " } "Current metrics unavailable: {error}" }
            }
            if !usage_done() {
                LoadingIndicator { message: "Loading current metrics…".to_string() }
            } else if let Some(value) = current {
                div { class: "node-metric-current",
                    div { span { class: "dim", "CPU" } strong { "{metrics::fmt_cpu(value.usage.cpu_cores)}" } if let Some(reference) = cpu_reference { span { class: "dim", "{reference}" } } }
                    div { span { class: "dim", "Memory" } strong { "{metrics::fmt_mem(value.usage.mem_bytes)}" } if let Some(reference) = memory_reference { span { class: "dim", "{reference}" } } }
                }
                if let Some(timestamp) = value.timestamp { div { class: "dim node-resource-hint", "Sample: {timestamp}" } }
                if let Some(window) = value.window { div { class: "dim node-resource-hint", "Measurement window: {window}" } }
            } else if usage_error().is_none() {
                div { class: "dim", "No current node metrics reported; the metrics API or this sample may be unavailable." }
            }
            div { class: "drawer-section-title node-history-title", "History" }
            div { class: "dim node-resource-hint", "Prometheus node-exporter · hour ending at last successful fetch · 1 minute intervals" }
            if history_loading() && history_value.is_none() {
                LoadingIndicator { message: "Loading historical metrics…".to_string() }
            }
            if let Some(error) = history_error_value {
                div { class: "drawer-tab-error", if history_value.is_some() { "Showing last successful history. " } "History refresh failed: {error}" }
            }
            if let Some(history) = history_value {
                if let Some(note) = history.note { div { class: "dim node-resource-hint", "{note}" } }
                HistoryChart { label: "CPU", color: "var(--accent)", points: history.cpu, start: history.start, end: history.end }
                HistoryChart { label: "Memory", color: "var(--ok)", points: history.memory, start: history.start, end: history.end }
                div { class: "dim node-resource-hint", "CPU: non-idle cores (5-minute rate). Memory: total minus available. Historical values may differ from metrics-server." }
            }
        }
    }
}
