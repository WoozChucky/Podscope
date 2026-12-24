//! What tests of several modules need.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use kube::{Client, Config};
use podscope_integrations::helm::Release;
use serde_json::json;

use crate::k8s::{ClusterConn, ContextInfo};
use crate::rows::RowView;

/// A connection to a cluster that never answers, so that no result comes
/// between the steps of a test.
pub fn conn() -> ClusterConn {
    static SILENT: OnceLock<TcpListener> = OnceLock::new();
    let silent = SILENT.get_or_init(|| TcpListener::bind("127.0.0.1:0").unwrap());
    conn_to(&format!("http://{}", silent.local_addr().unwrap()))
}

/// A connection to a server that a test brings along. From then on, the helm
/// CLI is not used.
pub fn conn_to(server: &str) -> ClusterConn {
    podscope_integrations::helm_cli::pretend();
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

/// A release at its first revision.
pub fn release(namespace: &str, name: &str) -> Release {
    Release {
        namespace: namespace.into(),
        storage_namespace: namespace.into(),
        name: name.into(),
        revision: 1,
        status: "deployed".into(),
        chart: "web".into(),
        chart_version: "1.0.0".into(),
        app_version: String::new(),
        updated: String::new(),
        description: String::new(),
        manifest: String::new(),
    }
}
