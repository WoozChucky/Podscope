//! Small, in-memory cache owned by a single Kubernetes connection.
//! Cached views are only a placeholder until that connection refreshes them.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use podscope_observability::cluster_history::History;

use crate::app::Page;
use crate::rows::RowView;
use crate::ui::overview::Snapshot;
use crate::watch::{self, RowDelta};

const MAX_TABLES: usize = 8;
const MAX_ROWS: usize = 5_000;
const MAX_TABLE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct ViewCache(Arc<Mutex<Cache>>);

#[derive(Default)]
struct Cache {
    overview: Option<Snapshot>,
    /// What the nodes used while the Overview was open.
    usage_samples: History,
    tables: VecDeque<(String, Table)>,
}

struct Table {
    rows: Vec<RowView>,
    bytes: usize,
}

fn row_bytes(row: &RowView) -> usize {
    let mut size = serde_json::to_vec(&row.object).map_or(MAX_TABLE_BYTES + 1, |v| v.len());
    size = size.saturating_add(row.namespace.len() + row.name.len());
    for cell in &row.cells {
        size = size.saturating_add(cell.text.len());
    }
    size
}

impl ViewCache {
    pub fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn overview(&self) -> Option<Snapshot> {
        self.0.lock().unwrap().overview.clone()
    }

    pub fn set_overview(&self, snapshot: Snapshot) {
        self.0.lock().unwrap().overview = Some(snapshot);
    }

    pub fn usage_samples(&self) -> History {
        self.0.lock().unwrap().usage_samples.clone()
    }

    pub fn set_usage_samples(&self, samples: History) {
        self.0.lock().unwrap().usage_samples = samples;
    }

    pub fn has_rows(&self, page: &Page) -> bool {
        if matches!(page, Page::Secrets) {
            return false;
        }
        let key = format!("{page:?}");
        self.0.lock().unwrap().tables.iter().any(|(k, _)| *k == key)
    }

    pub fn rows(&self, page: &Page) -> Option<Vec<RowView>> {
        if matches!(page, Page::Secrets) {
            return None;
        }
        let key = format!("{page:?}");
        let mut cache = self.0.lock().unwrap();
        let index = cache.tables.iter().position(|(k, _)| *k == key)?;
        let entry = cache.tables.remove(index)?;
        let rows = entry.1.rows.clone();
        cache.tables.push_back(entry);
        Some(rows)
    }

    /// Only complete lists create an entry. Subsequent watch deltas keep it
    /// current; incomplete/oversized lists are never restored on navigation.
    pub fn apply(&self, page: &Page, delta: RowDelta) {
        // Secret objects contain credentials and should not outlive their page.
        if matches!(page, Page::Secrets) {
            return;
        }
        let key = format!("{page:?}");
        let mut cache = self.0.lock().unwrap();
        let index = cache.tables.iter().position(|(k, _)| *k == key);
        let mut entry = match index {
            Some(i) => cache.tables.remove(i).unwrap().1,
            None if matches!(delta, RowDelta::Replace(_)) => Table {
                rows: Vec::new(),
                bytes: 0,
            },
            None => return,
        };
        // Update the byte budget incrementally, avoiding serializing every row
        // for each watch event on a large, busy cluster.
        match &delta {
            RowDelta::Replace(rows) => {
                entry.bytes = rows
                    .iter()
                    .fold(0usize, |n, row| n.saturating_add(row_bytes(row)));
            }
            RowDelta::Upsert(row) => {
                if let Some(old) = entry
                    .rows
                    .iter()
                    .find(|r| r.namespace == row.namespace && r.name == row.name)
                {
                    entry.bytes = entry.bytes.saturating_sub(row_bytes(old));
                }
                entry.bytes = entry.bytes.saturating_add(row_bytes(row));
            }
            RowDelta::Delete { namespace, name } => {
                if let Some(old) = entry
                    .rows
                    .iter()
                    .find(|r| &r.namespace == namespace && &r.name == name)
                {
                    entry.bytes = entry.bytes.saturating_sub(row_bytes(old));
                }
            }
        }
        watch::apply_delta(&mut entry.rows, page, delta);
        if entry.rows.len() <= MAX_ROWS && entry.bytes <= MAX_TABLE_BYTES {
            cache.tables.push_back((key, entry));
            while cache.tables.len() > MAX_TABLES {
                cache.tables.pop_front();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str) -> RowView {
        RowView {
            namespace: "default".into(),
            name: name.into(),
            cells: vec![],
            object: serde_json::json!({"name": name}),
            ts: 0,
        }
    }

    #[test]
    fn complete_lists_and_deltas_are_scoped_to_the_connection_and_page() {
        let cache = ViewCache::default();
        let other = ViewCache::default();
        cache.apply(&Page::Pods, RowDelta::Upsert(row("ignored")));
        assert!(cache.rows(&Page::Pods).is_none());
        cache.apply(&Page::Pods, RowDelta::Replace(vec![row("old")]));
        assert!(other.rows(&Page::Pods).is_none());
        assert!(cache.rows(&Page::Nodes).is_none());
        cache.apply(&Page::Pods, RowDelta::Upsert(row("new")));
        cache.apply(
            &Page::Pods,
            RowDelta::Delete {
                namespace: "default".into(),
                name: "old".into(),
            },
        );
        assert_eq!(cache.rows(&Page::Pods).unwrap(), vec![row("new")]);
        cache.apply(&Page::Pods, RowDelta::Replace(vec![]));
        assert_eq!(cache.rows(&Page::Pods).unwrap(), Vec::<RowView>::new());
    }

    #[test]
    fn cache_is_bounded_and_refresh_replaces_the_snapshot() {
        let cache = ViewCache::default();
        let pages = [
            Page::Pods,
            Page::Nodes,
            Page::Deployments,
            Page::Services,
            Page::Jobs,
            Page::CronJobs,
            Page::StatefulSets,
            Page::DaemonSets,
            Page::ReplicaSets,
        ];
        for page in &pages {
            cache.apply(page, RowDelta::Replace(vec![row("old")]));
        }
        assert!(cache.rows(&Page::Pods).is_none());
        cache.apply(&Page::Nodes, RowDelta::Replace(vec![row("fresh")]));
        assert_eq!(cache.rows(&Page::Nodes).unwrap(), vec![row("fresh")]);
        let mut too_large = row("large");
        too_large.object = serde_json::json!("x".repeat(MAX_TABLE_BYTES));
        cache.apply(&Page::Nodes, RowDelta::Upsert(too_large));
        assert!(cache.rows(&Page::Nodes).is_none());
    }

    #[test]
    fn secret_and_oversized_tables_are_not_cached() {
        let cache = ViewCache::default();
        cache.apply(&Page::Secrets, RowDelta::Replace(vec![row("secret")]));
        assert!(cache.rows(&Page::Secrets).is_none());
        cache.apply(
            &Page::Pods,
            RowDelta::Replace(vec![row("pod"); MAX_ROWS + 1]),
        );
        assert!(cache.rows(&Page::Pods).is_none());
    }
}
