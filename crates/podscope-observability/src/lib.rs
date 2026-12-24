//! Kubernetes resource metrics, Prometheus and cost monitoring services.

use podscope_settings as settings;

pub mod capacity;
pub mod cluster_history;
pub mod cost;
pub mod metrics;
pub mod node_history;
pub mod pod_history;
pub mod prometheus;
pub mod service_proxy;

/// Whether an error only says that the cluster has no such source, or that the
/// user may not read it. That is normal and nothing is broken.
pub fn is_absent(error: &str) -> bool {
    [
        metrics::NOT_INSTALLED,
        metrics::NOT_ALLOWED,
        prometheus::NOT_FOUND,
    ]
    .contains(&error)
}
