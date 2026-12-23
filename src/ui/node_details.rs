//! Read-only node information from the Kubernetes Node object.

use dioxus::prelude::*;
use serde_json::Value;

use crate::metrics;

fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("—")
        .to_string()
}

fn fields(value: Option<&Value>) -> Vec<(String, String)> {
    value
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(key, value)| (key.clone(), text(Some(value))))
                .collect()
        })
        .unwrap_or_default()
}

fn quantity(resource: &str, value: &str) -> String {
    let formatted = match resource {
        "cpu" => metrics::parse_cpu(value).map(metrics::fmt_cpu),
        "memory" | "ephemeral-storage" | "hugepages-2Mi" | "hugepages-1Gi" => {
            metrics::parse_bytes(value).map(metrics::fmt_mem)
        }
        _ => None,
    };
    formatted.unwrap_or_else(|| value.to_string())
}

fn condition_class(kind: &str, status: &str) -> &'static str {
    match (kind, status) {
        ("Ready", "True") => "ok",
        ("Ready", "False") => "error",
        ("Ready", _) => "warning",
        (_, "True") => "warning",
        (_, "False") => "ok",
        _ => "warning",
    }
}

#[component]
pub fn NodeDetails(object: Value) -> Element {
    let status = object.get("status");
    let spec = object.get("spec");
    let info = status.and_then(|s| s.get("nodeInfo"));
    let info_rows = [
        (
            "Operating system",
            text(info.and_then(|v| v.get("osImage"))),
        ),
        ("Kernel", text(info.and_then(|v| v.get("kernelVersion")))),
        (
            "Architecture",
            text(info.and_then(|v| v.get("architecture"))),
        ),
        (
            "Container runtime",
            text(info.and_then(|v| v.get("containerRuntimeVersion"))),
        ),
        ("Kubelet", text(info.and_then(|v| v.get("kubeletVersion")))),
        (
            "Kube-proxy",
            text(info.and_then(|v| v.get("kubeProxyVersion"))),
        ),
        ("Pod CIDR", text(spec.and_then(|v| v.get("podCIDR")))),
        ("Provider ID", text(spec.and_then(|v| v.get("providerID")))),
    ];
    let unschedulable = spec
        .and_then(|v| v.get("unschedulable"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let addresses: Vec<(String, String)> = status
        .and_then(|s| s.get("addresses"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| (text(item.get("type")), text(item.get("address"))))
                .collect()
        })
        .unwrap_or_default();
    let capacity = fields(status.and_then(|s| s.get("capacity")));
    let allocatable = fields(status.and_then(|s| s.get("allocatable")));
    let conditions = status
        .and_then(|s| s.get("conditions"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let taints = spec
        .and_then(|s| s.get("taints"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    rsx! {
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Node information" }
            div { class: "kv", span { class: "k", "Scheduling" } span { class: "v", if unschedulable { "Disabled (cordoned)" } else { "Enabled" } } }
            for (label, value) in info_rows {
                div { class: "kv", span { class: "k", "{label}" } span { class: "v", "{value}" } }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Addresses" }
            if addresses.is_empty() { div { class: "dim", "No addresses reported" } }
            for (kind, address) in addresses {
                div { class: "kv", span { class: "k", "{kind}" } span { class: "v", "{address}" } }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Capacity and allocatable" }
            div { class: "dim node-resource-hint", "Allocatable is the amount available for workloads." }
            if capacity.is_empty() && allocatable.is_empty() {
                div { class: "dim", "No resources reported" }
            } else {
                table { class: "node-details-table",
                    thead { tr { th { "Resource" } th { "Capacity" } th { "Allocatable" } } }
                    tbody {
                        for key in resource_keys(&capacity, &allocatable) {
                            {
                                let cap = capacity.iter().find(|(k, _)| k == &key).map(|(_, v)| quantity(&key, v)).unwrap_or_else(|| "—".to_string());
                                let alloc = allocatable.iter().find(|(k, _)| k == &key).map(|(_, v)| quantity(&key, v)).unwrap_or_else(|| "—".to_string());
                                rsx! { tr { key: "{key}", td { "{key}" } td { "{cap}" } td { "{alloc}" } } }
                            }
                        }
                    }
                }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Conditions" }
            if conditions.is_empty() { div { class: "dim", "No conditions reported" } }
            for condition in conditions {
                {
                    let kind = text(condition.get("type"));
                    let state = text(condition.get("status"));
                    let reason = text(condition.get("reason"));
                    let message = text(condition.get("message"));
                    let transition = text(condition.get("lastTransitionTime"));
                    let dot = condition_class(&kind, &state);
                    rsx! {
                        div { class: "node-condition",
                            div { class: "node-condition-title", span { class: "status-dot {dot}" } strong { "{kind}" } span { class: "dim", "{state}" } }
                            if reason != "—" { div { class: "dim", "{reason}" } }
                            if message != "—" { div { "{message}" } }
                            if transition != "—" { div { class: "dim", "Last transition: {transition}" } }
                        }
                    }
                }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Taints" }
            if taints.is_empty() { div { class: "dim", "No taints" } }
            for taint in taints {
                {
                    let key = text(taint.get("key"));
                    let value = taint.get("value").and_then(Value::as_str).unwrap_or_default();
                    let effect = text(taint.get("effect"));
                    let display = if value.is_empty() { format!("{key}: {effect}") } else { format!("{key}={value}: {effect}") };
                    rsx! { div { class: "node-taint", "{display}" } }
                }
            }
        }
    }
}

fn resource_keys(capacity: &[(String, String)], allocatable: &[(String, String)]) -> Vec<String> {
    let mut keys: Vec<String> = capacity
        .iter()
        .chain(allocatable)
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resources_preserve_unknown_values_and_missing_fields() {
        let cap = fields(Some(
            &serde_json::json!({"cpu":"4", "memory":"2Gi", "example.com/gpu":"2"}),
        ));
        let alloc = fields(Some(&serde_json::json!({"cpu":"3500m", "pods":"100"})));
        assert_eq!(
            resource_keys(&cap, &alloc),
            vec!["cpu", "example.com/gpu", "memory", "pods"]
        );
        assert_eq!(quantity("cpu", "3500m"), "3.50");
        assert_eq!(quantity("memory", "2Gi"), "2.00Gi");
        assert_eq!(quantity("example.com/gpu", "2"), "2");
        assert_eq!(quantity("memory", "unrecognized"), "unrecognized");
        assert!(fields(None).is_empty());
    }

    #[test]
    fn node_condition_indicators_do_not_treat_unknown_as_healthy() {
        assert_eq!(condition_class("Ready", "True"), "ok");
        assert_eq!(condition_class("Ready", "False"), "error");
        assert_eq!(condition_class("Ready", "Unknown"), "warning");
        assert_eq!(condition_class("MemoryPressure", "True"), "warning");
        assert_eq!(condition_class("MemoryPressure", "False"), "ok");
    }
}
