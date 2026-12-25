//! Draws Markdown, such as AI replies and release notes.

use dioxus::prelude::*;
use podscope_core::markdown::{parse, parse_inline, todo_mark, Block, Span};

use super::links;

// These render helpers follow the dioxus component naming convention
// (PascalCase) even though they are plain functions returning Element.
#[allow(non_snake_case)]
fn InlineSpan(span: Span) -> Element {
    let text = span.text;
    let mut shown = rsx! { "{text}" };
    if span.code {
        shown = rsx! { code { {shown} } };
    }
    if span.italic {
        shown = rsx! { em { {shown} } };
    }
    if span.bold {
        shown = rsx! { strong { {shown} } };
    }
    let Some(url) = span.link else {
        return shown;
    };
    let with_key = url.clone();
    rsx! {
        // Without a `href` the web view does not follow it by itself.
        a {
            class: if span.is_host { "md-link md-host" } else { "md-link" },
            role: "link",
            tabindex: if span.is_host { "-1" } else { "0" },
            title: "{url}",
            onclick: move |_| links::open(&url),
            onkeydown: move |ev| {
                if ev.key() == Key::Enter {
                    ev.stop_propagation();
                    links::open(&with_key);
                }
            },
            {shown}
        }
    }
}

#[allow(non_snake_case)]
fn InlineText(text: String) -> Element {
    let parts = parse_inline(&text);
    rsx! { for part in parts { {InlineSpan(part)} } }
}

#[allow(non_snake_case)]
fn BlockView(block: Block) -> Element {
    match block {
        Block::Heading { level, text } => {
            let inner = rsx! { {InlineText(text)} };
            match level {
                1 => rsx! { h1 { class: "md-h", {inner} } },
                2 => rsx! { h2 { class: "md-h", {inner} } },
                3 => rsx! { h3 { class: "md-h", {inner} } },
                4 => rsx! { h4 { class: "md-h", {inner} } },
                5 => rsx! { h5 { class: "md-h", {inner} } },
                _ => rsx! { h6 { class: "md-h", {inner} } },
            }
        }
        Block::Code { lang, body } => rsx! {
            pre { class: "md-code",
                code {
                    class: if lang.is_empty() { "" } else { "language-{lang}" },
                    "{body}"
                }
            }
        },
        Block::List { ordered, items } => {
            let lis: Element = rsx! {
                for item in items {
                    li {
                        if let Some(checked) = item.checked {
                            span {
                                class: if checked { "md-todo md-todo-done" } else { "md-todo" },
                                "{todo_mark(checked)}"
                            }
                        }
                        " "
                        {InlineText(item.text)}
                    }
                }
            };
            if ordered {
                rsx! { ol { class: "md-list", {lis} } }
            } else {
                rsx! { ul { class: "md-list", {lis} } }
            }
        }
        Block::Table { header, rows } => rsx! {
            div { class: "md-table-wrap",
                table { class: "md-table",
                    thead {
                        tr { for h in header { th { {InlineText(h)} } } }
                    }
                    tbody {
                        for row in rows {
                            tr { for cell in row { td { {InlineText(cell)} } } }
                        }
                    }
                }
            }
        },
        Block::Quote(lines) => rsx! {
            blockquote { class: "md-quote",
                for (i, line) in lines.iter().enumerate() {
                    if i > 0 { br {} }
                    {InlineText(line.clone())}
                }
            }
        },
        Block::Rule => rsx! { hr { class: "md-rule" } },
        Block::Para(text) => rsx! { p { class: "md-para", {InlineText(text)} } },
    }
}

/// Render Markdown text as elements.
#[component]
pub fn Markdown(text: String) -> Element {
    let blocks = parse(&text);
    rsx! {
        div { class: "md",
            for block in blocks { {BlockView(block)} }
        }
    }
}
