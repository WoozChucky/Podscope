//! Historical pod CPU and memory from Prometheus, independent of metrics-server.

use dioxus::prelude::*;
use podscope_core::charts::{fetch_pod_history, HISTORY_REFRESH};
use podscope_observability::pod_history::History;

use crate::k8s::ClusterConn;
use crate::ui::loading::LoadingIndicator;
use crate::ui::node_metrics::HistoryChart;

#[component]
pub fn PodMetricsHistory(conn: ClusterConn, namespace: String, name: String) -> Element {
    let mut history = use_signal(|| None::<History>);
    let mut error = use_signal(|| None::<String>);
    let mut loading = use_signal(|| true);
    let client = conn.client.clone();
    use_future(move || {
        let client = client.clone();
        let namespace = namespace.clone();
        let name = name.clone();
        async move {
            loop {
                match fetch_pod_history(&client, &namespace, &name).await {
                    Ok(value) => {
                        history.set(Some(value));
                        error.set(None);
                    }
                    Err(e) => error.set(Some(e)),
                }
                loading.set(false);
                tokio::time::sleep(HISTORY_REFRESH).await;
            }
        }
    });
    let history = history();
    let error = error();
    rsx! {
        div { class: "drawer-metrics",
            div { class: "drawer-section-title", "Pod history" }
            div { class: "dim node-resource-hint", "Prometheus · hour ending at last successful fetch · 1 minute intervals" }
            if loading() && history.is_none() {
                LoadingIndicator { message: "Loading historical pod metrics…".to_string() }
            }
            if let Some(error) = error {
                div { class: "drawer-tab-error", if history.is_some() { "Showing last successful history. " } "History refresh failed: {error}" }
            }
            if let Some(history) = history {
                div { class: "dim node-resource-hint", "Source: {history.source}" }
                if let Some(note) = history.note { div { class: "dim node-resource-hint", "{note}" } }
                HistoryChart { label: "CPU", color: "var(--accent)", points: history.cpu, start: history.start, end: history.end }
                HistoryChart { label: "Memory", color: "#c93dce", points: history.memory, start: history.start, end: history.end }
                div { class: "dim node-resource-hint", "Pod total: container CPU 5-minute rate and memory working set. Matched by namespace and pod name, so earlier pod instances with the same name may appear. Values may differ from metrics-server." }
            }
        }
    }
}
