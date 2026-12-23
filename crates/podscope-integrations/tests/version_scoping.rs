//! Offline mock-API verification of per-connection Flux/ESO version fallback.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use http::{Request, Response, StatusCode};
use kube::client::Body;
use kube::Client;
use podscope_integrations::{eso, flux, VersionCache};
use tower::service_fn;

type Requests = Arc<Mutex<Vec<String>>>;

fn mock_client(served_version: &'static str) -> (Client, Requests) {
    let requests = Requests::default();
    let seen = requests.clone();
    let service = service_fn(move |request: Request<Body>| {
        let path = request.uri().path().to_owned();
        seen.lock().unwrap().push(path.clone());
        async move {
            let served = path.split('/').any(|part| part == served_version);
            let (status, body) = if served {
                (
                    StatusCode::OK,
                    r#"{"apiVersion":"v1","kind":"List","metadata":{},"items":[]}"#,
                )
            } else {
                (
                    StatusCode::NOT_FOUND,
                    r#"{"apiVersion":"v1","kind":"Status","status":"Failure","reason":"NotFound","message":"not found","code":404}"#,
                )
            };
            Ok::<_, Infallible>(
                Response::builder()
                    .status(status)
                    .header("content-type", "application/json")
                    .body(Body::from(body.as_bytes().to_vec()))
                    .unwrap(),
            )
        }
    });
    (Client::new(service, "default"), requests)
}

#[tokio::test]
async fn rbac_denials_do_not_trigger_fallback_to_other_versions() {
    let requests = Requests::default();
    let seen = requests.clone();
    let service = service_fn(move |request: Request<Body>| {
        seen.lock().unwrap().push(request.uri().path().to_owned());
        async move {
            let body = r#"{"apiVersion":"v1","kind":"Status","status":"Failure","reason":"Forbidden","message":"forbidden","code":403}"#;
            Ok::<_, Infallible>(
                Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .header("content-type", "application/json")
                    .body(Body::from(body.as_bytes().to_vec()))
                    .unwrap(),
            )
        }
    });
    let client = Client::new(service, "default");
    let versions = VersionCache::default();
    assert!(
        flux::list(&client, &versions, flux::FluxKind::Kustomization)
            .await
            .is_err()
    );
    assert!(eso::list(&client, &versions, eso::EsoKind::ExternalSecret)
        .await
        .is_err());
    assert_eq!(
        requests.lock().unwrap().len(),
        2,
        "each denial ends its own request immediately"
    );
}

#[tokio::test]
async fn flux_versions_are_cached_per_connection_and_reused_on_poll() {
    let (older, older_requests) = mock_client("v1beta2");
    let (newer, newer_requests) = mock_client("v1");
    let older_cache = VersionCache::default();
    let newer_cache = VersionCache::default();
    flux::list(&older, &older_cache, flux::FluxKind::Kustomization)
        .await
        .unwrap();
    flux::list(&newer, &newer_cache, flux::FluxKind::Kustomization)
        .await
        .unwrap();
    flux::list(&older, &older_cache, flux::FluxKind::Kustomization)
        .await
        .unwrap();
    let older = older_requests.lock().unwrap();
    let newer = newer_requests.lock().unwrap();
    assert_eq!(
        older.len(),
        3,
        "first poll falls back, next uses its own cached version"
    );
    assert!(
        older[0].contains("/v1/")
            && older[1].contains("/v1beta2/")
            && older[2].contains("/v1beta2/")
    );
    assert_eq!(
        newer.len(),
        1,
        "another cluster must not inherit the cached version"
    );
    assert!(newer[0].contains("/v1/"));
}

#[tokio::test]
async fn eso_versions_are_cached_per_connection_and_reused_on_poll() {
    let (older, older_requests) = mock_client("v1beta1");
    let (newer, newer_requests) = mock_client("v1");
    let older_cache = VersionCache::default();
    let newer_cache = VersionCache::default();
    eso::list(&older, &older_cache, eso::EsoKind::ExternalSecret)
        .await
        .unwrap();
    eso::list(&newer, &newer_cache, eso::EsoKind::ExternalSecret)
        .await
        .unwrap();
    eso::list(&older, &older_cache, eso::EsoKind::ExternalSecret)
        .await
        .unwrap();
    let older = older_requests.lock().unwrap();
    let newer = newer_requests.lock().unwrap();
    assert_eq!(older.len(), 3);
    assert!(
        older[0].contains("/v1/")
            && older[1].contains("/v1beta1/")
            && older[2].contains("/v1beta1/")
    );
    assert_eq!(newer.len(), 1);
    assert!(newer[0].contains("/v1/"));
}
