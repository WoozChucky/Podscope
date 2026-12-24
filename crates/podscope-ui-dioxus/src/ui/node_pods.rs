//! Pods scheduled on a specific node, across namespaces.

use dioxus::prelude::*;
use podscope_core::node_view::{self, PODS_HINT, POD_COLUMNS};

use crate::k8s::ClusterConn;
use crate::part::use_part;
use crate::ui::loading::LoadingIndicator;

#[component]
pub fn NodePods(conn: ClusterConn, name: String) -> Element {
    let node = use_part(|| node_view::NodePods::new(conn.client, name), |_, ()| {});
    let node = node.read();
    let pods = node.pods();
    rsx! {
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Pods" }
            div { class: "dim node-resource-hint", {PODS_HINT} }
            if let Some(error) = node.error_text() {
                div { class: "drawer-tab-error", "{error}" }
            } else if let Some(message) = node.loading_text() {
                LoadingIndicator { message }
            }
            if let Some(text) = node.usage_text() {
                div { class: "dim node-resource-hint", "{text}" }
            }
            if let Some(text) = node.empty_text() {
                div { class: "dim", "{text}" }
            } else if !pods.is_empty() {
                div { class: "node-pods-scroll",
                    table { class: "node-details-table",
                        thead { tr { for column in POD_COLUMNS { th { {column} } } } }
                        tbody {
                            for pod in pods {
                                tr { key: "{pod.namespace}/{pod.name}", td { "{pod.name}" } td { "{pod.namespace}" } td { "{pod.ready}" } td { "{pod.cpu}" } td { "{pod.memory}" } td { "{pod.status}" } }
                            }
                        }
                    }
                }
            }
        }
    }
}
