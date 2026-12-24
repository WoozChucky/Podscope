//! Podscope's native front end, drawn with GPUI.

mod about;
mod ask_ai;
mod ask_ai_dialogs;
#[cfg(test)]
mod ask_ai_tests;
mod background_prompts;
mod charts;
#[cfg(test)]
mod chrome_tests;
mod cluster_manager;
mod cluster_menu;
mod cost_chart;
mod cost_page;
mod cost_settings;
mod dashboards;
mod dialogs;
mod dock;
#[cfg(test)]
mod dock_tests;
mod form_fields;
mod frame;
mod helm_details;
mod helm_forms;
mod helm_releases;
#[cfg(test)]
mod helm_tests;
mod hotbar;
mod integration_list;
mod keys;
mod markdown;
mod metrics_page;
mod missing;
mod node_details;
mod object_details;
mod object_menu;
mod object_metrics;
mod overlays;
mod overview;
#[cfg(test)]
mod page_tests;
mod palette;
mod part;
mod pod_logs;
mod pod_terminal;
mod port_forwards;
mod resource_list;
mod side_panel;
mod sidebar;
mod status_bar;
mod table;
#[cfg(test)]
mod tests;
mod theme;
mod title_bar;
mod widgets;
mod yaml;

use gpui_kit::component::TitleBar;
use gpui_kit::*;

use frame::Frame;
use podscope_core::main_window::MainWindow;
use podscope_core::update_view::Updates;

/// Opens the main window and returns when Podscope ends. `first_page` is the
/// key of a page, like `page:pods`.
pub fn run(first_page: Option<String>) {
    let first_page = first_page.and_then(|key| podscope_core::palette::page_from_key(&key));
    // The clients of the core belong to its runtime.
    let _runtime = podscope_core::model::handle().enter();
    let app = gpui_kit::application().with_assets(assets::Assets);
    app.run(move |cx| {
        gpui_kit::init(cx);
        dock::bind_keys(cx);
        let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(900.0), px(560.0))),
            ..TitleBar::window_options()
        };
        let window = open_window(options, cx, |window, cx| {
            let model = MainWindow::from_settings(first_page);
            let updates = Updates::from_settings();
            cx.new(|cx| Frame::new(model, updates, window, cx))
        });
        window.detach_and_log_err(cx);
    });
}
