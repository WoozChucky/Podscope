//! Keeps clusters that are read-only in Podscope from being changed.
//!
//! Everything goes through the client, so new features do not have to think of
//! the lock to obey it.

use std::sync::Arc;
use std::task::{Context, Poll};

use futures::future::{ready, Either, Ready};
use http::{Method, Request};
use podscope_settings::locks::locks;
use tower::{BoxError, Layer, Service};

/// The error of a change to a cluster that is read-only.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReadOnly {
    /// The user decided that.
    Locked,
    /// It cannot be read what the user decided.
    Unknown,
}

impl std::fmt::Display for ReadOnly {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The web view has no switch, so this has to say where there is one.
        let why = match self {
            Self::Locked => "The cluster is read-only in Podscope, which refused this change.",
            Self::Unknown => {
                "Podscope cannot read which clusters are read-only, so it refused this change."
            }
        };
        let how = "The lock at the bottom left of the native interface can allow changes.";
        write!(f, "{why} {how}")
    }
}

impl std::error::Error for ReadOnly {}

/// Whether the cluster with this API server may be changed right now.
pub fn check(server: &str) -> Result<(), ReadOnly> {
    let known = locks().known();
    match known.of(server).is_read_only() {
        false => Ok(()),
        true if known.is_readable() => Err(ReadOnly::Locked),
        true => Err(ReadOnly::Unknown),
    }
}

/// Whether a request can change something in the cluster.
fn is_change<B>(request: &Request<B>) -> bool {
    let uri = request.uri();
    let path: Vec<&str> = uri.path().trim_matches('/').split('/').collect();
    match *request.method() {
        // A shell can change anything, although it starts with a `GET`.
        Method::GET => {
            let is_shell = matches!(
                path[..],
                [.., "namespaces", _, "pods", _, "exec" | "attach"]
            );
            is_shell && !crate::debug::is_end(uri.query().unwrap_or_default())
        }
        Method::HEAD | Method::OPTIONS => false,
        // The question whether something is allowed.
        Method::POST
            if path.ends_with(&["authorization.k8s.io", "v1", "selfsubjectaccessreviews"]) =>
        {
            false
        }
        _ => {
            let mut options = uri.query().unwrap_or_default().split('&');
            !options.any(|option| option == "dryRun=All")
        }
    }
}

#[derive(Clone)]
pub struct LockLayer {
    server: Arc<str>,
}

impl LockLayer {
    pub fn new(server: String) -> Self {
        Self {
            server: server.into(),
        }
    }
}

impl<S> Layer<S> for LockLayer {
    type Service = LockService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        LockService {
            server: self.server.clone(),
            inner,
        }
    }
}

#[derive(Clone)]
pub struct LockService<S> {
    server: Arc<str>,
    inner: S,
}

