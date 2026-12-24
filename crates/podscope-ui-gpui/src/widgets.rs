//! Small pieces that several parts of the window are drawn from.

use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, Sizable};
use gpui_kit::*;
use podscope_core::theme::Palette;

use crate::theme::colors;

/// A row of elements, centred like the toolbars.
pub fn row() -> Div {
    div().flex().items_center()
}

pub fn column() -> Div {
    div().flex().flex_col()
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).small().label(label)
}

/// The colour that a class of the style sheet stands for, of a dot or a text.
pub fn class_color(class: &str, p: &Palette) -> Option<Rgba> {
    Some(rgba(match class {
        "ok" | "phase-running" | "phase-succeeded" => p.ok,
        "warning" | "phase-pending" => p.warning,
        "error" | "phase-failed" => p.error,
        "notice" => p.notice,
        "unknown" => p.unknown,
        "dim" | "phase-unknown" => p.text_dimmed,
        _ => return None,
    }))
}

pub fn dot(class: &str, p: &Palette) -> Div {
    let color = class_color(class, p).unwrap_or(rgba(p.unknown));
    div().flex_none().size(px(9.0)).rounded_full().bg(color)
}

/// Strokes on a 24 by 24 grid, in the colour of the text around them.
pub fn icon(strokes: &[&str]) -> Icon {
    let paths: String = strokes
        .iter()
        .map(|d| format!(r#"<path d="{d}"/>"#))
        .collect();
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">{paths}</svg>"#
    );
    Icon::default().data(svg.as_bytes()).size(px(16.0))
}

/// The line around what has the focus. Unlike a border it moves nothing.
pub fn focus_line(p: &Palette) -> Vec<BoxShadow> {
    let line = BoxShadow::new(px(0.0), px(0.0), rgba(p.accent).into());
    vec![line.spread_radius(px(1.0)).inset()]
}

/// What came out of something: the text on a tinted band with a border.
pub fn outcome(
    id: &'static str,
    ok: bool,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let p = colors(cx);
    let (tint, border, color) = match ok {
        true => (p.bg_ok_tint, p.ok, p.ok),
        false => (p.bg_err_tint, p.error, p.error_text),
    };
    let text = text.into();
    div()
        .id(id)
        .role(if ok { Role::Status } else { Role::Alert })
        .aria_label(text.clone())
        .flex_none()
        .px(px(14.0))
        .py(px(8.0))
        .border_1()
        .border_l_3()
        .border_color(rgba(border))
        .rounded(cx.theme().radius)
        .bg(rgba(tint))
        .text_color(rgba(color))
        .text_size(px(13.0))
        .child(selectable(id, text))
}

/// Text that can be marked and copied.
pub fn selectable(id: impl Into<ElementId>, text: impl Into<SharedString>) -> base::SelectableText {
    base::SelectableText::new(id, text)
}

pub fn loading(text: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let p = colors(cx);
    let text = text.into();
    row()
        .id("loading")
        .role(Role::Status)
        .aria_label(text.clone())
        .justify_center()
        .gap(px(10.0))
        .px(px(12.0))
        .py(px(20.0))
        .text_color(rgba(p.text_dimmed))
        .text_size(px(13.0))
        .child(Spinner::new().color(rgba(p.accent).into()))
        .child(text)
}

pub fn hint(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}
