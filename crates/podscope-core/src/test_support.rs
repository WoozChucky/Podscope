//! What tests of several modules need.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use kube::{Client, Config};
use podscope_observability::cost::{Allocation, NamespaceCost, Trend, TrendBucket, IDLE};
use serde_json::json;

use crate::cost_view::{Figures, Slots};
use crate::k8s::{ClusterConn, ContextInfo};
use crate::rows::RowView;

/// A connection to a cluster that never answers, so that no result comes
/// between the steps of a test.
pub fn conn() -> ClusterConn {
    static SILENT: OnceLock<TcpListener> = OnceLock::new();
    let silent = SILENT.get_or_init(|| TcpListener::bind("127.0.0.1:0").unwrap());
    conn_to(&format!("http://{}", silent.local_addr().unwrap()))
}

/// A connection to a server that a test brings along.
pub fn conn_to(server: &str) -> ClusterConn {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _runtime = crate::model::handle().enter();
    ClusterConn {
        client: Client::try_from(Config::new(server.parse().unwrap())).unwrap(),
        context: Arc::new(ContextInfo {
            name: "dev".into(),
            namespace: None,
            server: None,
            source: None,
            file: PathBuf::new(),
        }),
        server: server.to_string(),
        version: None,
        cache: Default::default(),
        discovery: Default::default(),
        integration_versions: Default::default(),
    }
}

pub fn row(namespace: &str, name: &str) -> RowView {
    RowView {
        namespace: namespace.into(),
        name: name.into(),
        cells: Vec::new(),
        object: json!({"metadata": {"namespace": namespace, "name": name}}),
        ts: 0,
    }
}

/// Costs that a source measured in a window: the namespaces, each with its
/// share of both hours in the chart.
pub fn cost_figures(window: &str, costs: &[(&str, f64)]) -> Figures {
    let namespaces = costs.iter().map(|(name, total)| NamespaceCost {
        namespace: name.to_string(),
        cpu_cost: total * 0.75,
        ram_cost: total * 0.25,
        pv_cost: 0.0,
        network_cost: 0.0,
        total_cost: *total,
        efficiency: Some(0.5),
        cpu_efficiency: Some(0.5),
        ram_efficiency: None,
        is_idle: *name == IDLE,
    });
    let bucket = |hour: i64| TrendBucket {
        started_at: hour * 3_600_000,
        cost_by_namespace: costs
            .iter()
            .map(|(n, c)| (n.to_string(), c / 2.0))
            .collect(),
    };
    let mut slots = Slots::default();
    let named = costs.iter().filter(|(name, _)| *name != IDLE);
    for (slot, (name, _)) in slots.iter_mut().zip(named) {
        *slot = Some(name.to_string());
    }
    Figures {
        allocation: Allocation {
            window: window.to_string(),
            currency: "USD".to_string(),
            total_cost: costs.iter().map(|(_, cost)| cost).sum(),
            namespaces: namespaces.collect(),
            efficiency: None,
        },
        trend: Trend {
            window: window.to_string(),
            step: "1h".to_string(),
            buckets: vec![bucket(0), bucket(1)],
        },
        slots,
        source: "OpenCost".to_string(),
        measured: true,
        fetched_at: Instant::now(),
    }
}
