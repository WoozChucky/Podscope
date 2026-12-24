//! Pods scheduled on a specific node, across namespaces.

use std::time::Duration;

use dioxus::prelude::*;
use podscope_core::node_view::{node_pod, pod_usage, pods_on_node, PodUsage};

use crate::k8s::ClusterConn;
use crate::rows::RowView;
use crate::ui::loading::LoadingIndicator;

#[component]
pub fn NodePods(conn: ClusterConn, name: String) -> Element {
    let mut pods = use_signal(Vec::<RowView>::new);
    let mut loaded = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut usage = use_signal(PodUsage::new);
    let mut usage_error = use_signal(|| None::<String>);
    let client = conn.client.clone();
    let metrics_client = client.clone();
    use_future(move || {
        let client = client.clone();
        let name = name.clone();
        async move {
            loop {
                match pods_on_node(&client, &name).await {
                    Ok(rows) => {
                        pods.set(rows);
                        loaded.set(true);
                        error.set(None);
                    }
                    Err(e) => error.set(Some(format!("{e:#}"))),
                }
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        }
    });
    use_future(move || {
        let client = metrics_client.clone();
        async move {
            loop {
                match pod_usage(&client).await {
                    Ok(values) => {
                        usage.set(values);
                        usage_error.set(None);
                    }
                    Err(e) => {
                        usage.set(PodUsage::new());
                        usage_error.set(Some(format!("{e:#}")));
                    }
                }
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        }
    });
    let rows = pods.read().clone();
    let usage = usage.read().clone();
    let error = error();
    let usage_error = usage_error();
    rsx! {
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Pods" }
            div { class: "dim node-resource-hint", "Pods scheduled on this node, across all namespaces." }
            if let Some(error) = error {
                div { class: "drawer-tab-error", if loaded() { "Showing last successful pod list. " } "Could not load pods: {error}" }
            } else if !loaded() {
                LoadingIndicator { message: "Loading node pods…".to_string() }
            }
            if let Some(error) = usage_error {
                div { class: "dim node-resource-hint", "Pod metrics unavailable: {error}" }
            }
            if loaded() && rows.is_empty() {
                div { class: "dim", "No pods scheduled on this node" }
            } else if !rows.is_empty() {
                div { class: "node-pods-scroll",
                    table { class: "node-details-table",
                        thead { tr { th { "Name" } th { "Namespace" } th { "Ready" } th { "CPU" } th { "Memory" } th { "Status" } } }
                        tbody {
                            for row in rows {
                                {
                                    let key = format!("{}/{}", row.namespace, row.name);
                                    let pod = node_pod(&row, &usage);
                                    rsx! { tr { key: "{key}", td { "{pod.name}" } td { "{pod.namespace}" } td { "{pod.ready}" } td { "{pod.cpu}" } td { "{pod.memory}" } td { "{pod.status}" } } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
