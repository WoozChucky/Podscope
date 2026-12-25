//! The review of a manifest: both states of the object side by side, or below
//! each other in a narrow window.

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::EditorState;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme, Disableable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::clipboard::copy;
use podscope_core::review::{Line, Row};
use podscope_core::review_dialog::{ReviewMessage, Reviewing, BACK, COPY_TEXT, LOAD_AGAIN};

use crate::dialogs::{error, text, Modal};
use crate::theme::colors;
use crate::widgets::{button, column, focus_line, row, unless, warning};

const WIDTH: f32 = 1240.0;
/// With less room than this for the lines, there is only one column.
const TWO_COLUMNS: f32 = 900.0;
const LINE_HEIGHT: f32 = 20.0;

type Read = Rc<dyn for<'a> Fn(&'a App) -> Option<&'a Reviewing>>;
type Send = Rc<dyn Fn(ReviewMessage, &mut App)>;

/// Where a review is, and who takes what the user does in it.
#[derive(Clone)]
pub struct Access {
    pub read: Read,
    pub send: Send,
}

impl Access {
    fn sends(
        &self,
        message: impl Fn() -> ReviewMessage + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let send = self.send.clone();
        move |_, _, cx| send(message(), cx)
    }
}

/// The review, once there is something to show. `editor` has the text that it
/// is about.
pub fn draw(
    access: &Access,
    editor: &Entity<EditorState>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let review = (access.read)(cx)?;
    let found = review.shown()?;
    let (title, changes, headings) = (found.title(), found.changes(), found.headings());
    let (is_outdated, is_secret) = (found.is_outdated(), found.is_secret());
    let (remarks, problem) = (review.remarks(), review.error.clone());
    let (can_save, is_busy, busy_label) =
        (review.can_save(), review.is_busy(), review.busy_label());
    let (id, blocked) = (review.id(), review.blocked());
    let count = found.rows().len();
    let lines: usize = found.rows().iter().map(lines_in).sum();

    let focus = window.use_keyed_state("review-focus", cx, |_, cx| {
        cx.focus_handle().tab_index(0).tab_stop(true)
    });
    let focus = focus.read(cx).clone();
    // Each review starts at its top.
    let list = window.use_keyed_state(("review-lines", id), cx, |_, _| {
        ListState::new(count, ListAlignment::Top, px(200.0))
    });
    let list = list.read(cx).clone();
    if list.item_count() != count {
        // Something was opened. What is above it stays where it is.
        let top = list.logical_scroll_top();
        list.reset(count);
        list.scroll_to(top);
    }

    let viewport = window.viewport_size();
    let is_wide = WIDTH.min(viewport.width.as_f32() - 40.0) - 36.0 >= TWO_COLUMNS;
    // It has room for all lines from the start, so that the buttons stay where
    // they are when something is opened.
    let most = match can_save || is_busy || is_outdated {
        true => (viewport.height.as_f32() - 330.0).max(140.0),
        // Nothing changes, so there is hardly anything to look at.
        false => 140.0,
    };
    let height = (lines as f32 * LINE_HEIGHT + 2.0).clamp(60.0, most);
    let ids = ["remark-1", "remark-2", "remark-3", "remark-4"];
    let remarks = ids.into_iter().zip(remarks);
    let body = column()
        .child(
            text(changes, cx)
                .id("changes")
                .test_support()
                .role(Role::Status),
        )
        .children(remarks.map(|(id, text)| warning(id, text, cx).mt(px(10.0))))
        .child(heading(headings, is_wide, cx))
        .child(rows(access, &list, &focus, is_wide, height, cx))
        .children(problem.map(|text| error(text, cx)));

    let mut buttons = Vec::new();
    if is_outdated {
        buttons.push(copy_button(editor, is_secret, window, cx));
    }
    let back = button("back", BACK).secondary();
    let back = back.on_click(access.sends(|| ReviewMessage::Back));
    buttons.push(back.into_any_element());
    buttons.push(if is_outdated {
        let load = button("load-again", LOAD_AGAIN).primary();
        let load = load.on_click(access.sends(|| ReviewMessage::LoadAgain));
        load.into_any_element()
    } else {
        let save = button("save", if is_busy { busy_label } else { "Save" });
        let save = save.primary().disabled(!can_save);
        let save = save.on_click(access.sends(|| ReviewMessage::Save));
        unless(save, blocked).into_any_element()
    });
    let send = access.send.clone();
    let modal = Modal {
        id: "review-dialog",
        title: title.into(),
        width: WIDTH,
        cancel: Rc::new(move |cx| send(ReviewMessage::Back, cx)),
        focus: Some(focus),
    };
    Some(modal.draw(body, buttons, window, cx))
}

