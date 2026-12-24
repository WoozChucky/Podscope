//! What this front end does not have yet. Pages that are missing are listed in
//! [`crate::frame`], which opens the others.

use gpui_kit::component::notification::Notification;
use gpui_kit::component::WindowExt;
use gpui_kit::*;
use podscope_core::interface::Interface;
use podscope_core::main_window::Feature;
use podscope_core::page::Page;

use crate::frame::{not_yet, Main};
use crate::widgets::button;

/// The core tells the window when the user asks for one of these.
pub const FEATURES: &[Feature] = &[Feature::AskAi, Feature::SplitView, Feature::SeparateWindows];

pub const USE_WEB: &str = "Restart into the web interface";

/// Says that `feature` is missing and offers the interface that has it.
pub fn tell(feature: Feature, main: &Main, window: &mut Window, cx: &mut App) {
    let main = main.downgrade();
    let note = Notification::info(not_yet(feature.name()))
        // Asking again does not add a second one.
        .id1::<Feature>(feature.name())
        // From the top it would slide over the button that was clicked, and a
        // second click would restart Podscope.
        .placement(Anchor::BottomCenter)
        .action(move |_, _, cx| {
            let main = main.clone();
            let use_web = cx.listener(move |note, _, window, cx| {
                note.dismiss(window, cx);
                let page = main.upgrade().and_then(|main| {
                    let page = main.read(cx).model().page();
                    page.cloned()
                });
                use_web(&page.unwrap_or(Page::Overview), window, cx);
            });
            button("use-web", USE_WEB).on_click(use_web)
        });
    window.push_notification(note, cx);
}

/// Opens another Podscope with `interface` on this page. The caller then ends
/// this one.
#[cfg(not(test))]
pub fn start(interface: Interface, page: &Page) -> Result<(), String> {
    podscope_core::restart::restart_into(interface, page)
}

/// The program that would start again is the one with the tests.
#[cfg(test)]
pub fn start(interface: Interface, page: &Page) -> Result<(), String> {
    panic!("a test asked for {} in {interface:?}", page.title());
}

/// Closes Podscope and opens it with the web interface on this page.
fn use_web(page: &Page, window: &mut Window, cx: &mut App) {
    match start(Interface::Web, page) {
        Ok(()) => cx.quit(),
        Err(text) => window.push_notification(Notification::error(text).autohide(false), cx),
    }
}
