//! Internal contribution registry. This is not a third-party plugin API.
//!
//! The desktop owns navigation targets; future external contributions must
//! pass through the separately versioned and permission-checked plugin host.

use crate::app::Page;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NavigationContribution {
    pub id: String,
    pub owner: String,
    pub label: String,
    pub icon: String,
    pub page: Page,
}

#[derive(Default)]
pub(crate) struct ContributionRegistry {
    navigation: Vec<NavigationContribution>,
}

impl ContributionRegistry {
    pub fn register_navigation(
        &mut self,
        contribution: NavigationContribution,
    ) -> Result<(), &'static str> {
        if contribution.id.is_empty() || contribution.owner.is_empty() {
            return Err("A contribution requires an ID and owner.");
        }
        if self
            .navigation
            .iter()
            .any(|entry| entry.id == contribution.id)
        {
            return Err("A navigation contribution with that ID already exists.");
        }
        self.navigation.push(contribution);
        Ok(())
    }

    pub fn navigation(&self) -> &[NavigationContribution] {
        &self.navigation
    }

    #[cfg(test)]
    fn remove_owner(&mut self, owner: &str) {
        self.navigation.retain(|entry| entry.owner != owner);
    }
}

/// Initially exercise the registry with two existing native destinations.
/// Preserve their existing order, names, icons and navigation targets.
pub(crate) fn builtin_registry() -> ContributionRegistry {
    let mut registry = ContributionRegistry::default();
    for (id, label, icon, page) in [
        ("builtin.metrics", "Metrics", "∿", Page::Metrics),
        ("builtin.cost", "Cost Monitoring", "$", Page::CostMonitoring),
    ] {
        registry
            .register_navigation(NavigationContribution {
                id: id.into(),
                owner: "builtin".into(),
                label: label.into(),
                icon: icon.into(),
                page,
            })
            .expect("built-in contribution IDs are unique");
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, owner: &str, page: Page) -> NavigationContribution {
        NavigationContribution {
            id: id.into(),
            owner: owner.into(),
            label: id.into(),
            icon: "*".into(),
            page,
        }
    }

    #[test]
    fn registration_preserves_order_and_rejects_collisions_without_changes() {
        let mut registry = builtin_registry();
        assert_eq!(
            registry
                .navigation()
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["builtin.metrics", "builtin.cost"]
        );
        assert!(registry
            .register_navigation(entry("builtin.metrics", "other", Page::Overview))
            .is_err());
        assert!(registry
            .register_navigation(entry("", "other", Page::Overview))
            .is_err());
        assert_eq!(registry.navigation().len(), 2);
        registry
            .register_navigation(entry("other.status", "other", Page::Overview))
            .unwrap();
        assert_eq!(registry.navigation()[2].page, Page::Overview);
    }

    #[test]
    fn removing_one_owner_does_not_remove_other_contributions() {
        let mut registry = builtin_registry();
        registry
            .register_navigation(entry("other.status", "other", Page::Overview))
            .unwrap();
        registry.remove_owner("other");
        assert_eq!(registry.navigation().len(), 2);
        assert!(registry
            .navigation()
            .iter()
            .all(|entry| entry.owner == "builtin"));
    }
}
