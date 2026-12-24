//! Podscope's native front end, drawn with GPUI.

mod dialogs;
mod frame;
mod object_details;
mod object_menu;
mod part;
mod resource_list;
#[cfg(test)]
mod tests;
mod theme;
mod widgets;
mod yaml;

use gpui_kit::component::TitleBar;
use gpui_kit::*;

use frame::Frame;

/// Opens the main window and returns when Podscope ends.
pub fn run() {
    // The clients of the core belong to its runtime.
    let _runtime = podscope_core::model::handle().enter();
    let app = gpui_kit::application().with_assets(assets::Assets);
    app.run(|cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(900.0), px(560.0))),
            ..TitleBar::window_options()
        };
        let window = open_window(options, cx, |window, cx| {
            cx.new(|cx| Frame::new(window, cx))
        });
        window.detach_and_log_err(cx);
    });
}
