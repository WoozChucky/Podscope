//! The panel at the side of a table with the details of one of its rows. All of
//! them have the same width, which the user can change.

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::Button;
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_settings::{load_panel_width, save_panel_width, PanelKind};

use crate::theme::colors;
use crate::widgets::{column, hint, row, selectable};

pub type Close = Rc<dyn Fn(&mut App)>;

/// How wide the panel is, and what the mouse does with its edge.
pub struct SidePanel {
    width: u16,
    /// Where the mouse and the edge were when it was taken.
    drag: Option<(Pixels, Pixels)>,
}

impl SidePanel {
    /// The panel of `view`, which draws again when the width changes.
    pub fn new<V: 'static>(cx: &mut Context<V>) -> Entity<Self> {
        let panel = cx.new(|_| Self {
            width: load_panel_width(PanelKind::Details),
            drag: None,
        });
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        panel
    }

    fn resize(&mut self, width: f32, cx: &mut Context<Self>) {
        let (min, max) = PanelKind::Details.bounds();
        self.width = width.round().clamp(min.into(), max.into()) as u16;
        cx.notify();
    }

    fn take_edge(&mut self, event: &MouseDownEvent, window: &Window, cx: &mut Context<Self>) {
        // The panel is narrower than what was saved in a small window.
        let shown = px(self.width.into()).min(window.viewport_size().width * 0.7);
        self.drag = Some((event.position.x, shown));
        cx.notify();
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        self.drag = None;
        save_panel_width(PanelKind::Details, self.width);
        cx.notify();
    }
}

fn resize_handle(panel: &Entity<SidePanel>, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let (min, max) = PanelKind::Details.bounds();
    let width = panel.read(cx).width;
    let (taken, moved) = (panel.clone(), panel.clone());
    div()
        .id("resize-details")
        .role(Role::Splitter)
        .aria_label("Resize resource details")
        .aria_orientation(accesskit::Orientation::Vertical)
        .aria_min_numeric_value(min.into())
        .aria_max_numeric_value(max.into())
        .aria_numeric_value(width.into())
        .tooltip(hint("Resize resource details: drag or use the arrow keys"))
        .absolute()
        .left(px(-4.0))
        .top_0()
        .bottom_0()
        .w(px(8.0))
        .cursor_col_resize()
        .tab_index(0)
        .hover(|style| style.bg(rgba(p.active_bg)))
        .focus_visible(|style| style.bg(rgba(p.accent)))
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            cx.stop_propagation();
            taken.update(cx, |panel, cx| panel.take_edge(event, window, cx));
        })
        .on_key_down(move |event, _, cx| {
            let by = match event.keystroke.key.as_str() {
                "left" => 16.0,
                "right" => -16.0,
                _ => return,
            };
            cx.stop_propagation();
            moved.update(cx, |panel, cx| {
                panel.resize(f32::from(panel.width) + by, cx);
                save_panel_width(PanelKind::Details, panel.width);
            });
        })
}

/// Covers the window while the panel is resized.
fn drag_overlay(panel: &Entity<SidePanel>, cx: &App) -> Option<impl IntoElement> {
    let (start_x, start_width) = panel.read(cx).drag?;
    let finish = |panel: Entity<SidePanel>| {
        move |_: &MouseUpEvent, _: &mut Window, cx: &mut App| {
            panel.update(cx, |panel, cx| panel.let_go(cx));
        }
    };
    let moved = panel.clone();
    let overlay = div()
        .absolute()
        .inset_0()
        .occlude()
        .cursor_col_resize()
        .on_mouse_move(move |event, _, cx| {
            let width = (start_width + start_x - event.position.x).into();
            moved.update(cx, |panel, cx| panel.resize(width, cx));
        })
        .on_mouse_up(MouseButton::Left, finish(panel.clone()))
        .on_mouse_up_out(MouseButton::Left, finish(panel.clone()));
    Some(overlay)
}

/// Draws the panel above the page. A click beside it does the same as `close`.
pub fn draw(
    panel: &Entity<SidePanel>,
    name: String,
    content: Vec<AnyElement>,
    close: Close,
    cx: &App,
) -> Div {
    let p = colors(cx);
    let surface = column()
        .id("details")
        .role(Role::Complementary)
        .aria_label(name)
        .occlude()
        .absolute()
        .top_0()
        .right_0()
        .bottom_0()
        .w(px(panel.read(cx).width.into()))
        .max_w(relative(0.7))
        .bg(rgba(p.bg_main))
        .border_l_1()
        .border_color(rgba(p.border))
        .shadow_lg()
        .children(content)
        .child(resize_handle(panel, cx));
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("details-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x00000055))
                .on_click(move |_, _, cx| close(cx)),
        )
        .child(surface)
        .children(drag_overlay(panel, cx))
}

/// What the panel is about, with the buttons for it.
pub fn header(
    kind: &str,
    name: String,
    namespace: String,
    close: Close,
    tools: impl IntoElement,
    cx: &App,
) -> Div {
    let p = colors(cx);
    let namespace = (!namespace.is_empty()).then(|| {
        let small = div().text_size(px(12.0)).text_color(rgba(p.text_dimmed));
        small.child(namespace)
    });
    let title = div()
        .flex_1()
        .min_w_0()
        .child(caption(kind, cx))
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(p.text_accent))
                .child(selectable("name", name)),
        )
        .children(namespace);
    let close = Button::new("close")
        .outline()
        .with_size(px(26.0))
        .label("✕")
        .accessibility_label("Close")
        .tooltip("Close")
        .on_click(move |_, _, cx| close(cx));
    column()
        .flex_none()
        .gap(px(10.0))
        .px(px(14.0))
        .py(px(12.0))
        .bg(rgba(p.bg_primary))
        .border_b_1()
        .border_color(rgba(p.border))
        .child(row().items_start().gap(px(10.0)).child(title).child(close))
        .child(tools)
}

/// A tab, which still has to do something when it is clicked.
pub fn tab(label: &'static str, active: bool, cx: &App) -> Stateful<Div> {
    let p = colors(cx);
    let line = if active { rgba(p.accent) } else { rgba(0) };
    div()
        .id(label)
        .role(Role::Tab)
        .aria_label(label)
        .aria_selected(active)
        .tab_index(0)
        .px(px(12.0))
        .py(px(8.0))
        .border_b_2()
        .border_color(line)
        .cursor_pointer()
        .when(active, |this| this.text_color(rgba(p.text_accent)))
        .hover(|style| style.text_color(rgba(p.text_accent)))
        .focus_visible(|style| style.bg(rgba(p.hover)))
        .child(label)
}

pub fn tab_bar(tabs: Vec<Stateful<Div>>, cx: &App) -> Stateful<Div> {
    let p = colors(cx);
    row()
        .id("tabs")
        .role(Role::TabList)
        .flex_none()
        .gap(px(2.0))
        .px(px(10.0))
        .bg(rgba(p.bg_primary))
        .border_b_1()
        .border_color(rgba(p.border))
        .text_size(px(12.0))
        .text_color(rgba(p.text_secondary))
        .children(tabs.into_iter().map(|tab| tab.test_support()))
}

/// What the open tab shows. Each `tab` scrolls on its own.
pub fn tab_body(tab: usize, content: impl IntoElement) -> impl IntoElement {
    div()
        .id(("details-body", tab))
        .role(Role::TabPanel)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(14.0))
        .pt(px(12.0))
        .pb(px(20.0))
        .child(content)
}

/// A small title in capitals.
pub fn caption(text: &str, cx: &App) -> Div {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgba(colors(cx).text_dimmed))
        .child(text.to_uppercase())
}
