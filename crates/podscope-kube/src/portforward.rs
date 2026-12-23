//! Port-forward management.
//!
//! Binds a local TCP port on 127.0.0.1 and tunnels every accepted connection
//! to a pod port. Each connection gets its own port-forward stream (kube's
//! `Api::portforward`, which is pod-only), bridged with `copy_bidirectional`,
//! so multiple concurrent connections all work.
//!
//! Forwards are registered globally and run as detached tokio tasks, so they
//! outlive the page that started them; `stop` aborts the listener task, which
//! closes the local port.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};
use k8s_openapi::api::core::v1::Pod;
use kube::{Api, Client};
use tokio::net::{TcpListener, TcpStream};

/// Cloneable, UI-friendly view of a running forward.
#[derive(Clone, PartialEq)]
pub struct ForwardInfo {
    pub id: u64,
    /// Name of the context the pod belongs to.
    pub cluster: String,
    pub namespace: String,
    pub pod: String,
    pub local_port: u16,
    pub pod_port: u16,
}

/// What the "add" form collects.
#[derive(Clone, PartialEq)]
pub struct ForwardRequest {
    pub namespace: String,
    pub pod: String,
    pub local_port: u16,
    pub pod_port: u16,
}

struct Registered {
    info: ForwardInfo,
    /// Handle to the accept-loop task; aborting it closes the local port.
    handle: tokio::task::JoinHandle<()>,
}

static REGISTRY: OnceLock<Mutex<Vec<Registered>>> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn registry() -> &'static Mutex<Vec<Registered>> {
    REGISTRY.get_or_init(Default::default)
}

/// Snapshot of the currently active forwards (for the UI).
pub fn list() -> Vec<ForwardInfo> {
    registry()
        .lock()
        .map(|r| r.iter().map(|x| x.info.clone()).collect())
        .unwrap_or_default()
}

/// Stop and unregister the forward with `id`.
pub fn stop(id: u64) {
    if let Ok(mut r) = registry().lock() {
        if let Some(pos) = r.iter().position(|x| x.info.id == id) {
            r.remove(pos).handle.abort();
        }
    }
}

/// Start forwarding `127.0.0.1:local_port` to `namespace/pod:pod_port`.
///
/// Binds the listener and validates the pod up front, so bad input is reported
/// to the caller immediately. The accept loop runs as a detached tokio task
/// and survives page navigation.
pub async fn start(
    client: &Client,
    cluster: &str,
    namespace: &str,
    pod: &str,
    local_port: u16,
    pod_port: u16,
) -> Result<ForwardInfo> {
    let listener = TcpListener::bind(("127.0.0.1", local_port))
        .await
        .with_context(|| format!("cannot bind 127.0.0.1:{local_port} (already in use?)"))?;
    let bound_port = listener.local_addr()?.port();

    // Fail fast with a clear message if the pod doesn't exist.
    let pods: Api<Pod> = Api::namespaced(client.clone(), namespace);
    pods.get(pod)
        .await
        .with_context(|| format!("pod {namespace}/{pod} not found"))?;

    let info = ForwardInfo {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        cluster: cluster.to_string(),
        namespace: namespace.to_string(),
        pod: pod.to_string(),
        local_port: bound_port,
        pod_port,
    };
    let handle = tokio::spawn(accept_loop(
        client.clone(),
        namespace.to_string(),
        pod.to_string(),
        pod_port,
        listener,
    ));
    registry().lock().unwrap().push(Registered {
        info: info.clone(),
        handle,
    });
    Ok(info)
}

/// Accept loop: each connection is bridged to the pod in its own task.
async fn accept_loop(
    client: Client,
    namespace: String,
    pod: String,
    pod_port: u16,
    listener: TcpListener,
) {
    loop {
        match listener.accept().await {
            Ok((conn, _peer)) => {
                let client = client.clone();
                let namespace = namespace.clone();
                let pod = pod.clone();
                tokio::spawn(async move {
                    if let Err(e) =
                        forward_connection(&client, &namespace, &pod, pod_port, conn).await
                    {
                        eprintln!("port-forward {namespace}/{pod}:{pod_port}: {e:#}");
                    }
                });
            }
            Err(e) => {
                eprintln!("port-forward accept error: {e}");
                // Back off briefly so a persistently failing listener can't
                // spin the runtime.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Bridge one TCP connection to the pod via a dedicated port-forward stream.
async fn forward_connection(
    client: &Client,
    namespace: &str,
    pod: &str,
    pod_port: u16,
    mut conn: TcpStream,
) -> Result<()> {
    let pods: Api<Pod> = Api::namespaced(client.clone(), namespace);
    let mut forwarder = pods.portforward(pod, &[pod_port]).await?;
    let mut upstream = forwarder
        .take_stream(pod_port)
        .context("port-forward stream unavailable")?;
    tokio::io::copy_bidirectional(&mut conn, &mut upstream).await?;
    // Best-effort teardown; don't let a slow close hang the task.
    let _ = tokio::time::timeout(Duration::from_secs(5), forwarder.join()).await;
    Ok(())
}
