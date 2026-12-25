//! Draws Markdown such as the replies of the AI, as the core reads it. Nothing
//! in it is fetched, and a link opens only when the user opens it: what an AI writes is
//! not to be trusted.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::chat;
use podscope_core::markdown::{parse, parse_inline, plain, todo_mark, Block, ListItem};
use podscope_core::theme::Palette;

use crate::theme::colors;
use crate::widgets::{column, hint, row, selectable};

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
                .child(spans(id, &text, window, cx))
                .into_any_element()
        }
        Block::Code { lang, body } => code(id, lang, body, window, cx),
        Block::List { ordered, items } => list(id, ordered, items, window, cx).into_any_element(),
        Block::Table { header, rows } => table(id, header, rows, window, cx).into_any_element(),
        Block::Quote(lines) => div()
            .px(px(10.0))
            .py(px(4.0))
            .border_l_3()
            .border_color(rgba(p.border_faint))
            .text_color(rgba(p.text_secondary))
            .child(spans(id, &lines.join("\n"), window, cx))
            .into_any_element(),
        Block::Rule => div()
            .my(px(4.0))
            .h(px(1.0))
            .bg(rgba(p.border))
            .into_any_element(),
        Block::Para(text) => div().child(spans(id, &text, window, cx)).into_any_element(),
    }
}

/// A text without its marks.
struct Line {
    text: String,
    looks: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, String)>,
}

fn styled(text: &str, p: &Palette) -> Line {
    let mut all = Line {
        text: String::new(),
        looks: Vec::new(),
        links: Vec::new(),
    };
    for span in parse_inline(text) {
        let start = all.text.len();
        all.text.push_str(&span.text);
        let range = start..all.text.len();
        let color = match (span.is_host, span.code, &span.link) {
            (true, ..) => Some(p.text_dimmed),
            (_, _, Some(_)) => Some(p.accent),
            (_, true, None) => Some(p.text_code),
            _ => None,
        };
        let look = HighlightStyle {
            color: color.map(|color| rgba(color).into()),
            font_weight: span.bold.then_some(FontWeight::BOLD),
            font_style: span.italic.then_some(FontStyle::Italic),
            background_color: span.code.then(|| rgba(p.bg_code).into()),
            underline: (span.link.is_some() && !span.is_host).then(|| UnderlineStyle {
                thickness: px(1.0),
                ..UnderlineStyle::default()
            }),
            ..HighlightStyle::default()
        };
        if look != HighlightStyle::default() {
            all.looks.push((range.clone(), look));
        }
        if let Some(url) = span.link {
            match all.links.last_mut() {
                // One link can have pieces that look different.
                Some((last, to)) if last.end == start && *to == url => last.end = range.end,
                _ => all.links.push((range, url)),
            }
        }
    }
    all
}

fn spans(id: ElementId, text: &str, window: &mut Window, cx: &mut App) -> AnyElement {
    let p = colors(cx);
    let Line { text, looks, links } = styled(text, p);
    if links.is_empty() {
        return selectable(id, text).highlights(looks).into_any_element();
    }
    let mut lit = looks.clone();
    let stops = links.iter().enumerate().map(|(place, (range, url))| {
        let id = ElementId::from((id.clone(), format!("link-{place}")));
        let focus = window.use_keyed_state((id.clone(), "focus"), cx, |_, cx| {
            cx.focus_handle().tab_index(0).tab_stop(true)
        });
        let focus = focus.read(cx).clone();
        if focus.is_focused(window) && window.last_input_was_keyboard() {
            for (_, look) in lit
                .iter_mut()
                .filter(|(part, _)| part.start >= range.start && part.end <= range.end)
            {
                look.background_color = Some(rgba(p.accent).into());
                look.color = Some(rgba(p.on_accent).into());
            }
        }
        link_stop(id, &focus, &text[range.clone()], url)
    });
    let stops: Vec<_> = stops.collect();
    let shown = selectable(id.clone(), text.clone()).highlights(lit);
    // Text that can be marked takes no clicks. The same text lies above it, not
    // to be seen, and takes those on the links.
    let shapes = looks.into_iter().map(|(range, look)| {
        let shape = HighlightStyle {
            font_weight: look.font_weight,
            font_style: look.font_style,
            ..HighlightStyle::default()
        };
        (range, shape)
    });
    let (ranges, urls): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    let places = ranges.clone();
    let addresses = urls.clone();
    let clicks = InteractiveText::new(
        (id, "links"),
        StyledText::new(text).with_highlights(shapes.collect::<Vec<_>>()),
    )
    .on_click(ranges, move |link, _, cx| cx.open_url(&urls[link]))
    .tooltip(move |at, window, cx| {
        let link = places.iter().position(|place| place.contains(&at))?;
        Some(hint(addresses[link].clone())(window, cx))
    });
    div()
        .relative()
        .child(shown)
        .child(
            div()
                .absolute()
                .inset_0()
                .text_color(transparent_black())
                .child(clicks),
        )
        .children(stops)
        .into_any_element()
}

