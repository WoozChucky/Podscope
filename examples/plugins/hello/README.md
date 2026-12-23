# Experimental hello plugin

This example demonstrates the draft Rust SDK and declarative UI only. Plugin installation and execution are **not enabled in the Podscope desktop**, and the interface may change. It requests no permissions and has no cluster or network access.

The initial worker links no WASI imports. Build a no-WASI core module and wrap it as a component from the repository root:

```powershell
rustup target add wasm32-unknown-unknown
cargo build -p podscope-example-hello-plugin --target wasm32-unknown-unknown --release
cargo run -p podscope-plugin-sdk --example componentize -- target/wasm32-unknown-unknown/release/podscope_example_hello_plugin.wasm target/wasm32-unknown-unknown/release/hello-component.wasm
```

The helper refuses to overwrite an existing output file; choose another output path on repeated runs. A release build is used because debug builds can exceed the worker's component-size limit. The current SDK macro expects the dependency name `podscope-plugin-sdk` without a Cargo rename.

To run the worker's opt-in compatibility tests on Windows:

```powershell
$env:PODSCOPE_EXAMPLE_COMPONENT = (Resolve-Path 'target/wasm32-unknown-unknown/release/hello-component.wasm').Path
cargo test -p podscope-plugin-worker --test sdk_component -- --ignored
```

The manifest is a draft package descriptor, not a way to install the plugin. Third-party plugins will require the planned approval, identity and sandbox controls before they can be enabled.
