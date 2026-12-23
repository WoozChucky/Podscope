//! Per-connection cache of served CRD versions.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct VersionCache(Arc<Mutex<HashMap<(&'static str, &'static str), &'static str>>>);

impl VersionCache {
    pub(crate) fn get(&self, group: &'static str, kind: &'static str) -> Option<&'static str> {
        self.0
            .lock()
            .ok()
            .and_then(|values| values.get(&(group, kind)).copied())
    }

    pub(crate) fn insert(&self, group: &'static str, kind: &'static str, version: &'static str) {
        if let Ok(mut values) = self.0.lock() {
            values.insert((group, kind), version);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_shared_within_a_connection_but_not_across_connections() {
        let first = VersionCache::default();
        let first_clone = first.clone();
        let second = VersionCache::default();
        first.insert("example.io", "Widget", "v1beta1");
        second.insert("example.io", "Widget", "v1");
        assert_eq!(first_clone.get("example.io", "Widget"), Some("v1beta1"));
        assert_eq!(second.get("example.io", "Widget"), Some("v1"));
        assert_eq!(VersionCache::default().get("example.io", "Widget"), None);
    }
}
