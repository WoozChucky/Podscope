//! Draws Markdown such as the replies of the AI, as the core reads it. Nothing
//! in it is fetched or opened: what an AI writes is not to be trusted.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::chat;
use podscope_core::markdown::{parse, parse_inline, todo_mark, Block, Inline, ListItem};
use podscope_core::theme::Palette;

use crate::theme::colors;
use crate::widgets::{column, row, selectable};

/// How long a copy button says that it did it.
const COPIED_FOR: Duration = Duration::from_millis(1500);

/// `id` tells the text from others in the same place.
pub fn markdown(id: impl Into<ElementId>, text: &str, window: &mut Window, cx: &mut App) -> Div {
    let id = id.into();
    let p = colors(cx);
    let blocks = parse(text).into_iter().enumerate().map(|(place, block)| {
        let id = ElementId::from((id.clone(), place.to_string()));
        draw_block(id, block, window, cx)
    });
    let blocks: Vec<_> = blocks.collect();
    column()
        .w_full()
        .gap(px(6.0))
        .text_size(px(13.0))
        .line_height(relative(1.55))
        .text_color(rgba(p.text_primary))
        .children(blocks)
}

fn draw_block(id: ElementId, block: Block, window: &mut Window, cx: &mut App) -> AnyElement {
    let p = colors(cx);
    match block {
        Block::Heading { level, text } => {
            let size = match level {
                1 => 20.0,
                2 => 17.0,
                3 => 15.0,
                _ => 13.0,
            };
            div()
                .mt(px(4.0))
                .text_size(px(size))
                .line_height(relative(1.3))
                .font_weight(FontWeight::BOLD)
                .text_color(rgba(p.text_accent))
                .child(spans(id, &text, p))
                .into_any_element()
        }
        Block::Code { lang, body } => code(id, lang, body, window, cx),
        Block::List { ordered, items } => list(id, ordered, items, p).into_any_element(),
        Block::Table { header, rows } => table(id, header, rows, p).into_any_element(),
        Block::Quote(lines) => div()
            .px(px(10.0))
            .py(px(4.0))
            .border_l_3()
            .border_color(rgba(p.border_faint))
            .text_color(rgba(p.text_secondary))
            .child(spans(id, &lines.join("\n"), p))
            .into_any_element(),
        Block::Rule => div()
            .my(px(4.0))
            .h(px(1.0))
            .bg(rgba(p.border))
            .into_any_element(),
        Block::Para(text) => div().child(spans(id, &text, p)).into_any_element(),
    }
}

/// The text without its marks, and how its pieces look.
fn styled(text: &str, p: &Palette) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let mut plain = String::new();
    let mut looks = Vec::new();
    for piece in parse_inline(text) {
        let start = plain.len();
        let look = match piece {
            Inline::Text(text) => {
                plain.push_str(&text);
                continue;
            }
            Inline::Bold(text) => {
                plain.push_str(&text);
                HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..HighlightStyle::default()
                }
            }
            Inline::Italic(text) => {
                plain.push_str(&text);
                HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    ..HighlightStyle::default()
                }
            }
            Inline::Code(text) => {
                plain.push_str(&text);
                HighlightStyle {
                    color: Some(rgba(p.text_code).into()),
                    background_color: Some(rgba(p.bg_code).into()),
                    ..HighlightStyle::default()
                }
            }
        };
        if plain.len() > start {
            looks.push((start..plain.len(), look));
        }
    }
    (plain, looks)
}

fn spans(id: ElementId, text: &str, p: &Palette) -> base::SelectableText {
    let (plain, looks) = styled(text, p);
    selectable(id, plain).highlights(looks)
}

/// Lines that are too long scroll, so that they can be copied as they are.
fn code(
    id: ElementId,
    lang: String,
    body: String,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let body = body.trim_end_matches('\n').to_string();
    let copy = copy_button((id.clone(), "copy"), chat::COPY_CODE_TIP, &body, window, cx);
    let p = colors(cx);
    column()
        .w_full()
        .rounded(cx.theme().radius)
        .bg(rgba(p.bg_code))
        .text_color(rgba(p.text_code))
        .child(
            row()
                .justify_between()
                .pl(px(10.0))
                .pr(px(4.0))
                .pt(px(4.0))
                .text_size(px(10.5))
                .child(div().text_color(rgba(p.text_dimmed)).child(lang))
                .child(copy),
        )
        .child(
            div()
                .id((id.clone(), "scroll"))
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .px(px(10.0))
                .pb(px(8.0))
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(12.0))
                .line_height(relative(1.45))
                .whitespace_nowrap()
                .child(selectable(id, body)),
        )
        .into_any_element()
}