impl<S, B> Service<Request<B>> for LockService<S>
where
    S: Service<Request<B>, Error = BoxError>,
{
    type Response = S::Response;
    type Error = BoxError;
    type Future = Either<S::Future, Ready<Result<S::Response, BoxError>>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        if is_change(&request) {
            if let Err(refusal) = check(&self.server) {
                return Either::Right(ready(Err(refusal.into())));
            }
        }
        Either::Left(self.inner.call(request))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use kube::Config;
    use podscope_settings::locks::Lock;
    use serde_json::{json, Value};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::actions::{run_action_on, Action};

    /// Does nothing, but a new action does not compile until it is in `ACTIONS`.
    fn is_in_the_list(action: Action) {
        match action {
            Action::Delete
            | Action::Restart
            | Action::Scale(_)
            | Action::Evict
            | Action::ForceDelete
            | Action::Cordon(_)
            | Action::Drain
            | Action::Suspend(_)
            | Action::RunNow
            | Action::RunAgain
            | Action::PauseRollout(_)
            | Action::RollBack
            | Action::Reconcile
            | Action::Refresh => {}
        }
    }

    const ACTIONS: [(Action, &str, &str); 15] = [
        (Action::Delete, "v1", "Pod"),
        (Action::Restart, "v1", "Pod"),
        (Action::Restart, "apps/v1", "Deployment"),
        (Action::Scale(3), "apps/v1", "Deployment"),
        (Action::Evict, "v1", "Pod"),
        (Action::ForceDelete, "v1", "Pod"),
        (Action::Cordon(true), "v1", "Node"),
        (Action::Drain, "v1", "Node"),
        (Action::Suspend(true), "batch/v1", "CronJob"),
        (Action::RunNow, "batch/v1", "CronJob"),
        (Action::RunAgain, "batch/v1", "Job"),
        (Action::PauseRollout(true), "apps/v1", "Deployment"),
        (Action::RollBack, "apps/v1", "Deployment"),
        (
            Action::Reconcile,
            "kustomize.toolkit.fluxcd.io/v1",
            "Kustomization",
        ),
        (Action::Refresh, "external-secrets.io/v1", "ExternalSecret"),
    ];

    /// What the pretend server knows at a path.
    fn answer(path: &str) -> Value {
        let kinds = |names: &[(&str, &str)]| {
            let one = |(name, kind): &(&str, &str)| {
                json!({ "name": name, "kind": kind, "namespaced": *kind != "Node", "singularName": "",
                    "verbs": ["get", "list", "patch", "update", "delete", "create"] })
            };
            let all: Vec<Value> = names.iter().map(one).collect();
            json!({ "kind": "APIResourceList", "groupVersion": path.trim_start_matches("/apis/").trim_start_matches("/api/"), "resources": all })
        };
        match path {
            "/api/v1" => kinds(&[("pods", "Pod"), ("nodes", "Node")]),
            "/apis/apps/v1" => {
                kinds(&[("deployments", "Deployment"), ("replicasets", "ReplicaSet")])
            }
            "/apis/batch/v1" => kinds(&[("jobs", "Job"), ("cronjobs", "CronJob")]),
            "/apis/kustomize.toolkit.fluxcd.io/v1" => kinds(&[("kustomizations", "Kustomization")]),
            "/apis/external-secrets.io/v1" => kinds(&[("externalsecrets", "ExternalSecret")]),
            _ if path.ends_with("/replicasets") => {
                let revision = |name: &str, number: &str| {
                    json!({
                        "metadata": { "name": name, "namespace": "shop", "uid": name,
                            "annotations": { "deployment.kubernetes.io/revision": number },
                            "ownerReferences": [{ "apiVersion": "apps/v1", "kind": "Deployment", "name": "web", "uid": "u", "controller": true }] },
                        "spec": { "selector": {}, "template": { "metadata": { "labels": { "a": "b" } }, "spec": { "containers": [{ "name": "a", "image": name }] } } },
                    })
                };
                json!({ "kind": "ReplicaSetList", "apiVersion": "apps/v1", "metadata": {},
                    "items": [revision("one", "1"), revision("two", "2")] })
            }
            "/api/v1/pods" => json!({ "kind": "PodList", "apiVersion": "v1", "metadata": {},
                "items": [{ "metadata": { "name": "on-it", "namespace": "shop", "ownerReferences": [{ "apiVersion": "v1", "kind": "Owner", "name": "o", "uid": "o", "controller": true }] }, "spec": { "containers": [] } }] }),
            // Without its kind, it can be any object.
            _ => {
                json!({ "metadata": { "name": "web", "namespace": "shop", "uid": "u", "ownerReferences": [{ "apiVersion": "v1", "kind": "Owner", "name": "o", "uid": "o", "controller": true }],
                    "annotations": { "deployment.kubernetes.io/revision": "2" } },
                "spec": { "selector": { "matchLabels": { "a": "b" } }, "template": {}, "containers": [],
                    "jobTemplate": { "spec": { "template": {} } } } })
            }
        }
    }

    /// A pretend API server, and the changes that reach it.
    async fn server() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let changes = Arc::new(Mutex::new(Vec::new()));
        let seen = changes.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut request = vec![0; 64 * 1024];
                    let length = stream.read(&mut request).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&request[..length]).to_string();
                    let line = text.lines().next().unwrap_or_default().to_string();
                    let path = line.split(' ').nth(1).unwrap_or_default();
                    let path = path.split('?').next().unwrap_or_default();
                    let body = answer(path).to_string();
                    if !line.starts_with("GET") {
                        seen.lock().unwrap().push(line);
                    }
                    let head =
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close";
                    let reply = format!("{head}\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        (address, changes)
    }

    #[tokio::test]
    async fn no_action_gets_through_to_a_read_only_cluster() {
        let (address, seen) = server().await;
        let client = crate::client_for(Config::new(address.parse().unwrap())).unwrap();
        for (action, version, kind) in ACTIONS {
            is_in_the_list(action);
            let object = json!({
                "apiVersion": version, "kind": kind,
                "metadata": { "name": "web", "namespace": "shop", "uid": "u",
                    "ownerReferences": [{ "apiVersion": "v1", "kind": "Owner", "name": "o", "uid": "o", "controller": true }],
                    "annotations": { "deployment.kubernetes.io/revision": "2" } },
                "spec": { "selector": { "matchLabels": { "a": "b" } }, "template": { "spec": {} },
                    "jobTemplate": { "spec": { "template": { "spec": {} } } } },
            });
            locks().set(&address, Lock::ReadOnly).unwrap();
            let refused = run_action_on(&client, &object, action).await;
            let refused = format!("{:#}", refused.unwrap_err());
            assert!(
                refused.contains("read-only in Podscope"),
                "{action:?}: {refused}"
            );
            assert_eq!(*seen.lock().unwrap(), [""; 0], "{action:?}");
            // It would have changed something, so this test is about the lock.
            // What becomes of it with these answers does not matter.
            locks().set(&address, Lock::OpenForNow).unwrap();
            let _ = run_action_on(&client, &object, action).await;
            assert!(
                !std::mem::take(&mut *seen.lock().unwrap()).is_empty(),
                "{action:?}"
            );
        }
    }

    fn changes(method: Method, path: &str) -> bool {
        is_change(
            &Request::builder()
                .method(method)
                .uri(path)
                .body(())
                .unwrap(),
        )
    }

    #[test]
    fn reading_is_no_change() {
        for path in [
            "/api/v1/namespaces/a/pods/b",
            "/api/v1/namespaces/a/pods/b/log?follow=true",
            "/api/v1/namespaces/a/pods/b/portforward?ports=80",
            "/api/v1/namespaces/a/services/prometheus:80/proxy/api/v1/query",
            // A pod can have this name.
            "/api/v1/namespaces/a/pods/exec",
            "/api/v1/namespaces/pods/pods/exec/log",
        ] {
            assert!(!changes(Method::GET, path), "{path}");
        }
        assert!(!changes(Method::HEAD, "/version"));
    }

    #[test]
    fn a_shell_is_a_change() {
        for path in [
            "/api/v1/namespaces/a/pods/b/exec?command=sh",
            "/api/v1/namespaces/a/pods/b/attach",
            "/k8s/clusters/c/api/v1/namespaces/a/pods/b/exec",
        ] {
            assert!(changes(Method::GET, path), "{path}");
            assert!(changes(Method::POST, path), "{path}");
        }
    }

    #[test]
    fn only_a_dry_run_and_the_question_for_permissions_can_be_written() {
        let pod = "/api/v1/namespaces/a/pods/b";
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert!(changes(method.clone(), pod));
            assert!(changes(method.clone(), &format!("{pod}?dryRun=None")));
            assert!(changes(method.clone(), &format!("{pod}?x=dryRun%3DAll")));
            assert!(!changes(
                method.clone(),
                &format!("{pod}?&dryRun=All&fieldManager=a")
            ));
        }
        let review = "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews";
        assert!(!changes(Method::POST, review));
        assert!(changes(Method::DELETE, review));
        assert!(changes(Method::from_bytes(b"CONNECT").unwrap(), pod));
    }

    #[test]
    fn a_debug_container_can_still_be_told_to_end() {
        let run = |container: Option<&str>, command: &[&str]| {
            let mut params = kube::api::AttachParams::default().stderr(false);
            params.container = container.map(String::from);
            let request = kube::core::Request::new("/api/v1/namespaces/a/pods");
            is_change(&request.exec("b", command.iter().copied(), &params).unwrap())
        };
        let end = ["touch", "/tmp/.podscope-end"];
        assert!(!run(Some("debug-abc"), &end));
        // Anything else is a program that can do what it likes.
        assert!(run(None, &end));
        assert!(run(Some("web"), &end));
        assert!(run(Some("debug-abc"), &["touch", "/tmp/a"]));
        assert!(run(
            Some("debug-abc"),
            &[&end[..], &["/etc/passwd"]].concat()
        ));
        assert!(run(Some("debug-abc"), &["/bin/sh"]));
    }
}
