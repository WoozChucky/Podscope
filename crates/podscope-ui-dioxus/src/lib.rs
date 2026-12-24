//! Podscope's front end in a web view, drawn with Dioxus.

use podscope_ai::{self as ai, ai_cli};
use podscope_core::page::Page;
use podscope_core::{actions, ansi, extensions, k8s, rows, terminal, updates};
use podscope_integrations::{eso, flux, helm, helm_cli};
use podscope_kube::discovery;
use podscope_kube::portforward;
use podscope_observability::{cost, metrics};
use podscope_settings as settings;
use podscope_tools::{ai_tools, mcp_server};

mod app;
mod part;
mod ui;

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

/// What the first cluster shows, if not the Overview.
#[derive(Clone)]
struct FirstPage(Option<Page>);

/// Opens the main window and returns when Podscope ends. `first_page` is the
/// key of a page, like `page:pods`.
pub fn run(first_page: Option<String>) {
    let first_page = first_page.and_then(|key| podscope_core::palette::page_from_key(&key));
    let window = app_window("Podscope")
        .with_inner_size(dioxus::desktop::LogicalSize::new(1360.0, 860.0))
        .with_min_inner_size(dioxus::desktop::LogicalSize::new(900.0, 560.0));
    let cfg = desktop_config(window);
    dioxus::LaunchBuilder::new()
        .with_cfg(cfg)
        .with_context(FirstPage(first_page))
        .launch(app::App);
}
