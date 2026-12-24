//! Node CPU and memory: current metrics-server samples and, when available,
//! historical node-exporter data queried read-only through Prometheus.

use std::time::Duration;

use dioxus::prelude::*;
use podscope_observability::node_history::{fetch_history, node_addresses, History};
use serde_json::Value;

use crate::k8s::ClusterConn;
use crate::metrics::{self, NodeSample};
use crate::ui::loading::LoadingIndicator;

const STEP_SECONDS: i64 = 60;

/// Preserve time gaps instead of connecting points across missing scrapes.
fn chart_segments(points: &[(f64, f64)], start: i64, end: i64) -> Vec<String> {
    if end <= start {
        return Vec::new();
    }
    let max = points
        .iter()
        .map(|(_, v)| *v)
        .fold(0.0f64, f64::max)
        .max(1e-9);
    let mut segments: Vec<Vec<String>> = Vec::new();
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
        let x = (ts - start as f64) / (end - start) as f64 * 400.0;
        let y = 100.0 - value / max * 95.0;
        segments.last_mut().unwrap().push(format!("{x:.1},{y:.1}"));
        last = Some(ts);
    }
    segments
        .into_iter()
        .filter(|s| s.len() > 1)
        .map(|s| s.join(" "))
        .collect()
}

#[component]
pub(crate) fn HistoryChart(
    label: &'static str,
    color: &'static str,
    points: Vec<(f64, f64)>,
    start: i64,
    end: i64,
) -> Element {
    let segments = chart_segments(&points, start, end);
    let fmt = |value: f64| {
        if label == "CPU" {
            metrics::fmt_cpu(value)
        } else {
            metrics::fmt_mem(value)
        }
    };
    let last = points.last().map(|(_, value)| fmt(*value));
    let peak = points
        .iter()
        .map(|(_, value)| *value)
        .reduce(f64::max)
        .map(fmt);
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

fn capacity_reference(usage: f64, capacity: Option<f64>, fmt: fn(f64) -> String) -> Option<String> {
    let capacity = capacity.filter(|value| *value > 0.0 && value.is_finite())?;
    Some(format!(
        "of {} capacity · {:.1}%",
        fmt(capacity),
        usage / capacity * 100.0
    ))
}

#[component]
pub fn NodeMetrics(conn: ClusterConn, object: Value) -> Element {
    let name = object
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let addresses = node_addresses(&object);
    let cpu_capacity = object
        .pointer("/status/capacity/cpu")
        .and_then(Value::as_str)
        .and_then(metrics::parse_cpu);
    let memory_capacity = object
        .pointer("/status/capacity/memory")
        .and_then(Value::as_str)
        .and_then(metrics::parse_bytes);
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
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        }
    });
    use_future(move || {
        let client = history_client.clone();
        let addresses = addresses.clone();
        async move {
            loop {
                match tokio::time::timeout(
                    Duration::from_secs(20),
                    fetch_history(&client, &addresses),
                )
                .await
                {
                    Ok(Ok(result)) => {
                        history.set(Some(result));
                        history_error.set(None);
                    }
                    Ok(Err(e)) => history_error.set(Some(e)),
                    Err(_) => history_error.set(Some("Prometheus request timed out.".to_string())),
                }
                history_loading.set(false);
                tokio::time::sleep(Duration::from_secs(60)).await;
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

#[cfg(test)]
mod tests {
    use super::*;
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
            let addresses = node_addresses(&object);
            let history = tokio::time::timeout(
                Duration::from_secs(30),
                fetch_history(&conn.client, &addresses),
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
}
