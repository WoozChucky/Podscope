//! Desktop adapter for explicitly selected Kubernetes resource actions.

use anyhow::{anyhow, Result};
use kube::core::GroupVersionKind;
use kube::Client;
use serde_json::Value;

use crate::page::Page;

pub use podscope_kube::actions::{also_deleted, more_actions, Action};

pub fn gvk_for(page: &Page) -> Option<GroupVersionKind> {
    page.resource_kind()
        .map(|kind| podscope_kube::actions::gvk_for(&kind))
}

pub fn can_restart(page: &Page, object: &Value) -> bool {
    page.resource_kind()
        .is_some_and(|kind| podscope_kube::actions::can_restart(&kind, object))
}

pub fn can_scale(page: &Page) -> bool {
    page.resource_kind()
        .is_some_and(|kind| podscope_kube::actions::can_scale(&kind))
}

pub async fn run_action(
    client: &Client,
    page: &Page,
    discovery: &podscope_kube::discovery::DiscoveryCache,
    object: &Value,
    action: Action,
) -> Result<String> {
    let kind = page
        .resource_kind()
        .ok_or_else(|| anyhow!("This page is not a Kubernetes resource."))?;
    podscope_kube::actions::run_action(client, &kind, discovery, object, action).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_resource_pages_never_resolve_to_a_pod_action() {
        for page in [
            Page::Overview,
            Page::Metrics,
            Page::CostMonitoring,
            Page::HelmReleases,
            Page::PortForwards,
        ] {
            assert!(gvk_for(&page).is_none());
            assert!(!can_restart(&page, &Value::Null));
            assert!(!can_scale(&page));
        }
        assert_eq!(gvk_for(&Page::Pods).unwrap().kind, "Pod");
    }
}
