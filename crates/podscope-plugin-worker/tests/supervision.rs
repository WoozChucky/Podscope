use std::path::Path;
use std::time::Duration;

use podscope_plugin_api::{parse_manifest, Manifest};
use podscope_plugin_host::worker::{render_in_worker, WorkerError};
use podscope_plugin_host::PluginSession;
use semver::Version;
use serde_json::json;

fn session() -> PluginSession {
    let value = json!({
        "id":"example.viewer", "publisher":"example", "name":"Viewer",
        "description":"Read-only view", "version":"1.0.0",
        "api":{"min":"0.1.0", "max":"0.1.0"},
        "permissions":[], "contributions":[]
    });
    let version = Version::new(0, 1, 0);
    let manifest: Manifest =
        parse_manifest(&serde_json::to_vec(&value).unwrap(), &version).unwrap();
    PluginSession::after_user_approval(&manifest, &version, "test-connection", vec![]).unwrap()
}

fn component() -> Vec<u8> {
    wat::parse_str(
        r#"(component
        (core module $m
            (memory (export "memory") 1)
            (data (i32.const 16) "{\"components\":[]}")
            (data (i32.const 0) "\10\00\00\00\11\00\00\00")
            (func (export "render") (result i32) i32.const 0))
        (core instance $i (instantiate $m))
        (func (export "render") (result string)
            (canon lift (core func $i "render") (memory (core memory $i "memory")))))"#,
    )
    .unwrap()
}

fn worker() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_podscope-plugin-worker"))
}

#[cfg(not(windows))]
#[tokio::test]
async fn unsupported_platform_fails_closed() {
    let result = render_in_worker(worker(), &session(), &component(), Duration::from_secs(5)).await;
    assert_eq!(result.err(), Some(WorkerError::ResourceLimitsUnavailable));
}

#[cfg(windows)]
#[tokio::test]
async fn parent_runs_worker_and_validates_the_response() {
    let result = render_in_worker(worker(), &session(), &component(), Duration::from_secs(10))
        .await
        .unwrap();
    assert!(result.components.is_empty());
}

#[tokio::test]
async fn invalid_input_and_revocation_are_rejected_without_launching() {
    let session = session();
    assert_eq!(
        render_in_worker(
            Path::new("relative-worker"),
            &session,
            &component(),
            Duration::from_secs(1)
        )
        .await
        .err(),
        Some(WorkerError::InvalidInput)
    );
    assert_eq!(
        render_in_worker(worker(), &session, &[], Duration::from_secs(1))
            .await
            .err(),
        Some(WorkerError::InvalidInput)
    );
    session.revoke();
    assert_eq!(
        render_in_worker(worker(), &session, &component(), Duration::from_secs(1))
            .await
            .err(),
        Some(WorkerError::Revoked)
    );
}

#[cfg(windows)]
#[tokio::test]
async fn a_short_deadline_stops_the_worker() {
    let result =
        render_in_worker(worker(), &session(), &component(), Duration::from_nanos(1)).await;
    assert_eq!(result.err(), Some(WorkerError::TimedOut));
}

#[cfg(all(windows, feature = "test-fixtures"))]
#[tokio::test]
async fn revocation_terminates_an_inflight_hung_worker() {
    let session = session();
    let task_session = session.clone();
    let worker = Path::new(env!("CARGO_BIN_EXE_podscope-test-hanging-worker")).to_path_buf();
    let task = tokio::spawn(async move {
        render_in_worker(&worker, &task_session, b"fixture", Duration::from_secs(30)).await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    session.revoke();
    let result = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.err(), Some(WorkerError::Revoked));
}

#[cfg(all(windows, feature = "test-fixtures"))]
#[tokio::test]
async fn oversized_worker_frame_is_rejected_without_waiting_for_worker_exit() {
    let worker = Path::new(env!("CARGO_BIN_EXE_podscope-test-oversized-worker"));
    let result = render_in_worker(worker, &session(), b"fixture", Duration::from_secs(5)).await;
    assert_eq!(result.err(), Some(WorkerError::Protocol));
}

#[cfg(all(windows, feature = "test-fixtures"))]
#[tokio::test]
async fn a_crashing_worker_is_reported_without_crashing_the_parent() {
    let worker = Path::new(env!("CARGO_BIN_EXE_podscope-test-crashing-worker"));
    let error = render_in_worker(worker, &session(), b"fixture", Duration::from_secs(5))
        .await
        .err();
    assert!(matches!(
        error,
        Some(WorkerError::Protocol | WorkerError::WorkerFailed)
    ));
}

#[cfg(all(windows, feature = "test-fixtures"))]
#[tokio::test]
async fn worker_does_not_inherit_the_parents_environment() {
    use podscope_plugin_api::UiComponent;
    std::env::set_var("PODSCOPE_TEST_LEAK", "sensitive");
    let worker = Path::new(env!("CARGO_BIN_EXE_podscope-test-environment-worker"));
    let result = render_in_worker(worker, &session(), b"fixture", Duration::from_secs(5)).await;
    std::env::remove_var("PODSCOPE_TEST_LEAK");
    let document = result.unwrap();
    assert!(matches!(&document.components[0], UiComponent::Text { text } if text == "cleared"));
}

#[cfg(windows)]
#[tokio::test]
async fn malformed_component_returns_a_generic_worker_failure() {
    let result = render_in_worker(worker(), &session(), b"not-wasm", Duration::from_secs(10)).await;
    assert_eq!(result.err(), Some(WorkerError::WorkerFailed));
}
