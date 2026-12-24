//! What tests of several modules need.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use kube::{Client, Config};
use serde_json::json;

use crate::k8s::{ClusterConn, ContextInfo};
use crate::rows::RowView;

/// It takes connections and says nothing, so that no answer comes in between.
static SILENT: LazyLock<TcpListener> = LazyLock::new(|| TcpListener::bind("127.0.0.1:0").unwrap());

/// A connection to a cluster that never answers.
pub fn conn() -> ClusterConn {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = format!("http://{}", SILENT.local_addr().unwrap());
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
        server,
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
