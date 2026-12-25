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
mod columns;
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
mod pod_dialogs;
#[cfg(test)]
mod pod_dialogs_tests;
mod pod_logs;
mod pod_terminal;
mod port_forwards;
mod resource_list;
mod review;
#[cfg(test)]
mod review_tests;
mod separate;
#[cfg(test)]
mod separate_tests;
mod side_panel;
mod sidebar;
mod split;
#[cfg(test)]
mod split_tests;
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

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use frame::Frame;
use podscope_core::interface::Start;
use podscope_core::main_window::MainWindow;
use podscope_core::update_view::Updates;
use podscope_core::{copy_files, debug_container, notice, rescue};

/// Opens the main window and returns when Podscope ends. An error says why it
/// did not open.
pub fn run(start: Start) -> Result<(), String> {
    let problem = Rc::new(RefCell::new(None));
    let told = problem.clone();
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
            let model = MainWindow::from_settings(&start);
            let updates = Updates::from_settings(&start);
            let frame = cx.new(|cx| Frame::new(model, updates, window, cx));
            // The window listens to these by now.
            if let Some(text) = start.rescued {
                notice::show(false, text);
            }
            frame
        });
        cx.spawn(async move |cx| {
            match window.await {
                Ok((window, _)) => {
                    // This fails if the user closed it already.
                    let _ = cx.update(|cx| window.update(cx, |_, window, _| tell_drawn(window)));
                    // A minimized window draws nothing.
                    cx.background_executor().timer(Duration::from_secs(5)).await;
                    rescue::drawn();
                }
                Err(error) => {
                    let why = format!("{error:#}");
                    rescue::failed(&why);
                    *told.borrow_mut() = Some(why);
                    // Without a window there is nothing that could end Podscope.
                    cx.update(|cx| cx.quit());
                }
            }
        })
        .detach();
    });
    rescue::closed();
    debug_container::end_all();
    copy_files::end_copies_from_pods();
    notice::finish_changes();
    problem.take().map_or(Ok(()), Err)
}

/// Tells the core when the first picture is on the screen, which it is once the
/// one after it is due.
fn tell_drawn(window: &mut Window) {
    window.on_next_frame(|window, _| window.on_next_frame(|_, _| rescue::drawn()));
}
