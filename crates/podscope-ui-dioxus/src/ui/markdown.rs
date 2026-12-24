//! A minimal Markdown renderer for AI replies: headings, bold/italic/code
//! spans, fenced code blocks, ordered and unordered lists (with `- [ ]` /
//! `- [x]` todo items), tables, blockquotes, rules and paragraphs.
//!
//! Deliberately small — it covers what the models emit and never panics on malformed input.

use dioxus::prelude::*;

// ------------------------------------------------------------------- parsing

enum Inline {
    Text(String),
    Bold(String),
    Italic(String),
    Code(String),
}

/// Scan for `**bold**`, `*italic*` and `` `code` `` spans. Unterminated
/// markers stay literal text; the nearest marker wins (bold before italic
/// on a tie).
fn parse_inline(s: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut rest = s;
    while !rest.is_empty() {
        let mut best: Option<(&'static str, Kind, usize)> = None;
        for (marker, kind, found) in [
            ("**", Kind::Bold, rest.find("**")),
            ("`", Kind::Code, rest.find('`')),
            ("*", Kind::Italic, rest.find('*')),
        ] {
            if let Some(i) = found {
                if best.map(|(_, _, b)| i < b).unwrap_or(true) {
                    best = Some((marker, kind, i));
                }
            }
        }
        let Some((marker, kind, pos)) = best else {
            out.push(Inline::Text(rest.to_string()));
            break;
        };
        if pos > 0 {
            out.push(Inline::Text(rest[..pos].to_string()));
        }
        let after = &rest[pos + marker.len()..];
        // Find the closing marker; when absent the rest is literal.
        let close = match kind {
            Kind::Bold => after.find("**"),
            Kind::Code => after.find('`'),
            Kind::Italic => after.find('*'),
        };
        match close {
            Some(end) => {
                let inner = &after[..end];
                out.push(match kind {
                    Kind::Bold => Inline::Bold(inner.to_string()),
                    Kind::Italic => Inline::Italic(inner.to_string()),
                    Kind::Code => Inline::Code(inner.to_string()),
                });
                rest = &after[end + marker.len()..];
            }
            None => {
                out.push(Inline::Text(rest.to_string()));
                break;
            }
        }
    }
    out
}

#[derive(Clone, Copy)]
enum Kind {
    Bold,
    Italic,
    Code,
}

struct ListItem {
    text: String,
    /// Some(true/false) for `- [x]` / `- [ ]` todo items.
    checked: Option<bool>,
}

enum Block {
    Heading {
        level: u8,
        text: String,
    },
    Code {
        lang: String,
        body: String,
    },
    List {
        ordered: bool,
        items: Vec<ListItem>,
    },
    Table {
        header: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Quote(Vec<String>),
    Rule,
    Para(String),
}

/// The level and text of a heading: one to six `#`, then a space.
fn heading(line: &str) -> Option<(u8, &str)> {
    let text = line.trim_start_matches('#');
    let level = line.len() - text.len();
    ((1..=6).contains(&level) && text.starts_with(' ')).then(|| (level as u8, text.trim()))
}

fn is_rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 3
        && t.chars().all(|c| c == '-' || c == '*' || c == '_')
        && t.chars()
            .filter(|&c| c == '-' || c == '*' || c == '_')
            .count()
            >= 3
}

fn is_table_sep(line: &str) -> bool {
    let t = line.trim();
    t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn split_row(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    t.split('|').map(str::trim).map(str::to_string).collect()
}

/// Whether a line starts an unordered (`-`/`*`/`+`) or ordered (`1.`) list
/// item, and the item text.
fn bullet(l: &str) -> Option<(bool, &str)> {
    let t = l.trim_start();
    if let Some(rest) = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("+ "))
    {
        return Some((false, rest));
    }
    // Ordered: digits, dot, space.
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        if let Some(rest) = t[digits.len()..].strip_prefix(". ") {
            return Some((true, rest));
        }
    }
    None
}

