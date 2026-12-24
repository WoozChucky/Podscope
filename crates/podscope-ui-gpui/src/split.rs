//! The tabs of the open pages, and the two sides that they can be split into.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::main_window::WindowMessage as W;
use podscope_core::page::Page;
use podscope_core::workspace::{
    side_name, view_tab_menu, view_tab_tip, Tab, CLOSE_VIEW_TAB, SPLITTER, SPLITTER_STEP,
    SPLITTER_TIP,
};

use crate::dock::follow_mouse;
use crate::frame::{close_button, Main};
use crate::hotbar::Preview;
use crate::theme::colors;
use crate::widgets::{column, focus_line, hint, row, sends};

/// A tab on its way to the end of the tabs or to the other side.
struct DraggedTab {
    page: Page,
    from_right: bool,
}

/// The tabs of one side.
pub fn page_tabs(main: &Main, tab: &Tab, is_right: bool, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let (open, pages) = (tab.page_on(is_right), tab.tabs_on(is_right));
    let count = pages.len();
    let tabs = pages.iter().enumerate().map(|(place, page)| {
        let is_active = open == Some(page);
        page_tab(main, page, is_right, is_active, (place, count), cx)
    });
    let tabs: Vec<_> = tabs.collect();
    let main = main.clone();
    row()
        .id("page-tabs")
        .test_support()
        .role(Role::TabList)
        .aria_label("Pages")
        .flex_none()
        .flex_wrap()
        .gap(px(2.0))
        .px(px(6.0))
        .pt(px(3.0))
        .bg(rgba(p.bg_tabs))
        .border_b_1()
        .border_color(rgba(p.border))
        .drag_over::<DraggedTab>(|style, _, _, _| style.bg(rgba(p.active_bg)))
        .on_drop(move |dragged: &DraggedTab, _, cx| {
            let message = W::MoveViewTab {
                from_right: dragged.from_right,
                to_right: is_right,
                page: dragged.page.clone(),
            };
            main.update(cx, |main, cx| main.send(message, cx));
        })
        .children(tabs)
}

fn page_tab(
    main: &Main,
    page: &Page,
    is_right: bool,
    is_active: bool,
    (place, count): (usize, usize),
    cx: &App,
) -> AnyElement {
    let p = colors(cx);
    let title = page.title();
    let show = {
        let page = page.clone();
        move || W::ShowViewTab(is_right, page.clone())
    };
    let (closed, anchor) = (page.clone(), page.clone());
    let dragged = DraggedTab {
        page: page.clone(),
        from_right: is_right,
    };
    let (for_menu, shown) = (main.clone(), show.clone());
    row()
        .id(SharedString::from(format!("page-tab-{page:?}")))
        .test_support()
        .role(Role::Tab)
        .aria_label(title.clone())
        .aria_selected(is_active)
        .tooltip(hint(view_tab_tip(&title)))
        .tab_index(0)
        .flex_none()
        .h(px(28.0))
        .min_w(px(80.0))
        .max_w(px(220.0))
        .gap(px(8.0))
        .pl(px(8.0))
        .pr(px(4.0))
        .rounded_t(px(3.0))
        .text_size(px(12.0))
        .text_color(rgba(p.text_secondary))
        .cursor_pointer()
        .when(is_active, |this| {
            this.bg(rgba(p.bg_primary)).text_color(rgba(p.text_accent))
        })
        .hover(|style| style.bg(rgba(p.hover)).text_color(rgba(p.text_primary)))
        .focus_visible(|style| style.shadow(focus_line(p)))
        .on_click(sends(main, show))
        // The menu is about the tab that is to be seen.
        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
            for_menu.update(cx, |main, cx| main.send(shown(), cx));
        })
        .on_drag(dragged, |dragged, _, _, cx| {
            cx.new(|_| Preview(dragged.page.title().into()))
        })
        .child(div().flex_1().truncate().child(title))
        .child(close_button(main, CLOSE_VIEW_TAB, move || {
            W::CloseViewTab(is_right, closed.clone())
        }))
        .context_menu({
            let main = main.clone();
            move |menu, _, _| {
                let entries = view_tab_menu(place, count).into_iter();
                entries.fold(menu, |menu, (label, action)| {
                    let (main, anchor) = (main.clone(), anchor.clone());
                    menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let message = W::CloseViewTabs(is_right, anchor.clone(), action);
                        main.update(cx, |main, cx| main.send(message, cx));
                    }))
                })
            }
        })
        .into_any_element()
}

