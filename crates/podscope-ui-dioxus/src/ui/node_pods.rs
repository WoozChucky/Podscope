//! Pods scheduled on a specific node, across namespaces.

use std::collections::HashMap;
use std::time::Duration;

use dioxus::prelude::*;
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, ListParams};

use crate::k8s::ClusterConn;
use crate::metrics::{self, Usage};
use crate::rows::{self, RowView};
use crate::ui::loading::LoadingIndicator;

fn pod_rows_for_node(items: &[Pod], name: &str) -> Vec<RowView> {
    let mut rows: Vec<_> = items
        .iter()
        .filter(|pod| pod.spec.as_ref().and_then(|spec| spec.node_name.as_deref()) == Some(name))
        .map(rows::pod_row)
        .collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    rows
}

#[component]
pub fn NodePods(conn: ClusterConn, name: String) -> Element {
    let mut pods = use_signal(Vec::<RowView>::new);
    let mut loaded = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut usage = use_signal(HashMap::<(String, String), Usage>::new);
    let mut usage_error = use_signal(|| None::<String>);
    let client = conn.client.clone();
    let metrics_client = client.clone();
    use_future(move || {
        let client = client.clone();
        let name = name.clone();
        async move {
            let api: Api<Pod> = Api::all(client.clone());
            loop {
                let params = ListParams::default().fields(&format!("spec.nodeName={name}"));
                match api.list(&params).await {
                    Ok(list) => {
                        pods.set(pod_rows_for_node(&list.items, &name));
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
                match metrics::fetch_pods(&client).await {
                    Ok(values) => {
                        usage.set(
                            values
                                .into_iter()
                                .map(|p| ((p.namespace, p.name), p.usage))
                                .collect(),
                        );
                        usage_error.set(None);
                    }
                    Err(e) => {
                        usage.set(HashMap::new());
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
                                    let metric = usage.get(&(row.namespace.clone(), row.name.clone()));
                                    let cpu = metric.map(|m| metrics::fmt_cpu(m.cpu_cores)).unwrap_or_else(|| "N/A".to_string());
                                    let memory = metric.map(|m| metrics::fmt_mem(m.mem_bytes)).unwrap_or_else(|| "N/A".to_string());
                                    let ready = row.cells.get(1).map(|c| c.text.clone()).unwrap_or_else(|| "—".to_string());
                                    let status = row.cells.first().map(|c| c.text.clone()).unwrap_or_else(|| "Unknown".to_string());
                                    rsx! { tr { key: "{key}", td { "{row.name}" } td { "{row.namespace}" } td { "{ready}" } td { "{cpu}" } td { "{memory}" } td { "{status}" } } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pod_rows_are_scoped_to_the_selected_node() {
        let pod = |name: &str, namespace: &str, node: &str| -> Pod {
            serde_json::from_value(serde_json::json!({"metadata": {"name": name, "namespace": namespace}, "spec": {"containers": [], "nodeName": node}})).unwrap()
        };
        let pods = vec![
            pod("z", "b", "node-1"),
            pod("a", "a", "node-1"),
            pod("other", "a", "node-2"),
        ];
        let rows = pod_rows_for_node(&pods, "node-1");
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            vec!["a", "z"]
        );
        assert!(pod_rows_for_node(&pods, "missing").is_empty());
    }
}