fn lines_in(row: &Row) -> usize {
    match row {
        Row::Folded { lines, .. } => *lines,
        Row::Changed(..) => 2,
        Row::Same(_) | Row::Removed(_) | Row::Added(_) => 1,
    }
}

/// Copies the text of the editor, before it is given up.
fn copy_button(
    editor: &Entity<EditorState>,
    is_secret: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let label = window.use_keyed_state("copied-text", cx, |_, _| COPY_TEXT);
    let shown = *label.read(cx);
    let editor = editor.clone();
    button("copy-text", shown)
        .secondary()
        .on_click(move |_, _, cx| {
            let text = editor.read(cx).value().to_string();
            let is_copied = copy(text, is_secret).is_ok();
            label.update(cx, |label, cx| {
                *label = if is_copied {
                    "Copied"
                } else {
                    "Could not copy"
                };
                cx.notify();
            });
        })
        .into_any_element()
}

/// What the columns are, or the signs if there is only one.
fn heading([old, new]: [&'static str; 2], is_wide: bool, cx: &App) -> Div {
    let p = colors(cx);
    let head = row()
        .mt(px(12.0))
        .pb(px(4.0))
        .text_size(px(12.0))
        .text_color(rgba(p.text_secondary));
    if is_wide {
        let side = |text: &'static str| div().w(relative(0.5)).pl(px(10.0)).child(text);
        return head.child(side(old)).child(side(new));
    }
    head.gap(px(16.0))
        .pl(px(10.0))
        .child(format!("− {old}"))
        .child(format!("+ {new}"))
}

fn rows(
    access: &Access,
    lines: &ListState,
    focus: &FocusHandle,
    is_wide: bool,
    height: f32,
    cx: &App,
) -> impl IntoElement + use<> {
    let p = colors(cx);
    let (shown, back) = (access.clone(), focus.clone());
    let drawn = list(lines.clone(), move |at, _, cx| {
        let review = (shown.read)(cx).and_then(Reviewing::shown);
        match review.and_then(|found| found.rows().get(at)) {
            Some(row) => draw_row(at, row, &shown, &back, is_wide, cx),
            None => Empty.into_any_element(),
        }
    });
    let scrolled = lines.clone();
    div()
        .id("review-lines")
        .test_support()
        .role(Role::List)
        .aria_label("Changes")
        .relative()
        .h(px(height))
        .bg(rgba(p.bg_code))
        .border_1()
        .border_color(rgba(p.border))
        .rounded(cx.theme().radius)
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(12.0))
        .line_height(px(LINE_HEIGHT))
        .text_color(rgba(p.text_code))
        .track_focus(focus)
        .focus_visible(|style| style.shadow(focus_line(p)))
        .on_key_down(move |event, window, cx| {
            if scroll(&scrolled, event) {
                cx.stop_propagation();
                window.refresh();
            }
        })
        .child(drawn.size_full())
        .child(Scrollbar::vertical(lines))
}