/// One side of the window. Its elements can be on the other one too.
pub fn side(is_right: bool, tabs: Option<AnyElement>, content: AnyElement) -> Stateful<Div> {
    column()
        .id(if is_right { "side-right" } else { "side-left" })
        .min_w_0()
        .min_h_0()
        .children(tabs)
        .child(div().flex_1().min_h_0().child(content))
}

/// Both sides with the bar between them.
pub fn both(
    main: &Main,
    tab: &Tab,
    [left, right]: [Stateful<Div>; 2],
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let ratio = tab.split_ratio;
    let is_right_active = tab.is_right_active();
    // Where both sides are, to know what the place of the mouse means.
    let area = Rc::new(Cell::new(Bounds::default()));
    let measured = area.clone();
    let left = left.flex_none().w(relative(ratio as f32));
    let left = pane(main, left, false, is_right_active, cx);
    let right = pane(main, right.flex_1(), true, is_right_active, cx);
    row()
        .relative()
        .items_stretch()
        .size_full()
        .child(
            canvas(move |bounds, _, _| measured.set(bounds), |_, (), _, _| ())
                .absolute()
                .size_full(),
        )
        .child(left)
        .child(splitter(main, tab.id, ratio, area, window, cx))
        .child(right)
}

/// Marks the side that takes the next page. A click anywhere in it makes it
/// that one.
fn pane(
    main: &Main,
    side: Stateful<Div>,
    is_right: bool,
    is_right_active: bool,
    cx: &App,
) -> impl IntoElement {
    let is_active = is_right == is_right_active;
    let main = main.clone();
    let border = match is_active {
        true => rgba(colors(cx).accent),
        false => transparent_black().into(),
    };
    side.test_support()
        .role(Role::Group)
        .aria_label(side_name(is_right))
        .aria_selected(is_active)
        .border_1()
        .border_color(border)
        .when(!is_active, |this| {
            this.capture_any_mouse_down(move |_, _, cx| {
                main.update(cx, |main, cx| main.send(W::FocusSide(is_right), cx));
            })
        })
}

/// The bar between both sides, to drag or to move with the arrow keys.
fn splitter(
    main: &Main,
    id: u64,
    ratio: f64,
    area: Rc<Cell<Bounds<Pixels>>>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let p = colors(cx);
    let is_dragged = window.use_keyed_state("split-drag", cx, |_, _| false);
    let drag = |is_on: bool| {
        let is_dragged = is_dragged.clone();
        move |cx: &mut App| {
            is_dragged.update(cx, |is_dragged, cx| {
                *is_dragged = is_on;
                cx.notify();
            });
        }
    };
    let resize = {
        let main = main.clone();
        move |ratio: f64, cx: &mut App| {
            main.update(cx, |main, cx| main.send(W::SplitRatio(id, ratio), cx));
        }
    };
    let follow = is_dragged.read(cx).then(|| {
        let (resize, stop) = (resize.clone(), drag(false));
        let moved = move |at: Point<Pixels>, _: &mut Window, cx: &mut App| {
            let area = area.get();
            if area.size.width > px(0.0) {
                resize(f64::from((at.x - area.origin.x) / area.size.width), cx);
            }
        };
        follow_mouse(CursorStyle::ResizeColumn, moved, move |_, cx| stop(cx))
    });
    let start = drag(true);
    div()
        .id("split-divider")
        .test_support()
        .role(Role::Splitter)
        .aria_label(SPLITTER)
        .aria_orientation(accesskit::Orientation::Vertical)
        .aria_numeric_value(ratio)
        .tooltip(hint(SPLITTER_TIP))
        .tab_index(0)
        .flex_none()
        .w(px(4.0))
        .bg(rgba(p.border))
        .cursor_col_resize()
        .hover(|style| style.bg(rgba(p.accent)))
        .focus_visible(|style| style.bg(rgba(p.accent)))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            start(cx);
        })
        .on_key_down(move |event, _, cx| {
            let by = match event.keystroke.key.as_str() {
                "left" => -SPLITTER_STEP,
                "right" => SPLITTER_STEP,
                _ => return,
            };
            cx.stop_propagation();
            resize(ratio + by, cx);
        })
        .children(follow)
}
