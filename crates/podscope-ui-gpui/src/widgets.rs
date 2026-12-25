//! Small pieces that several parts of the window are drawn from.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::*;
use podscope_core::main_window::WindowMessage;
use podscope_core::read_only;
use podscope_core::symbols::LOCK;
use podscope_core::theme::Palette;

use crate::frame::Main;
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

pub trait Secondary {
    /// A secondary button that can be off. The library would draw one that is
    /// off with a dimmed text on the full colour, which nobody can read.
    fn secondary_if(self, is_enabled: bool) -> Self;
}

impl Secondary for Button {
    fn secondary_if(self, is_enabled: bool) -> Self {
        match is_enabled {
            true => self.secondary(),
            false => self.disabled(true),
        }
    }
}

/// A button that is off if there is a reason for it, and then says that.
pub fn unless(button: Button, blocked: Option<String>) -> Button {
    match blocked {
        Some(reason) => button.disabled(true).tooltip(reason),
        None => button,
    }
}

/// The colour that a class of the style sheet stands for, of a dot or a text.
/// It can be one of several classes.
pub fn class_color(class: &str, p: &Palette) -> Option<Rgba> {
    class.split(' ').find_map(|class| one_class_color(class, p))
}

fn one_class_color(class: &str, p: &Palette) -> Option<Rgba> {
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

/// The symbol of a page or a command, like [`podscope_core::symbols`].
pub fn symbol(symbol: &str, size: f32) -> Div {
    let place = div().flex_none().flex().justify_center().items_center();
    match podscope_core::symbols::strokes(symbol) {
        Some(strokes) => place.child(icon(strokes).size(px(size))),
        None => place
            .text_size(px(size - 2.0))
            .child(SharedString::from(symbol.to_string())),
    }
}

/// Says that a cluster is read-only, beside its name.
pub fn lock_sign(cx: &App) -> impl IntoElement {
    div()
        .id("lock-sign")
        .test_support()
        .role(Role::Image)
        .aria_label(read_only::SIGN_TIP)
        .flex_none()
        .text_color(rgba(colors(cx).warning))
        .tooltip(hint(read_only::SIGN_TIP))
        .child(icon(LOCK).size(px(13.0)))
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
    let band = band(id, [tint, border, color], text.into(), cx);
    band.role(if ok { Role::Status } else { Role::Alert })
}

/// Like [`outcome`], for what is only half good.
pub fn warning(id: &'static str, text: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let p = colors(cx);
    let band = band(id, [p.bg_warn_tint, p.warning, p.warning], text.into(), cx);
    band.role(Role::Status)
}

fn band(
    id: &'static str,
    [tint, border, color]: [u32; 3],
    text: SharedString,
    cx: &App,
) -> Stateful<Div> {
    div()
        .id(id)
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

pub fn loading<T: Into<SharedString>>(text: T, cx: &App) -> impl IntoElement + use<T> {
    let p = colors(cx);
    let text = text.into();
    row()
        // A page can wait for more than one thing.
        .id(SharedString::from(format!("loading-{text}")))
        .test_support()
        .role(Role::Status)
        .aria_label(text.clone())
        .justify_center()
        .gap(px(10.0))
        .px(px(12.0))
        .py(px(20.0))
        .text_color(rgba(p.text_dimmed))
        .text_size(px(13.0))
        .child(Spinner::new().color(rgba(p.accent).into()))
        // A long one goes on in the next line.
        .child(div().min_w_0().child(text))
}

pub fn hint(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |window, cx| match PRESSED.get() {
        // The mouse has been pressed while the hint waited for its turn. It would
        // lie above the menu that this may have opened.
        Some(at) if at.elapsed() < HINT_DELAY => cx.new(|_| EmptyView).into(),
        _ => Tooltip::new(text.clone()).build(window, cx),
    }
}

/// Longer than a hint waits before it is shown.
const HINT_DELAY: Duration = Duration::from_millis(700);

thread_local! {
    static PRESSED: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// To be called for each press of a mouse button in a window.
pub fn note_press() {
    PRESSED.set(Some(Instant::now()));
}

/// The bar above a page, with its title first.
pub fn toolbar(cx: &App) -> Stateful<Div> {
    let p = colors(cx);
    row()
        .id("toolbar")
        .role(Role::Toolbar)
        .flex_none()
        .flex_wrap()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(10.0))
        .bg(rgba(p.bg_primary))
        .border_b_1()
        .border_color(rgba(p.border))
}

pub fn title(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let text = text.into();
    div()
        .id("title")
        .test_support()
        .role(Role::Heading)
        .aria_label(text.clone())
        .text_size(px(16.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgba(colors(cx).text_accent))
        .child(text)
}

/// A remark beside the title.
pub fn meta(text: impl Into<SharedString>, cx: &App) -> Div {
    let text: SharedString = text.into();
    div()
        .text_size(px(12.5))
        .text_color(rgba(colors(cx).text_dimmed))
        .whitespace_nowrap()
        .child(text)
}

/// For everything in a title bar that can be clicked, buttons too. Windows takes
/// a press that nobody keeps as the start of a move of the window, and then no
/// click comes of it.
pub fn keep_press(_: &MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}

/// Sends a message to the window when something is clicked.
pub fn sends(
    main: &Main,
    message: impl Fn() -> WindowMessage + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let main = main.clone();
    move |_, _, cx| {
        // A button in a tab or a row is not a click on that.
        cx.stop_propagation();
        main.update(cx, |main, cx| main.send(message(), cx));
    }
}

/// The name of a key, as it looks on a keyboard.
pub fn key(name: impl Into<SharedString>, cx: &App) -> Div {
    let p = colors(cx);
    div()
        .flex_none()
        .px(px(5.0))
        .bg(rgba(p.bg_sidebar))
        .border_1()
        .border_color(rgba(p.border_faint))
        .rounded(px(3.0))
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(11.0))
        .child(name.into())
}

/// Covers the window below something that closes when the user clicks beside
/// it.
pub fn cover(
    id: &'static str,
    color: u32,
    close: impl Fn(&mut App) + 'static,
    window: &Window,
) -> impl IntoElement + ParentElement {
    let size = window.viewport_size();
    div()
        .id(id)
        .test_support()
        .occlude()
        .relative()
        .w(size.width)
        .h(size.height)
        .bg(rgba(color))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            close(cx);
        })
}

/// Draws something above the rest of the window, from its top left corner.
pub fn over_all(content: impl IntoElement) -> impl IntoElement {
    let origin = point(px(0.0), px(0.0));
    deferred(anchored().position(origin).child(content)).with_priority(1)
}
