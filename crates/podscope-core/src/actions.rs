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

/// The action with what was typed as the number of replicas, for one that has a
/// number. `None` when it is not a number.
pub fn with_replicas(action: Action, typed: &str) -> Option<Action> {
    match action {
        Action::Scale(_) => {
            let replicas = typed.trim().parse::<u16>().ok()?;
            Some(Action::Scale(replicas.into()))
        }
        other => Some(other),
    }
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
    fn only_scaling_needs_a_number() {
        let scale = Action::Scale(3);
        assert_eq!(with_replicas(scale, " 5 "), Some(Action::Scale(5)));
        for typed in ["", "-1", "x", "70000"] {
            assert_eq!(with_replicas(scale, typed), None);
        }
        assert_eq!(with_replicas(Action::Delete, ""), Some(Action::Delete));
    }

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