/// Where the Tab key stops for a link, which has no element of its own in the
/// text. The text shows that it is there.
fn link_stop(id: ElementId, focus: &FocusHandle, text: &str, url: &str) -> impl IntoElement {
    let url = url.to_string();
    div()
        .id(id)
        .test_support()
        .role(Role::Link)
        .aria_label(format!("{text}, {url}"))
        .track_focus(focus)
        .absolute()
        .top_0()
        .left_0()
        .size(px(1.0))
        .on_click(move |_, _, cx| cx.open_url(&url))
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

fn list(
    id: ElementId,
    ordered: bool,
    items: Vec<ListItem>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let p = colors(cx);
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
        let text = spans(
            (id.clone(), place.to_string()).into(),
            &item.text,
            window,
            cx,
        );
        div()
            .flex()
            .gap(px(6.0))
            .child(div().flex_none().min_w(px(14.0)).child(mark))
            .children(todo)
            .child(div().flex_1().min_w_0().child(text))
    });
    let items: Vec<_> = items.collect();
    column().pl(px(6.0)).gap(px(2.0)).children(items)
}

/// The widths of the columns, by their longest text. The bold letters of the
/// header are wider.
fn widths(header: &[String], rows: &[Vec<String>]) -> Vec<f32> {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let count = count.max(header.len());
    let letters = |cells: &[String], column: usize| {
        let text = cells.get(column).map(String::as_str).unwrap_or_default();
        plain(text).chars().count() as f32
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
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let p = colors(cx);
    let widths = widths(&header, &rows);
    let mut line = |place: usize, cells: Vec<String>| {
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
                .child(spans(id, text, window, cx))
        });
        let cells: Vec<_> = cells.collect();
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
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        point, px, size, AppContext, Context, IntoElement, Modifiers, MouseButton, Render,
        TestAppContext, VisualTestContext, Window,
    };
    use podscope_core::theme::palette;
    use podscope_settings::Theme;

    use super::{markdown, styled, widths, Line};

    #[test]
    fn marks_become_looks() {
        let Line { text, looks, .. } = styled("a **b** `c` *é* ****", palette(Theme::Dark));
        assert_eq!(text, "a b c é ");
        let places: Vec<_> = looks
            .iter()
            .map(|(range, _)| &text[range.clone()])
            .collect();
        assert_eq!(places, ["b", "c", "é"]);
    }

    #[test]
    fn a_link_reaches_to_the_end_of_its_host() {
        let line = "é [a **b**](https://c.example) d";
        let Line { text, links, .. } = styled(line, palette(Theme::Dark));
        assert_eq!(text, "é a b (c.example) d");
        let [(range, url)] = &links[..] else {
            panic!("{links:?}");
        };
        assert_eq!(&text[range.clone()], "a b (c.example)");
        assert_eq!(url, "https://c.example/");
    }

    #[test]
    fn columns_are_as_wide_as_their_texts() {
        let text = |s: &str| s.to_string();
        let rows = [vec![text("a"), "x".repeat(100)], vec![text("b")]];
        assert_eq!(widths(&[text("Long name")], &rows), [90.0, 280.0]);
        assert!(widths(&[], &[]).is_empty());
    }

    struct Reply;

    impl Render for Reply {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            markdown("reply", "[aaaa](https://c.example/x) bbbb", window, cx)
        }
    }

    #[gpui_kit::test]
    fn a_click_opens_a_link_but_not_the_text_beside_it(cx: &mut TestAppContext) {
        crate::tests::init(cx);
        let window = crate::tests::open_window(cx, size(px(600.0), px(200.0)), |window, cx| {
            let reply = cx.new(|_| Reply);
            Root::new(reply, window, cx)
        });
        let click = |x: f32| {
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, cx| {
                window.render_frame(cx);
            });
            // Like a mouse does: a frame comes between the parts of a click.
            let at = point(px(x), px(10.0));
            cx.simulate_mouse_move(at, None, Modifiers::default());
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        };
        click(400.0);
        assert_eq!(cx.opened_url(), None);
        click(10.0);
        assert_eq!(cx.opened_url().as_deref(), Some("https://c.example/x"));
    }

    #[gpui_kit::test]
    fn the_keyboard_reaches_a_link(cx: &mut TestAppContext) {
        crate::tests::init(cx);
        let window = crate::tests::open_window(cx, size(px(600.0), px(200.0)), |window, cx| {
            let reply = cx.new(|_| Reply);
            Root::new(reply, window, cx)
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            window.render_frame(cx);
        });
        for key in ["tab", "enter"] {
            cx.update(|window, cx| {
                window.press(key, cx);
                window.render_frame(cx);
            });
        }
        assert_eq!(cx.opened_url().as_deref(), Some("https://c.example/x"));
    }
}
