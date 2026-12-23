//! Offline mock-API verification of the External Secrets dashboard: which
//! requests it makes, and what it shows when some of them fail.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use http::{Request, Response};
use kube::client::Body;
use kube::Client;
use podscope_integrations::eso::dashboard::{snapshot, Dashboard, Snapshot};
use podscope_integrations::eso::{self, EsoKind, ListProblem};
use podscope_integrations::VersionCache;
use serde_json::{json, Value};
use tower::service_fn;

type Requests = Arc<Mutex<Vec<String>>>;

/// A cluster that answers for each resource, by the last part of the path,
/// with its items or an error status.
fn cluster(answer: fn(&str) -> Result<Value, u16>) -> (Client, Requests) {
    let requests = Requests::default();
    let seen = requests.clone();
    let service = service_fn(move |request: Request<Body>| {
        let path = request.uri().path().to_owned();
        seen.lock().unwrap().push(path.clone());
        async move {
            let (code, body) = match answer(path.rsplit('/').next().unwrap()) {
                Ok(items) => (
                    200,
                    json!({"apiVersion": "v1", "kind": "List", "metadata": {}, "items": items}),
                ),
                Err(code) => (
                    code,
                    json!({"apiVersion": "v1", "kind": "Status", "metadata": {}, "status": "Failure",
                           "reason": "", "message": "refused", "code": code}),
                ),
            };
            Ok::<_, Infallible>(
                Response::builder()
                    .status(code)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string().into_bytes()))
                    .unwrap(),
            )
        }
    });
    (Client::new(service, "default"), requests)
}

fn healthy(resource: &str) -> Result<Value, u16> {
    Ok(match resource {
        "externalsecrets" => json!([{
            "apiVersion": "external-secrets.io/v1",
            "kind": "ExternalSecret",
            "metadata": {"name": "db", "namespace": "shop"},
            "spec": {"refreshInterval": "0s", "secretStoreRef": {"kind": "SecretStore", "name": "vault"}},
            "status": {
                "conditions": [{"type": "Ready", "status": "True", "reason": "SecretSynced",
                                "message": "secret synced"}],
                "refreshTime": "2026-12-23T08:00:00Z"
            }
        }]),
        "pods" => json!([{
            "metadata": {"name": "api", "namespace": "shop"},
            "spec": {"containers": [], "imagePullSecrets": [{"name": "db"}]}
        }]),
        "events" => json!([{
            "metadata": {"name": "db.1", "namespace": "shop"},
            "type": "Normal", "reason": "Created", "message": "secret created", "count": 1,
            "involvedObject": {"apiVersion": "external-secrets.io/v1", "kind": "ExternalSecret",
                               "namespace": "shop", "name": "db"}
        }]),
        _ => json!([]),
    })
}

async fn figures(client: &Client) -> Dashboard {
    match snapshot(client, &VersionCache::default()).await {
        Snapshot::Figures(dashboard) => dashboard,
        other => panic!("no figures: {other:?}"),
    }
}

#[tokio::test]
async fn figures_are_shown_without_requesting_secrets() {
    let (client, requests) = cluster(healthy);
    let dashboard = figures(&client).await;
    assert_eq!(dashboard.managed_secrets.unwrap()[0].used, Some(true));
    assert_eq!(dashboard.activity.unwrap().len(), 1);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 6, "{requests:?}");
    assert!(
        requests.iter().all(|path| !path.ends_with("/secrets")),
        "{requests:?}"
    );
}

#[tokio::test]
async fn denied_events_and_pods_leave_the_rest_intact() {
    let (client, _) = cluster(|resource| match resource {
        "events" | "pods" => Err(403),
        other => healthy(other),
    });
    let dashboard = figures(&client).await;
    assert_eq!(dashboard.incomplete, None);
    assert_eq!(dashboard.managed_secrets.unwrap()[0].used, None);
    assert!(dashboard.pods_problem.unwrap().contains("pods"));
    assert!(dashboard.activity.unwrap_err().contains("events"));
}

#[tokio::test]
async fn missing_denied_and_empty_clusters_are_told_apart() {
    for (answer, expected) in [
        (
            (|_| Err(404)) as fn(&str) -> Result<Value, u16>,
            Snapshot::NotInstalled,
        ),
        (|_| Err(403), Snapshot::NotAllowed),
        (|_| Ok(json!([])), Snapshot::Empty),
    ] {
        let (client, requests) = cluster(answer);
        assert_eq!(snapshot(&client, &VersionCache::default()).await, expected);
        // Pods and events are large lists that these states do not need.
        assert!(!requests
            .lock()
            .unwrap()
            .iter()
            .any(|path| path.ends_with("/pods") || path.ends_with("/events")));
    }
    let (client, _) = cluster(|_| Err(500));
    assert!(matches!(
        snapshot(&client, &VersionCache::default()).await,
        Snapshot::Unreachable(_)
    ));
}

#[tokio::test]
async fn one_denied_kind_is_reported_next_to_the_others() {
    let (client, _) = cluster(|resource| match resource {
        "clustersecretstores" => Err(403),
        "clusterexternalsecrets" => Err(404),
        other => healthy(other),
    });
    let dashboard = figures(&client).await;
    assert_eq!(
        dashboard.incomplete.as_deref(),
        Some("Not allowed to list ClusterSecretStore in all namespaces")
    );
    let problems: Vec<_> = dashboard
        .figures
        .into_iter()
        .map(|figure| figure.counts.err())
        .collect();
    assert_eq!(
        problems,
        [
            None,
            None,
            Some(ListProblem::NotAllowed),
            Some(ListProblem::NotInstalled)
        ]
    );
}

#[tokio::test]
async fn stores_of_older_releases_are_listed_with_their_version() {
    let service = service_fn(|request: Request<Body>| async move {
        let (code, body) = if request.uri().path().contains("/v1beta1/") {
            let items = json!([{"metadata": {"name": "vault", "namespace": "shop"}}]);
            (
                200,
                json!({"apiVersion": "v1", "kind": "List", "metadata": {}, "items": items}),
            )
        } else {
            (
                404,
                json!({"apiVersion": "v1", "kind": "Status", "metadata": {}, "status": "Failure",
                           "reason": "NotFound", "message": "not found", "code": 404}),
            )
        };
        Ok::<_, Infallible>(
            Response::builder()
                .status(code)
                .body(Body::from(body.to_string().into_bytes()))
                .unwrap(),
        )
    });
    let client = Client::new(service, "default");
    let stores = eso::list(&client, &VersionCache::default(), EsoKind::SecretStore)
        .await
        .unwrap();
    let types = stores[0].types.as_ref().unwrap();
    assert_eq!(types.api_version, "external-secrets.io/v1beta1");
    assert_eq!(types.kind, "SecretStore");
}