/// Split a Markdown document into blocks, line by line.
fn parse(md: &str) -> Vec<Block> {
    let lines: Vec<&str> = md.lines().collect();
    let mut blocks: Vec<Block> = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        // Fenced code block.
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim().to_string();
            let mut body = String::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                body.push_str(lines[i]);
                body.push('\n');
                i += 1;
            }
            i += 1; // closing fence
            blocks.push(Block::Code { lang, body });
            continue;
        }

        // Blank line: block separator.
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Heading.
        if let Some((level, text)) = heading(trimmed) {
            blocks.push(Block::Heading {
                level,
                text: text.to_string(),
            });
            i += 1;
            continue;
        }

        // Horizontal rule.
        if is_rule(trimmed) {
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }

        // Table: a `|` row followed by a separator row.
        if trimmed.starts_with('|') && i + 1 < lines.len() && is_table_sep(lines[i + 1]) {
            let header = split_row(trimmed);
            let mut rows = Vec::new();
            i += 2;
            while i < lines.len() && lines[i].trim().starts_with('|') {
                rows.push(split_row(lines[i].trim()));
                i += 1;
            }
            blocks.push(Block::Table { header, rows });
            continue;
        }

        // Lists (unordered `-`/`*`/`+`, ordered `1.`), with todo items.
        if let Some((ordered, _item)) = bullet(line) {
            let mut items = Vec::new();
            while i < lines.len() {
                let Some((o, item)) = bullet(lines[i]) else {
                    break;
                };
                if o != ordered {
                    break;
                }
                let trimmed_item = item.trim();
                let (text, checked) = if trimmed_item == "[ ]" {
                    (String::new(), Some(false))
                } else if trimmed_item == "[x]" || trimmed_item == "[X]" {
                    (String::new(), Some(true))
                } else if let Some(rest) = trimmed_item.strip_prefix("[ ] ") {
                    (rest.trim().to_string(), Some(false))
                } else if let Some(rest) = trimmed_item
                    .strip_prefix("[x] ")
                    .or_else(|| trimmed_item.strip_prefix("[X] "))
                {
                    (rest.trim().to_string(), Some(true))
                } else {
                    (trimmed_item.to_string(), None)
                };
                items.push(ListItem { text, checked });
                i += 1;
            }
            blocks.push(Block::List { ordered, items });
            continue;
        }

        // Blockquote.
        if let Some(q) = trimmed.strip_prefix("> ") {
            let mut quote = vec![q.to_string()];
            i += 1;
            while i < lines.len() {
                let t = lines[i].trim();
                if let Some(q) = t.strip_prefix("> ") {
                    quote.push(q.to_string());
                    i += 1;
                } else if !t.is_empty() {
                    // Lazy continuation of the quoted paragraph.
                    quote.push(t.to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::Quote(quote));
            continue;
        }

        // Paragraph: runs until a blank line or a new block start.
        let mut para = vec![trimmed.to_string()];
        i += 1;
        while i < lines.len() {
            let t = lines[i].trim();
            if t.is_empty()
                || t.starts_with("```")
                || heading(t).is_some()
                || t.starts_with('|')
                || t.starts_with("> ")
                || bullet(lines[i]).is_some()
                || is_rule(t)
            {
                break;
            }
            para.push(t.to_string());
            i += 1;
        }
        blocks.push(Block::Para(para.join("\n")));
    }

    blocks
}

// ----------------------------------------------------------------- rendering

// These render helpers follow the dioxus component naming convention
// (PascalCase) even though they are plain functions returning Element.
#[allow(non_snake_case)]
fn InlineSpan(inline: Inline) -> Element {
    match inline {
        Inline::Text(t) => rsx! { "{t}" },
        Inline::Bold(t) => rsx! { strong { "{t}" } },
        Inline::Italic(t) => rsx! { em { "{t}" } },
        Inline::Code(t) => rsx! { code { "{t}" } },
    }
}

#[allow(non_snake_case)]
fn InlineText(text: String) -> Element {
    let parts = parse_inline(&text);
    rsx! { for part in parts { {InlineSpan(part)} } }
}

fn todo_mark(checked: bool) -> &'static str {
    if checked {
        "☑"
    } else {
        "☐"
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_have_one_to_six_marks_and_a_space() {
        assert_eq!(heading("# Title"), Some((1, "Title")));
        assert_eq!(heading("## What's new"), Some((2, "What's new")));
        assert_eq!(heading("###### Small"), Some((6, "Small")));
        assert_eq!(heading("####### Too many"), None);
        assert_eq!(heading("#1234 is an issue"), None);
        assert_eq!(heading("text"), None);
    }
}
