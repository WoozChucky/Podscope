//! Markdown as blocks and spans, ready to draw: headings, bold/italic/code
//! spans, links, fenced code blocks, ordered and unordered lists (with `- [ ]` /
//! `- [x]` todo items), tables, blockquotes, rules and paragraphs.
//!
//! Deliberately small. It covers what the models emit and never panics on malformed input.

use url::{Position, Url};

/// A piece of a line that looks the same from start to end.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    /// The address that a click opens: always http or https.
    pub link: Option<String>,
    /// Says where the link before it leads: its host, or all of the address if
    /// the text is another one. The author did not write this.
    pub is_host: bool,
}

/// Reads `**bold**`, `*italic*`, `` `code` ``, `[links](https://…)` and bare
/// addresses. Marks without an end stay text.
///
/// What an AI writes is not to be trusted, so a link whose text hides its
/// address is followed by where it leads.
pub fn parse_inline(s: &str) -> Vec<Span> {
    let mut out = Vec::new();
    walk(s, &Span::default(), &mut out);
    out
}

/// The text as it is to be seen, without its marks.
pub fn plain(s: &str) -> String {
    parse_inline(s).into_iter().map(|span| span.text).collect()
}

/// Adds the pieces of `rest`, which look like `look` unless marked otherwise.
fn walk(mut rest: &str, look: &Span, out: &mut Vec<Span>) {
    while let Some(at) = rest.find(['*', '`', '[', '!', '<', 'h']) {
        push(out, look, &rest[..at]);
        rest = &rest[at..];
        rest = &rest[read(rest, look, out)..];
    }
    push(out, look, rest);
}

/// Adds what the mark at the start of `s` stands for. Returns its length.
fn read(s: &str, look: &Span, out: &mut Vec<Span>) -> usize {
    let mark = ["**", "*", "`"].into_iter().find(|m| s.starts_with(m));
    if let Some(mark) = mark {
        let inner = &s[mark.len()..];
        let Some(end) = inner.find(mark) else {
            push(out, look, mark);
            return mark.len();
        };
        let inner = &inner[..end];
        let mut look = look.clone();
        match mark {
            "`" => {
                look.code = true;
                push(out, &look, inner);
            }
            "**" => {
                look.bold = true;
                walk(inner, &look, out);
            }
            _ => {
                look.italic = true;
                walk(inner, &look, out);
            }
        }
        return end + 2 * mark.len();
    }
    let is_in_word = s.starts_with('h')
        && out
            .last()
            .is_some_and(|last| last.text.ends_with(char::is_alphanumeric));
    if look.link.is_none() && !is_in_word {
        if let Some((text, url, length)) = link(s) {
            push_link(text, &url, look, out);
            return length;
        }
    }
    // All marks are one byte long.
    push(out, look, &s[..1]);
    1
}

fn push_link(text: &str, url: &Url, look: &Span, out: &mut Vec<Span>) {
    let mut look = Span {
        link: Some(url.to_string()),
        ..look.clone()
    };
    let mut spans = Vec::new();
    match text.trim() {
        "" => push(&mut spans, &look, url.as_str()),
        // Marks in an address belong to it.
        text if address(text).is_some() => push(&mut spans, &look, text),
        text => walk(text, &look, &mut spans),
    }
    let seen: String = spans.iter().map(|span| span.text.as_str()).collect();
    out.append(&mut spans);
    let host = url.host_str().unwrap_or_default();
    let claimed = claimed(&seen, host);
    let is_other = claimed.as_ref().is_some_and(|claimed| {
        // Without a scheme, the text does not claim one.
        let has_other_scheme = seen.contains("://") && claimed.scheme() != url.scheme();
        has_other_scheme || claimed[Position::BeforeHost..] != url[Position::BeforeHost..]
    });
    // Letters that only look like others are written out in the host.
    let names_host = seen.to_ascii_lowercase().contains(host);
    look.is_host = true;
    if is_other && seen != host {
        push(out, &look, &format!(" ({url})"));
    } else if claimed.is_none() || !names_host {
        push(out, &look, &format!(" ({host})"));
    }
}

