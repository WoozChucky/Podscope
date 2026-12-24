//! Read-only node information from the Kubernetes Node object.

use dioxus::prelude::*;
use podscope_core::node_view::node_facts;
use podscope_kube::summary::Tone;
use serde_json::Value;

fn tone_class(tone: Tone) -> &'static str {
    match tone {
        Tone::Ok => "ok",
        Tone::Warning => "warning",
        Tone::Error => "error",
        Tone::Neutral => "unknown",
    }
}

#[component]
pub fn NodeDetails(object: Value) -> Element {
    let node = node_facts(&object);
    rsx! {
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Node information" }
            div { class: "kv", span { class: "k", "Scheduling" } span { class: "v", {node.scheduling} } }
            for (label, value) in node.info {
                div { class: "kv", span { class: "k", "{label}" } span { class: "v", "{value}" } }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Addresses" }
            if node.addresses.is_empty() { div { class: "dim", "No addresses reported" } }
            for (kind, address) in node.addresses {
                div { class: "kv", span { class: "k", "{kind}" } span { class: "v", "{address}" } }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Capacity and allocatable" }
            div { class: "dim node-resource-hint", "Allocatable is the amount available for workloads." }
            if node.resources.is_empty() {
                div { class: "dim", "No resources reported" }
            } else {
                table { class: "node-details-table",
                    thead { tr { th { "Resource" } th { "Capacity" } th { "Allocatable" } } }
                    tbody {
                        for resource in node.resources {
                            tr { key: "{resource.name}", td { "{resource.name}" } td { "{resource.capacity}" } td { "{resource.allocatable}" } }
                        }
                    }
                }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Conditions" }
            if node.conditions.is_empty() { div { class: "dim", "No conditions reported" } }
            for condition in node.conditions {
                div { class: "node-condition",
                    div { class: "node-condition-title", span { class: "status-dot {tone_class(condition.tone)}" } strong { "{condition.kind}" } span { class: "dim", "{condition.state}" } }
                    if let Some(reason) = condition.reason { div { class: "dim", "{reason}" } }
                    if let Some(message) = condition.message { div { "{message}" } }
                    if let Some(transition) = condition.last_transition { div { class: "dim", "Last transition: {transition}" } }
                }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Taints" }
            if node.taints.is_empty() { div { class: "dim", "No taints" } }
            for taint in node.taints {
                div { class: "node-taint", "{taint}" }
            }
        }
    }
}
