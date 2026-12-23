//! Historical pod CPU and memory from Prometheus, independent of metrics-server.

use std::time::Duration;

use dioxus::prelude::*;

use podscope_observability::pod_history::{fetch_history, History};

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
                match tokio::time::timeout(
                    Duration::from_secs(20),
                    fetch_history(&client, &namespace, &name),
                )
                .await
                {
                    Ok(Ok(value)) => {
                        history.set(Some(value));
                        error.set(None);
                    }
                    Ok(Err(e)) => error.set(Some(e)),
                    Err(_) => error.set(Some("Prometheus request timed out.".to_string())),
                }
                loading.set(false);
                tokio::time::sleep(Duration::from_secs(60)).await;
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

#[cfg(test)]
mod tests {
    use super::*;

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
            fetch_history(&conn.client, &namespace, &pod),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            result.cpu.len() >= 2 && result.memory.len() >= 2,
            "pod history unavailable: {:?}",
            result.note
        );
        let absent = fetch_history(
            &conn.client,
            &namespace,
            "podscope-definitely-not-a-real-pod",
        )
        .await
        .unwrap();
        assert!(absent.cpu.is_empty() && absent.memory.is_empty());
    }
}
