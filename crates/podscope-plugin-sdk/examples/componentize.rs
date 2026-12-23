//! Convert a wit-bindgen core module into an experimental component.
//!
//! Usage: cargo run -p podscope-plugin-sdk --example componentize -- INPUT.wasm OUTPUT.wasm

use std::io::Write;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use wit_component::ComponentEncoder;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let input = args
        .next()
        .map(PathBuf::from)
        .context("missing input .wasm path")?;
    let output = args
        .next()
        .map(PathBuf::from)
        .context("missing output .wasm path")?;
    if args.next().is_some() {
        bail!("expected exactly an input and output .wasm path");
    }
    if input == output {
        bail!("input and output paths must differ");
    }
    let module = std::fs::read(&input).context("reading core WebAssembly module")?;
    let mut encoder = ComponentEncoder::default();
    encoder.module(&module)?.validate(true);
    let component = encoder.encode().context("encoding WebAssembly component")?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .context("creating output; refusing to overwrite an existing file")?;
    file.write_all(&component)
        .context("writing WebAssembly component")?;
    Ok(())
}
