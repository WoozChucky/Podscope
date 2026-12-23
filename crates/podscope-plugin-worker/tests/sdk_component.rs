//! Opt-in end-to-end test of a component compiled from the Rust guest SDK.

use std::path::Path;

use podscope_plugin_api::{parse_manifest, UiComponent};
use semver::Version;

#[test]
#[ignore = "requires PODSCOPE_EXAMPLE_COMPONENT pointing to the componentized SDK example"]
fn sdk_example_manifest_and_component_render() {
    let path =
        std::env::var_os("PODSCOPE_EXAMPLE_COMPONENT").expect("set PODSCOPE_EXAMPLE_COMPONENT");
    let bytes = std::fs::read(path).expect("read SDK example component");
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/hello/manifest.json");
    let manifest = std::fs::read(manifest).expect("read SDK example manifest");
    let manifest = parse_manifest(&manifest, &Version::new(0, 1, 0)).unwrap();
    assert!(manifest.permissions.is_empty());
    let document = podscope_plugin_worker::render_component(&bytes).unwrap();
    assert!(
        matches!(&document.components[0], UiComponent::Text { text } if text == "Hello from a Podscope plugin.")
    );
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "requires PODSCOPE_EXAMPLE_COMPONENT pointing to the componentized SDK example"]
async fn sdk_example_renders_in_a_supervised_worker_process() {
    use podscope_plugin_host::{worker::render_in_worker, PluginSession};
    use std::time::Duration;

    let path =
        std::env::var_os("PODSCOPE_EXAMPLE_COMPONENT").expect("set PODSCOPE_EXAMPLE_COMPONENT");
    let bytes = std::fs::read(path).expect("read SDK example component");
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/hello/manifest.json");
    let manifest = std::fs::read(manifest).expect("read SDK example manifest");
    let version = Version::new(0, 1, 0);
    let manifest = parse_manifest(&manifest, &version).unwrap();
    let session =
        PluginSession::after_user_approval(&manifest, &version, "test-connection", vec![]).unwrap();
    let worker = Path::new(env!("CARGO_BIN_EXE_podscope-plugin-worker"));
    let document = render_in_worker(worker, &session, &bytes, Duration::from_secs(30))
        .await
        .unwrap();
    assert!(
        matches!(&document.components[0], UiComponent::Text { text } if text == "Hello from a Podscope plugin.")
    );
}
