#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(test)]
mod architecture_tests;

mod actions;
use podscope_ai::{self as ai, ai_cli, ai_prompts};
use podscope_tools::{ai_tools, mcp_server};
mod ansi;
mod app;
mod extensions;
use podscope_integrations::{eso, flux, helm, helm_cli};
use podscope_kube::discovery;
use podscope_kube::{cluster_issues, deployment_status, manifest, portforward, related};
use podscope_observability::{cost, metrics};
mod k8s;
mod rows;
use podscope_settings as settings;
mod terminal;
mod ui;
mod updates;
mod view_cache;
mod watch;

/// Keep HTML drag-and-drop working in Windows WebView2. Dioxus's native file
/// drop handler replaces the WebView drop target on Windows and blocks DOM
/// drag events; file imports use the native picker rather than dropped files.
pub(crate) fn desktop_config(window: dioxus::desktop::WindowBuilder) -> dioxus::desktop::Config {
    let config = dioxus::desktop::Config::new()
        .with_window(window)
        .with_disable_drag_drop_handler(cfg!(target_os = "windows"));
    // Dioxus adds a menu bar of its own to windows. Only macOS needs one: its
    // shortcuts for copy and paste come from there.
    if cfg!(target_os = "macos") {
        config
    } else {
        config.with_menu(None)
    }
}

/// A window whose top bar is a [`ui::shell::CaptionBar`].
pub(crate) fn app_window(title: &str) -> dioxus::desktop::WindowBuilder {
    let window = dioxus::desktop::WindowBuilder::new().with_title(title);
    #[cfg(windows)]
    let window = {
        // Frameless: the bar carries the drag area and the window buttons. The
        // drop shadow is kept so the window doesn't look flat against the
        // desktop.
        use dioxus::desktop::tao::{
            platform::windows::{IconExtWindows, WindowBuilderExtWindows},
            window::Icon,
        };
        // The icon build.rs puts into the executable. Without one, Dioxus gives
        // the window its own, and that is what the taskbar shows.
        let icon = Icon::from_resource(1, None).ok();
        window
            .with_decorations(false)
            .with_undecorated_shadow(true)
            .with_window_icon(icon.clone())
            .with_taskbar_icon(icon)
    };
    window
}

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

    let window = app_window("Podscope")
        .with_inner_size(dioxus::desktop::LogicalSize::new(1360.0, 860.0))
        .with_min_inner_size(dioxus::desktop::LogicalSize::new(900.0, 560.0));
    let cfg = desktop_config(window);
    dioxus::LaunchBuilder::new().with_cfg(cfg).launch(app::App);
}