/// The address that the text of a link to `host` seems to be. The scheme can be
/// missing.
fn claimed(text: &str, host: &str) -> Option<Url> {
    let has_host = text.to_ascii_lowercase().starts_with(host);
    let is_one = has_host && !text.contains(char::is_whitespace);
    let whole = || address(&format!("https://{text}")).filter(|_| is_one);
    address(text).or_else(whole)
}

/// The text and the address of the link at the start of `s`, and its length.
fn link(s: &str) -> Option<(&str, Url, usize)> {
    if s.starts_with('<') {
        let text = enclosed(s, '<', '>')?;
        return Some((text, address(text)?, text.len() + 2));
    }
    if s.starts_with('h') {
        let text = bare_address(s);
        return Some((text, address(text)?, text.len()));
    }
    // An image is a link too: nothing is fetched.
    let link = s.strip_prefix('!').unwrap_or(s);
    let text = enclosed(link, '[', ']')?;
    let target = enclosed(&link[text.len() + 2..], '(', ')')?;
    // A title can follow the address.
    let url = target.split_whitespace().next()?;
    let url = address(url.trim_start_matches('<').trim_end_matches('>'))?;
    let length = s.len() - link.len() + text.len() + target.len() + 4;
    Some((text, url, length))
}

/// What `open` at the start of `s` and the `close` that belongs to it enclose.
fn enclosed(s: &str, open: char, close: char) -> Option<&str> {
    /// Enough for any link, so that a lot of open brackets stay quick to read.
    const LONGEST: usize = 4096;
    if !s.starts_with(open) {
        return None;
    }
    let mut depth = 0;
    for (at, c) in s.char_indices().take(LONGEST) {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(&s[open.len_utf8()..at]);
            }
        }
    }
    None
}

/// The address at the start of `s`, without the punctuation of the sentence.
fn bare_address(s: &str) -> &str {
    let is_end = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '|');
    let mut url = &s[..s.find(is_end).unwrap_or(s.len())];
    loop {
        let count = |c| url.matches(c).count();
        let is_extra = match url.chars().last() {
            Some('.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*') => true,
            Some(')') => count(')') > count('('),
            Some(']') => count(']') > count('['),
            _ => false,
        };
        if !is_extra {
            return url;
        }
        url = &url[..url.len() - 1];
    }
}

/// An address that a browser may open. One with a user name in it only looks
/// like that of another host.
fn address(s: &str) -> Option<Url> {
    let url = Url::parse(s).ok()?;
    let is_web = matches!(url.scheme(), "http" | "https") && url.host_str().is_some();
    let has_user = !url.username().is_empty() || url.password().is_some();
    (is_web && !has_user).then_some(url)
}