/// Whether the key was one to scroll with.
fn scroll(lines: &ListState, event: &KeyDownEvent) -> bool {
    if event.keystroke.modifiers.modified() {
        return false;
    }
    let page = lines.viewport_bounds().size.height * 0.9;
    match event.keystroke.key.as_str() {
        "up" => lines.scroll_by(px(-2.0 * LINE_HEIGHT)),
        "down" => lines.scroll_by(px(2.0 * LINE_HEIGHT)),
        "pageup" => lines.scroll_by(-page),
        "pagedown" => lines.scroll_by(page),
        "home" => lines.scroll_to(ListOffset::default()),
        "end" => lines.scroll_to_end(),
        _ => return false,
    }
    true
}

#[derive(Clone, Copy)]
enum Look {
    Same,
    Removed,
    Added,
}

fn draw_row(
    at: usize,
    shown: &Row,
    access: &Access,
    focus: &FocusHandle,
    is_wide: bool,
    cx: &App,
) -> AnyElement {
    let p = colors(cx);
    let item = div()
        .id(("review-row", at))
        .test_support()
        .role(Role::ListItem)
        .aria_label(shown.in_words())
        .w_full();
    if let Row::Folded { rows, .. } = shown {
        let label = format!("⋯ {}", shown.in_words());
        let item = item
            .px(px(10.0))
            .bg(rgba(p.bg_secondary))
            .text_color(rgba(p.text_dimmed));
        if rows.is_empty() {
            return item.child(label).into_any_element();
        }
        let (send, focus) = (access.send.clone(), focus.clone());
        let open = div()
            .id("open")
            .test_support()
            .role(Role::Button)
            .aria_label(format!("Show {}", shown.in_words()))
            .tab_index(0)
            .cursor_pointer()
            .hover(|style| style.text_color(rgba(p.text_accent)))
            .focus_visible(|style| style.shadow(focus_line(p)))
            .on_click(move |_, window, cx| {
                // What was clicked is gone then.
                focus.focus(window, cx);
                send(ReviewMessage::OpenFold(at), cx);
            })
            .child(label);
        return item.child(open).into_any_element();
    }
    let [old, new] = shown.sides();
    if let (Row::Same(line), false) = (shown, is_wide) {
        return item.child(side(line, Look::Same, cx)).into_any_element();
    }
    let (old_look, new_look) = match shown {
        Row::Same(_) => (Look::Same, Look::Same),
        _ => (Look::Removed, Look::Added),
    };
    let old = old.map(|line| side(line, old_look, cx));
    let new = new.map(|line| side(line, new_look, cx));
    if !is_wide {
        return item.children(old).children(new).into_any_element();
    }
    // Nothing is on this side.
    let empty = || div().bg(rgba(p.bg_main));
    let half = |side: Option<Div>| side.unwrap_or_else(empty).w(relative(0.5)).min_w_0();
    item.flex()
        .items_stretch()
        .child(half(old).border_r_1().border_color(rgba(p.border)))
        .child(half(new))
        .into_any_element()
}

/// One line of one side. Long ones wrap, so that nothing is hidden.
fn side(line: &Line, look: Look, cx: &App) -> Div {
    let p = colors(cx);
    let (sign, back, strong) = match look {
        Look::Same => ("", None, p.border),
        Look::Removed => ("−", Some(p.bg_err_tint), p.error),
        Look::Added => ("+", Some(p.bg_ok_tint), p.ok),
    };
    let style = HighlightStyle {
        background_color: Some(Hsla::from(rgba(strong)).opacity(0.3)),
        ..HighlightStyle::default()
    };
    let marks = line.marks.iter().map(|mark| (mark.clone(), style));
    let text = StyledText::new(line.text.clone()).with_highlights(marks);
    div()
        .flex()
        .when_some(back, |this, back| this.bg(rgba(back)))
        .child(
            div()
                .flex_none()
                .w(px(22.0))
                .pl(px(8.0))
                .text_color(rgba(strong))
                .child(if line.continues { "" } else { sign }),
        )
        .child(div().flex_1().min_w_0().pr(px(14.0)).child(text))
}
