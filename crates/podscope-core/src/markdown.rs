//! Markdown as blocks and spans, ready to draw: headings, bold/italic/code
//! spans, fenced code blocks, ordered and unordered lists (with `- [ ]` /
//! `- [x]` todo items), tables, blockquotes, rules and paragraphs.
//!
//! Deliberately small. It covers what the models emit and never panics on malformed input.

/// One styled run of text within a line.
#[derive(Clone, Debug, PartialEq)]
pub enum Inline {
    Text(String),
    Bold(String),
    Italic(String),
    Code(String),
}

/// Scan for `**bold**`, `*italic*` and `` `code` `` spans. Unterminated
/// markers stay literal text; the nearest marker wins (bold before italic
/// on a tie).
pub fn parse_inline(s: &str) -> Vec<Inline> {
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
            push_text(&mut out, rest);
            break;
        };
        if pos > 0 {
            push_text(&mut out, &rest[..pos]);
        }
        let after = &rest[pos + marker.len()..];
        // Find the closing marker. Without one, this one is just text.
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
                push_text(&mut out, marker);
                rest = after;
            }
        }
    }
    out
}

/// Adds text, to the last piece if that is text too.
fn push_text(out: &mut Vec<Inline>, more: &str) {
    if let Some(Inline::Text(text)) = out.last_mut() {
        text.push_str(more);
    } else {
        out.push(Inline::Text(more.to_string()));
    }
}

#[cfg(test)]
mod unclosed_marker_tests {
    use super::{parse_inline, Inline};

    #[test]
    fn a_marker_without_an_end_is_text() {
        let text = |s: &str| Inline::Text(s.to_string());
        assert_eq!(parse_inline("2 * 3"), [text("2 * 3")]);
        assert_eq!(
            parse_inline("2 * 3 `x`"),
            [text("2 * 3 "), Inline::Code("x".into())]
        );
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Bold,
    Italic,
    Code,
}

/// One entry of a list. Its text may hold spans, see [`parse_inline`].
#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    pub text: String,
    /// Some(true/false) for `- [x]` / `- [ ]` todo items.
    pub checked: Option<bool>,
}

/// One block of a document. Texts other than code may hold spans, see
/// [`parse_inline`].
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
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
pub fn parse(md: &str) -> Vec<Block> {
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

/// The box in front of a todo item.
pub fn todo_mark(checked: bool) -> &'static str {
    if checked {
        "☑"
    } else {
        "☐"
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

    #[test]
    fn spans_end_at_their_marker_and_open_ones_stay_text() {
        assert_eq!(
            parse_inline("a **b** `c*` *d*"),
            [
                Inline::Text("a ".into()),
                Inline::Bold("b".into()),
                Inline::Text(" ".into()),
                Inline::Code("c*".into()),
                Inline::Text(" ".into()),
                Inline::Italic("d".into()),
            ]
        );
        assert_eq!(parse_inline("*open"), [Inline::Text("*open".into())]);
    }

    #[test]
    fn a_document_becomes_blocks_in_order() {
        let blocks = parse("# T\none\ntwo\n\n- [x] done\n- plain\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n> q\nlazy\n\n---\n```yaml\nk: v\n");
        let item = |text: &str, checked| ListItem {
            text: text.into(),
            checked,
        };
        assert_eq!(
            blocks,
            [
                Block::Heading {
                    level: 1,
                    text: "T".into()
                },
                Block::Para("one\ntwo".into()),
                Block::List {
                    ordered: false,
                    items: vec![item("done", Some(true)), item("plain", None)]
                },
                Block::Table {
                    header: vec!["a".into(), "b".into()],
                    rows: vec![vec!["1".into(), "2".into()]]
                },
                Block::Quote(vec!["q".into(), "lazy".into()]),
                Block::Rule,
                Block::Code {
                    lang: "yaml".into(),
                    body: "k: v\n".into()
                },
            ]
        );
    }
}