/// Adds text, to the last piece if that looks the same.
fn push(out: &mut Vec<Span>, look: &Span, more: &str) {
    if more.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        let text = std::mem::take(&mut last.text);
        let is_same = last == look;
        last.text = text;
        if is_same {
            last.text.push_str(more);
            return;
        }
    }
    out.push(Span {
        text: more.to_string(),
        ..look.clone()
    });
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

    /// The pieces, each with a letter for how it looks and the address.
    fn seen(s: &str) -> Vec<(String, &'static str, Option<String>)> {
        let spans = parse_inline(s).into_iter().map(|span| {
            let look = match (span.bold, span.italic, span.code, span.is_host) {
                (false, false, false, false) => "",
                (true, false, false, false) => "b",
                (false, true, false, false) => "i",
                (false, false, true, false) => "c",
                (true, false, true, false) => "bc",
                (false, false, false, true) => "h",
                other => panic!("{other:?}"),
            };
            (span.text, look, span.link)
        });
        spans.collect()
    }

    fn text(s: &str, look: &'static str) -> (String, &'static str, Option<String>) {
        (s.into(), look, None)
    }

    fn to(s: &str, look: &'static str, url: &str) -> (String, &'static str, Option<String>) {
        (s.into(), look, Some(url.into()))
    }

    #[test]
    fn spans_end_at_their_marker_and_open_ones_stay_text() {
        assert_eq!(
            seen("a **b** `c*` *d*"),
            [
                text("a ", ""),
                text("b", "b"),
                text(" ", ""),
                text("c*", "c"),
                text(" ", ""),
                text("d", "i"),
            ]
        );
        for open in ["*open", "2 * 3", "**open", "[ ] h [x] ![y] <z>", "a [b (c"] {
            assert_eq!(seen(open), [text(open, "")]);
        }
        assert_eq!(seen("2 * 3 `x`"), [text("2 * 3 ", ""), text("x", "c")]);
        assert_eq!(seen("**`x`**"), [text("x", "bc")]);
        assert_eq!(seen("****"), []);
    }

    #[test]
    fn a_link_says_where_it_leads() {
        let url = "https://kubernetes.io/docs/a_(b)";
        assert_eq!(
            seen(&format!("See [the `docs`]({url} \"Title\").")),
            [
                text("See ", ""),
                to("the ", "", url),
                to("docs", "c", url),
                to(" (kubernetes.io)", "h", url),
                text(".", ""),
            ]
        );
        // The text can claim something else.
        let evil = "https://evil.example/";
        assert_eq!(
            seen("[https://kubernetes.io](https://evil.example)"),
            [
                to("https://kubernetes.io", "", evil),
                to(" (https://evil.example/)", "h", evil)
            ]
        );
        // Also on the same host.
        let evil_path = "https://github.com/evil/tool";
        for text in [
            "https://github.com/kubernetes/kubernetes",
            "github.com/kubernetes/kubernetes",
            "http://github.com/evil/tool",
        ] {
            let more = format!(" ({evil_path})");
            assert_eq!(
                seen(&format!("[{text}]({evil_path})")),
                [to(text, "", evil_path), to(&more, "h", evil_path)]
            );
        }
        for text in [evil_path, "github.com/evil/tool"] {
            let link = format!("[{text}]({evil_path})");
            assert_eq!(seen(&link), [to(text, "", evil_path)]);
        }
        let docs = "https://kubernetes.io/docs";
        let link = format!("[kubernetes.io]({docs})");
        assert_eq!(seen(&link), [to("kubernetes.io", "", docs)]);
        // The third letter from the end of the name is Cyrillic.
        let alike = "https://kubern\u{435}tes.io/";
        let real = address(alike).unwrap();
        let host = format!(" ({})", real.host_str().unwrap());
        assert!(host.contains("xn--"));
        for s in [alike.to_string(), format!("[{alike}]({alike})")] {
            let expected = [to(alike, "", real.as_str()), to(&host, "h", real.as_str())];
            assert_eq!(seen(&s), expected, "{s}");
        }
        assert_eq!(
            seen("![x](https://evil.example)"),
            [to("x", "", evil), to(" (evil.example)", "h", evil)]
        );
        assert_eq!(seen("[](https://evil.example)"), [to(evil, "", evil)]);
    }

    #[test]
    fn an_address_in_the_text_is_a_link() {
        let url = "https://a.example/b?c=d*e";
        for (s, before, after) in [
            (format!("({url})."), "(", ")."),
            (format!("see <{url}>, or"), "see ", ", or"),
            (format!("see {url}, or"), "see ", ", or"),
        ] {
            let expected = [text(before, ""), to(url, "", url), text(after, "")];
            assert_eq!(seen(&s), expected, "{s}");
        }
        let marks = "https://a.example/*x*/`y`";
        let marks_up_to = "https://a.example/*x*/";
        assert_eq!(seen(marks)[0], to(marks_up_to, "", marks_up_to));
        let bold = seen("**https://a.example/b**");
        assert_eq!(
            bold,
            [to("https://a.example/b", "b", "https://a.example/b")]
        );
        assert_eq!(plain("**a** [b](https://c.example)"), "a b (c.example)");
    }

    #[test]
    fn other_addresses_are_not_links() {
        for s in [
            "[a](javascript:alert)",
            "[a](file:///C:/Windows/notepad.exe)",
            "[a](/docs)",
            "[a](https://kubernetes.io@evil.example)",
            "xhttps://a.example",
            "https://",
        ] {
            assert_eq!(seen(s), [text(s, "")], "{s}");
        }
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
