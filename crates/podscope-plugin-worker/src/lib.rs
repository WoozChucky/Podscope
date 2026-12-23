//! Experimental one-shot WebAssembly component execution.
//!
//! This worker has no WASI linker or host imports. It is not integrated into
//! the desktop and is not approved to run untrusted plugins in production.
//! A parent must impose an independent wall-clock/process limit, authenticate
//! IPC, strip inherited environment and cancel on revocation. Compilation and
//! native runtime resource usage are not bounded solely by guest fuel.

use std::io::{Read, Write};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::json;
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};

use podscope_plugin_api::{MAX_COMPONENT_BYTES, MAX_WORKER_RESPONSE_BYTES};

const MAX_MEMORY_BYTES: usize = 16 * 1024 * 1024;
const FUEL: u64 = 10_000_000;

/// Instantiate a no-import component exporting `render: func() -> string`.
/// The result must be a validated declarative UI JSON document. This contract
/// is experimental and may change before the public plugin API is stabilized.
pub fn render_component(bytes: &[u8]) -> Result<podscope_plugin_api::UiDocument> {
    if bytes.is_empty() || bytes.len() > MAX_COMPONENT_BYTES {
        bail!("Invalid component size.");
    }
    let mut config = Config::new();
    config.consume_fuel(true);
    let engine =
        Engine::new(&config).map_err(|error| anyhow!("creating component engine: {error:#}"))?;
    let component = Component::new(&engine, bytes)
        .map_err(|error| anyhow!("compiling component: {error:#}"))?;
    // Do not link WASI, filesystem, sockets, environment or host functions.
    let linker: Linker<StoreLimits> = Linker::new(&engine);
    let limits = StoreLimitsBuilder::new()
        .memory_size(MAX_MEMORY_BYTES)
        .memories(2)
        .tables(8)
        .table_elements(10_000)
        .instances(32)
        .build();
    let mut store = Store::new(&engine, limits);
    store.limiter(|limits| limits);
    store.set_fuel(FUEL)?;
    let instance = linker
        .instantiate(&mut store, &component)
        .map_err(|error| anyhow!("instantiating component: {error:#}"))?;
    let render = instance
        .get_typed_func::<(), (String,)>(&mut store, "render")
        .map_err(|error| anyhow!("component must export render: func() -> string: {error:#}"))?;
    let (rendered,) = render
        .call(&mut store, ())
        .map_err(|error| anyhow!("rendering component: {error:#}"))?;
    podscope_plugin_api::parse_ui(rendered.as_bytes()).map_err(|error| anyhow!(error))
}

/// Binary protocol: a four-byte big-endian size followed by exactly one
/// component. Response is one size-prefixed JSON object; stdout carries no
/// diagnostics. The parent must enforce its own deadline and frame limits.
pub fn run_once(mut input: impl Read, mut output: impl Write) -> Result<()> {
    let mut header = [0u8; 4];
    input
        .read_exact(&mut header)
        .context("reading request header")?;
    let size = u32::from_be_bytes(header) as usize;
    if size == 0 || size > MAX_COMPONENT_BYTES {
        bail!("Invalid request size.");
    }
    let mut component = vec![0u8; size];
    input
        .read_exact(&mut component)
        .context("reading request body")?;
    let response = match render_component(&component) {
        Ok(document) => json!({"ok": true, "document": document}),
        Err(_) => json!({"ok": false, "error": "Component could not be rendered."}),
    };
    let body = serde_json::to_vec(&response)?;
    if body.len() > MAX_WORKER_RESPONSE_BYTES {
        bail!("Response exceeds limit.");
    }
    output.write_all(&(body.len() as u32).to_be_bytes())?;
    output.write_all(&body)?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn component(body: &str) -> Vec<u8> {
        wat::parse_str(body).unwrap()
    }

    const GOOD: &str = r#"(component
        (core module $m
            (memory (export "memory") 1)
            (data (i32.const 16) "{\"components\":[]}")
            (data (i32.const 0) "\10\00\00\00\11\00\00\00")
            (func (export "render") (result i32) i32.const 0))
        (core instance $i (instantiate $m))
        (func (export "render") (result string)
            (canon lift (core func $i "render") (memory (core memory $i "memory")))))"#;

    #[test]
    fn renders_a_valid_declarative_document() {
        let document = render_component(&component(GOOD)).unwrap();
        assert!(document.components.is_empty());
    }

    #[test]
    fn rejects_guest_imports_and_excessive_initial_memory() {
        let with_import = GOOD.replacen(
            "(core module $m",
            "(import \"host-io\" (func)) (core module $m",
            1,
        );
        assert!(render_component(&component(&with_import)).is_err());
        let too_much_memory = GOOD.replace(
            "(memory (export \"memory\") 1)",
            "(memory (export \"memory\") 257)",
        );
        assert!(render_component(&component(&too_much_memory)).is_err());
    }

    #[test]
    fn rejects_invalid_declarative_output() {
        let invalid = GOOD.replace(r#"{\"components\":[]}"#, "not-valid-json!!!");
        assert!(render_component(&component(&invalid)).is_err());
    }

    #[test]
    fn fuel_stops_a_guest_loop() {
        let wasm = component(
            r#"(component
            (core module $m
                (memory (export "memory") 1)
                (func (export "render") (result i32)
                    (loop $forever (br $forever)) i32.const 0))
            (core instance $i (instantiate $m))
            (func (export "render") (result string)
                (canon lift (core func $i "render") (memory (core memory $i "memory")))))"#,
        );
        assert!(render_component(&wasm).is_err());
    }

    #[test]
    fn rejects_bad_frames_before_allocating_the_claimed_length() {
        let mut output = Vec::new();
        assert!(run_once(u32::MAX.to_be_bytes().as_slice(), &mut output).is_err());
        assert!(output.is_empty());
        assert!(render_component(&[]).is_err());
    }

    #[test]
    fn returns_a_framed_response_without_guest_diagnostics() {
        let wasm = component(GOOD);
        let mut request = (wasm.len() as u32).to_be_bytes().to_vec();
        request.extend_from_slice(&wasm);
        let mut response = Vec::new();
        run_once(request.as_slice(), &mut response).unwrap();
        let length = u32::from_be_bytes(response[..4].try_into().unwrap()) as usize;
        assert_eq!(length, response.len() - 4);
        let json: serde_json::Value = serde_json::from_slice(&response[4..]).unwrap();
        assert_eq!(json["ok"], true);
        assert_eq!(json["document"]["components"], json!([]));
    }
}