fn list(id: ElementId, ordered: bool, items: Vec<ListItem>, p: &Palette) -> impl IntoElement {
    let items = items.into_iter().enumerate().map(|(place, item)| {
        let mark = match ordered {
            true => format!("{}.", place + 1),
            false => "•".to_string(),
        };
        let todo = item.checked.map(|checked| {
            let color = if checked { p.ok } else { p.text_dimmed };
            let mark = div().flex_none().child(todo_mark(checked));
            mark.text_color(rgba(color))
        });
        let text = spans((id.clone(), place.to_string()).into(), &item.text, p);
        div()
            .flex()
            .gap(px(6.0))
            .child(div().flex_none().min_w(px(14.0)).child(mark))
            .children(todo)
            .child(div().flex_1().min_w_0().child(text))
    });
    column().pl(px(6.0)).gap(px(2.0)).children(items)
}

/// The widths of the columns, by their longest text. The bold letters of the
/// header are wider.
fn widths(header: &[String], rows: &[Vec<String>]) -> Vec<f32> {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let count = count.max(header.len());
    let letters = |cells: &[String], column: usize| {
        let text = cells.get(column).map(String::as_str).unwrap_or_default();
        text.chars().count() as f32
    };
    let width = |column| {
        let rows = rows.iter().map(|cells| letters(cells, column) * 7.0);
        let longest = rows.fold(letters(header, column) * 8.0, f32::max);
        (longest + 18.0).clamp(48.0, 280.0)
    };
    (0..count).map(width).collect()
}

fn table(
    id: ElementId,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    p: &Palette,
) -> impl IntoElement {
    let widths = widths(&header, &rows);
    let line = |place: usize, cells: Vec<String>| {
        let is_header = place == 0;
        let cells = widths.iter().enumerate().map(|(column, width)| {
            let text = cells.get(column).map(String::as_str).unwrap_or_default();
            let id = ElementId::from((id.clone(), format!("{place}-{column}")));
            div()
                .flex_none()
                .w(px(*width))
                .px(px(8.0))
                .py(px(4.0))
                .border_r_1()
                .border_color(rgba(p.border))
                .child(spans(id, text, p))
        });
        div()
            .flex()
            .border_b_1()
            .border_color(rgba(p.border))
            .when(is_header, |this| {
                this.bg(rgba(p.bg_secondary))
                    .text_color(rgba(p.text_accent))
                    .font_weight(FontWeight::BOLD)
            })
            .children(cells)
    };
    let lines = std::iter::once(header).chain(rows).enumerate();
    let lines: Vec<_> = lines.map(|(place, cells)| line(place, cells)).collect();
    div()
        .id((id.clone(), "table"))
        .overflow_x_scroll()
        .restrict_scroll_to_axis()
        .text_size(px(12.0))
        .child(
            // As wide as its columns, not as the panel.
            row().items_start().child(
                column()
                    .flex_none()
                    .border_t_1()
                    .border_l_1()
                    .border_color(rgba(p.border))
                    .children(lines),
            ),
        )
}

/// Copies `text`, and says so for a moment.
pub fn copy_button(
    id: impl Into<ElementId>,
    tip: &'static str,
    text: &str,
    window: &mut Window,
    cx: &mut App,
) -> Button {
    let id = id.into();
    let copied = window.use_keyed_state((id.clone(), "copied"), cx, |_, _| false);
    let tip = if *copied.read(cx) { chat::COPIED } else { tip };
    let text = text.to_string();
    Button::new(id)
        .ghost()
        .xsmall()
        .label(chat::COPY)
        .accessibility_label(tip)
        .tooltip(tip)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            copied.update(cx, |copied, cx| {
                *copied = true;
                cx.notify();
                cx.spawn(async move |copied, cx| {
                    cx.background_executor().timer(COPIED_FOR).await;
                    // The button can be gone by then.
                    let _ = copied.update(cx, |copied, cx| {
                        *copied = false;
                        cx.notify();
                    });
                })
                .detach();
            });
        })
}

#[cfg(test)]
mod tests {
    use podscope_core::theme::palette;
    use podscope_settings::Theme;

    use super::{styled, widths};

    #[test]
    fn marks_become_looks() {
        let (text, looks) = styled("a **b** `c` *é* ****", palette(Theme::Dark));
        assert_eq!(text, "a b c é ");
        let places: Vec<_> = looks
            .iter()
            .map(|(range, _)| &text[range.clone()])
            .collect();
        assert_eq!(places, ["b", "c", "é"]);
    }

    #[test]
    fn columns_are_as_wide_as_their_texts() {
        let text = |s: &str| s.to_string();
        let rows = [vec![text("a"), "x".repeat(100)], vec![text("b")]];
        assert_eq!(widths(&[text("Long name")], &rows), [90.0, 280.0]);
        assert!(widths(&[], &[]).is_empty());
    }
}
