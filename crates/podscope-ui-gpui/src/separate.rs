//! The windows with pages that were taken out of the main one.

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::TitleBar;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::main_window::{MainWindow, WindowMessage as W};
use podscope_core::notice;
use podscope_core::workspace::{window_problem, SeparateWindow, Tab, RESTORE, RESTORE_TIP};

use crate::frame::{Frame, Main};
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{button, hint, keep_press, lock_sign, row, Secondary};

/// What the main window shows. It goes away when that is closed.
pub type Owner = WeakEntity<Part<MainWindow>>;

/// Opens a window with these pages, on the same screen as the main one, and
/// then takes them out of that.
pub fn open(owner: &Main, apart: SeparateWindow, window: &Window, cx: &mut App) {
    let (id, views) = (apart.tab_id, apart.views.clone());
    let model = owner.read(cx).model().separate(apart);
    let display = window.display(cx).map(|display| display.id());
    let bounds = Bounds::centered(display, size(px(1080.0), px(760.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(640.0), px(400.0))),
        display_id: display,
        ..TitleBar::window_options()
    };
    let from = owner.clone();
    let opening = open_window(options, cx, move |window, cx| {
        cx.new(|cx| Frame::separate(model, &from, window, cx))
    });
    let owner = owner.downgrade();
    cx.spawn(async move |cx| match opening.await {
        Ok(_) => {
            // The main window can be gone by then.
            let _ = owner.update(cx, |main, cx| main.send(W::Separated(id, views), cx));
        }
        Err(error) => notice::show(false, window_problem(error)),
    })
    .detach();
}

/// Says which cluster the pages are of, and gives them back to `owner`.
pub fn header(main: &Main, owner: &Owner, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let cluster = main.read(cx).model().tab_views().into_iter().next();
    let cluster = cluster.map(|tab| {
        let color = tab.color.and_then(|c| Rgba::try_from(c.as_str()).ok());
        let is_read_only = main.read(cx).model().is_read_only(&tab.context);
        row()
            .id("cluster")
            .test_support()
            .role(Role::Heading)
            .aria_label(tab.display.clone())
            .tooltip(hint(tab.context))
            .min_w_0()
            .gap(px(8.0))
            .text_size(px(13.0))
            .child(
                div()
                    .child("⬢")
                    .when_some(color, |this, color| this.text_color(color)),
            )
            .child(div().truncate().child(tab.display))
            .children(is_read_only.then(|| lock_sign(cx)))
    });
    let (main, owner) = (main.clone(), owner.clone());
    let restore = button("restore", RESTORE)
        // The main window can be closed before this one.
        .secondary_if(owner.upgrade().is_some())
        .tooltip(RESTORE_TIP)
        .on_click(move |_, window, cx| {
            let tab = main.read(cx).model().tab();
            let apart = tab.and_then(Tab::separate_window);
            if let Some(apart) = apart {
                let message = W::Returned(vec![apart]);
                let _ = owner.update(cx, |owner, cx| owner.send(message, cx));
            }
            window.remove_window();
        });
    TitleBar::new()
        .h(px(40.0))
        .bg(rgba(p.bg_main))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .text_color(rgba(p.text_primary))
                .children(cluster),
        )
        .child(
            row()
                .on_mouse_down(MouseButton::Left, keep_press)
                .flex_none()
                .px(px(8.0))
                .child(restore),
        )
}
