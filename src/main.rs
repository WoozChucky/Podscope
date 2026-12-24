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

    match argument("--interface").as_deref() {
        None | Some("web") => podscope_ui_dioxus::run(argument("--page")),
        #[cfg(feature = "gpui")]
        Some("native") => podscope_ui_gpui::run(argument("--page")),
        #[cfg(not(feature = "gpui"))]
        Some("native") => refuse("This build of Podscope has no native interface."),
        Some(other) => refuse(&format!(
            "There is no interface \"{other}\". Use \"web\" or \"native\"."
        )),
    }
}

/// What follows an option on the command line.
fn argument(option: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    args.find(|arg| arg == option)?;
    Some(args.next().unwrap_or_default())
}

/// Says why Podscope does not start. A release build has no console to say it in.
fn refuse(why: &str) -> ! {
    eprintln!("{why}");
    rfd::MessageDialog::new()
        .set_title("Podscope")
        .set_description(why)
        .set_level(rfd::MessageLevel::Error)
        .show();
    std::process::exit(2);
}
