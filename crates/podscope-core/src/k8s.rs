//! Desktop connection session: Kubernetes services plus a per-session view cache.

use std::sync::Arc;

use anyhow::Result;
use kube::Client;
use podscope_kube::access::Access;
use podscope_settings::locks::locks;

pub use podscope_kube::{
    file_current_context, remove_context_from_kubeconfig, ContextInfo, Contexts, Problem,
};

/// Desktop session for one connection. Clones share a cache; reconnecting
/// creates a new cache and therefore a distinct session even for the same URL.
#[derive(Clone)]
pub struct ClusterConn {
    pub client: Client,
    /// The context this session was opened with.
    pub context: Arc<ContextInfo>,
    pub server: String,
    /// Kubernetes version, unless the API server did not tell.
    pub version: Option<String>,
    pub cache: crate::view_cache::ViewCache,
    pub discovery: podscope_kube::discovery::DiscoveryCache,
    pub integration_versions: podscope_integrations::VersionCache,
    /// What the user may do there.
    pub access: Access,
}

impl ClusterConn {
    /// Whether Podscope keeps the cluster from being changed. For drawing: a
    /// change is checked again when it is made.
    pub fn is_read_only(&self) -> bool {
        locks().drawn(&self.server).is_read_only()
    }

    /// The context with the server that this is connected to. The one that was
    /// listed can be older.
    pub fn connected_context(&self) -> Arc<ContextInfo> {
        Arc::new(ContextInfo {
            server: Some(self.server.clone()),
            ..ContextInfo::clone(&self.context)
        })
    }
}

impl PartialEq for ClusterConn {
    fn eq(&self, other: &Self) -> bool {
        self.server == other.server && self.cache.same_instance(&other.cache)
    }
}

pub fn load_contexts() -> Contexts {
    podscope_kube::load_contexts(&crate::settings::load_additional_kubeconfigs())
}

pub async fn connect(context: &ContextInfo) -> Result<ClusterConn> {
    let (connection, version) = podscope_kube::connect(context).await?;
    Ok(ClusterConn {
        client: connection.client,
        context: Arc::new(context.clone()),
        server: connection.server,
        version,
        cache: crate::view_cache::ViewCache::default(),
        discovery: podscope_kube::discovery::DiscoveryCache::default(),
        integration_versions: podscope_integrations::VersionCache::default(),
        access: Access::default(),
    })
}
