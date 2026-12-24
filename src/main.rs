#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(test)]
mod architecture_tests;

use podscope_tools::mcp_server;

fn main() {
    // kube's rustls stack does not enable a crypto provider via crate
    // features; install `ring` explicitly so TLS works deterministically.
    // (ring is kube's own default backend; the post-quantum deprecation
    // notice is acceptable for connecting to k8s API servers.)
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    if std::env::args()
        .skip(1)
        .any(|arg| arg == "mcp-server" || arg == "--mcp-server")
    {
        if let Err(error) = mcp_server::run_stdio(env!("CARGO_PKG_VERSION")) {
            eprintln!("Podscope MCP server failed: {error:#}");
            std::process::exit(1);
        }
        return;
    }

    podscope_ui_dioxus::run();
}
