//! YAML with colors, to read or to edit.
//!
//! The coloring follows the text line by line and never changes it. It is not a
//! parser: what is half typed or wrong only gets a less fitting color.

use dioxus::prelude::*;

use crate::ui::text_box::TextBox;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
    /// Spaces, and text beyond [`MAX_LINES`].
    Plain,
    Key,
    Text,
    Number,
    /// `true`, `false` and `null`.
    Word,
    Comment,
    /// Dashes, colons, brackets, `|` and the like.
    Mark,
}

impl Token {
    fn class(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Key => "y-key",
            Self::Text => "y-text",
            Self::Number => "y-number",
            Self::Word => "y-word",
            Self::Comment => "y-comment",
            Self::Mark => "y-mark",
        }
    }
}

/// Longer texts, such as large custom resource definitions, continue without
/// colors, so that they still open at once.
const MAX_LINES: usize = 5000;

/// What the lines before leave open.
enum Open {
    Nothing,
    /// The text after `|` or `>`, which is indented by more than this.
    Block(usize),
    /// A text in quotes that goes on.
    Quote(char),
}

type Line<'a> = Vec<(Token, &'a str)>;

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Where the text in quotes at the start of `text` ends, after the quote.
/// `from` is the number of bytes to skip, 1 for the opening quote.
fn quote_end(text: &str, quote: char, from: usize) -> Option<usize> {
    let mut chars = text[from..].char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && quote == '"' {
            chars.next();
        } else if c == quote {
            // Two single quotes stand for one.
            if quote == '\'' && chars.peek().is_some_and(|(_, next)| *next == '\'') {
                chars.next();
            } else {
                return Some(from + at + 1);
            }
        }
    }
    None
}

/// The length of the key that `text` starts with, if a colon follows it.
fn key_len(text: &str) -> Option<usize> {
    let ends_key = |rest: &str| {
        let after = rest.strip_prefix(':');
        after.is_some_and(|after| after.is_empty() || after.starts_with([' ', '\t']))
    };
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''));
    if let Some(quote) = quote {
        let end = quote_end(text, quote, 1)?;
        return ends_key(&text[end..]).then_some(end);
    }
    if text.starts_with(['{', '[', '#', '|', '>', '&', '*', '!']) {
        return None;
    }
    let comment = text.find(" #").unwrap_or(text.len());
    let mut colons = text[..comment].match_indices(':').map(|(at, _)| at);
    colons.find(|at| *at > 0 && ends_key(&text[*at..]))
}

fn scalar(text: &str) -> Token {
    if matches!(
        text,
        "true" | "false" | "True" | "False" | "null" | "Null" | "~"
    ) {
        return Token::Word;
    }
    let digits = text.trim_start_matches(['-', '+']);
    if digits.starts_with(|c: char| c.is_ascii_digit()) && digits.parse::<f64>().is_ok() {
        return Token::Number;
    }
    Token::Text
}

/// Adds `text` with the spaces around it apart.
fn push_trimmed<'a>(line: &mut Line<'a>, text: &'a str, token: impl Fn(&str) -> Token) {
    let start = text.len() - text.trim_start().len();
    let end = start + text.trim().len();
    line.push((Token::Plain, &text[..start]));
    line.push((token(&text[start..end]), &text[start..end]));
    line.push((Token::Plain, &text[end..]));
}

/// `{a: 1, b: [x, "y"]}` on one line.
fn flow<'a>(line: &mut Line<'a>, mut text: &'a str) {
    while let Some(first) = text.chars().next() {
        let len = match first {
            '{' | '}' | '[' | ']' | ',' | ':' => {
                line.push((Token::Mark, &text[..1]));
                1
            }
            '"' | '\'' => {
                let end = quote_end(text, first, 1).unwrap_or(text.len());
                let is_key = text[end..].starts_with(':');
                line.push((if is_key { Token::Key } else { Token::Text }, &text[..end]));
                end
            }
            _ => {
                let ends = |(at, c): (usize, char)| {
                    let colon = c == ':' && text[at + 1..].starts_with([' ', '\t']);
                    (matches!(c, '{' | '}' | '[' | ']' | ',') || colon).then_some(at)
                };
                let end = text.char_indices().find_map(ends).unwrap_or(text.len());
                let is_key = text[end..].starts_with(':');
                push_trimmed(line, &text[..end], |t| {
                    if is_key {
                        Token::Key
                    } else {
                        scalar(t)
                    }
                });
                end
            }
        };
        text = &text[len..];
    }
}

/// A value and what follows it on the line. `indent` is that of its owner.
fn value<'a>(line: &mut Line<'a>, text: &'a str, indent: usize) -> Open {
    let start = text.len() - text.trim_start().len();
    line.push((Token::Plain, &text[..start]));
    let mut text = &text[start..];
    // An anchor, alias or type before the value.
    while text.starts_with(['&', '*', '!']) {
        let end = text.find(' ').map_or(text.len(), |at| at + 1);
        line.push((Token::Mark, &text[..end]));
        text = &text[end..];
    }
    match text.chars().next() {
        None => {}
        Some('#') => line.push((Token::Comment, text)),
        Some(quote @ ('"' | '\'')) => match quote_end(text, quote, 1) {
            Some(end) => {
                line.push((Token::Text, &text[..end]));
                line.push((Token::Comment, &text[end..]));
            }
            None => {
                line.push((Token::Text, text));
                return Open::Quote(quote);
            }
        },
        Some('{' | '[') => flow(line, text),
        Some(first) => {
            let end = text.find(" #").unwrap_or(text.len());
            let (before, comment) = text.split_at(end);
            let is_block = matches!(first, '|' | '>')
                && before[1..]
                    .trim_end()
                    .chars()
                    .all(|c| matches!(c, '+' | '-' | '1'..='9'));
            if is_block {
                line.push((Token::Mark, before));
            } else {
                push_trimmed(line, before, scalar);
            }
            line.push((Token::Comment, comment));
            if is_block {
                return Open::Block(indent);
            }
        }
    }
    Open::Nothing
}

fn color_line<'a>(full: &'a str, open: Open) -> (Line<'a>, Open) {
    let mut line = Line::new();
    let mut indent = indent_of(full);
    match open {
        Open::Block(owner) if indent > owner || full.trim().is_empty() => {
            return (vec![(Token::Text, full)], Open::Block(owner));
        }
        Open::Quote(quote) => {
            return match quote_end(full, quote, 0) {
                Some(end) => {
                    let line = vec![(Token::Text, &full[..end]), (Token::Comment, &full[end..])];
                    (line, Open::Nothing)
                }
                None => (vec![(Token::Text, full)], open),
            };
        }
        _ => {}
    }
    line.push((Token::Plain, &full[..indent]));
    let mut text = &full[indent..];
    if text.starts_with("---") || text.starts_with("...") {
        line.push((Token::Mark, text));
        return (line, Open::Nothing);
    }
    // The items of a list can start with further lists.
    while text == "-" || text.starts_with("- ") {
        let after = text[1..].trim_start_matches(' ');
        let len = text.len() - after.len();
        line.push((Token::Mark, &text[..len]));
        text = after;
        if text.is_empty() || key_len(text).is_some() || text.starts_with("- ") {
            indent += len;
        }
    }
    if let Some(len) = key_len(text) {
        line.push((Token::Key, &text[..len]));
        line.push((Token::Mark, ":"));
        text = &text[len + 1..];
    }
    let open = value(&mut line, text, indent);
    (line, open)
}

/// The lines of a text, in colored pieces that add up to it.
fn color(text: &str) -> Vec<Line<'_>> {
    let mut open = Open::Nothing;
    text.split('\n')
        .enumerate()
        .map(|(index, full)| {
            if index >= MAX_LINES {
                return vec![(Token::Plain, full)];
            }
            let (mut line, next) = color_line(full, std::mem::replace(&mut open, Open::Nothing));
            open = next;
            line.retain(|(_, piece)| !piece.is_empty());
            line
        })
        .collect()
}

/// One line. It is only drawn again when it changes, which keeps typing in a
/// long text fast.
#[component]
fn ColoredLine(pieces: Vec<(Token, String)>) -> Element {
    rsx! {
        for (token, piece) in pieces {
            if token == Token::Plain {
                "{piece}"
            } else {
                span { class: token.class(), "{piece}" }
            }
        }
        "\n"
    }
}

/// The colored lines, for a `pre`.
#[component]
fn Colored(text: String) -> Element {
    let lines = color(&text);
    let rest = lines.get(MAX_LINES..).unwrap_or_default();
    let rest: Vec<&str> = rest
        .iter()
        .map(|line| line.first().map_or("", |(_, piece)| *piece))
        .collect();
    let rest = rest.join("\n");
    let lines = lines.iter().take(MAX_LINES).map(|line| {
        let pieces = line
            .iter()
            .map(|(token, piece)| (*token, piece.to_string()));
        pieces.collect::<Vec<_>>()
    });
    rsx! {
        for (index, pieces) in lines.enumerate() {
            ColoredLine { key: "{index}", pieces }
        }
        "{rest}"
    }
}

/// YAML to read.
#[component]
pub fn YamlView(text: String, #[props(default)] class: String) -> Element {
    rsx! {
        pre { class: "yaml-view {class}", Colored { text } }
    }
}

/// Longer texts are edited without colors: following each letter would take
/// too long.
const MAX_EDITED_LINES: usize = 2000;

/// YAML to edit: a plain text area, whose own text is invisible, in front of the
/// colored text. Both have the size of the text and scroll together.
#[component]
pub fn YamlEditor(
    text: Signal<String>,
    #[props(default)] class: String,
    #[props(default)] placeholder: String,
    #[props(default)] disabled: bool,
) -> Element {
    let value = text.read().clone();
    let is_colored = value.split('\n').nth(MAX_EDITED_LINES).is_none();
    let plain = if is_colored { "" } else { "plain" };
    rsx! {
        div { class: "yaml-editor yaml-layers {plain} {class}", "data-scrolls-text": "true",
            div { class: "yaml-sheet",
                pre { "aria-hidden": "true",
                    if is_colored {
                        Colored { text: value }
                    } else {
                        "{value}\n"
                    }
                }
                TextBox { text, label: "YAML", placeholder, disabled, spellcheck: false }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pieces of a kind, line by line.
    fn pieces(text: &str, token: Token) -> Vec<&str> {
        let lines = color(text).into_iter().flatten();
        lines.filter(|(t, _)| *t == token).map(|(_, s)| s).collect()
    }

    #[test]
    fn a_manifest_is_told_apart() {
        let text = "# note\nkind: Pod # why\nspec:\n  - name: \"a: b\"\n    port: 80\n    on: true\n    image: busybox:1.37\n    \"x/y\": 'it''s'\n    at: 2026-12-23T09:36:12Z";
        assert_eq!(
            pieces(text, Token::Key),
            ["kind", "spec", "name", "port", "on", "image", "\"x/y\"", "at"]
        );
        assert_eq!(
            pieces(text, Token::Text),
            [
                "Pod",
                "\"a: b\"",
                "busybox:1.37",
                "'it''s'",
                "2026-12-23T09:36:12Z"
            ]
        );
        assert_eq!(pieces(text, Token::Number), ["80"]);
        assert_eq!(pieces(text, Token::Word), ["true"]);
        assert_eq!(pieces(text, Token::Comment), ["# note", " # why"]);
    }

    #[test]
    fn a_block_of_text_ends_where_its_indentation_does() {
        let text =
            "run: |-\n  key: no\n\n  # no\nnext: 1\nlist:\n- |\n  a: b\n- c: >\n    d: e\n  f: 2";
        assert_eq!(pieces(text, Token::Key), ["run", "next", "list", "c", "f"]);
        assert_eq!(
            pieces(text, Token::Text),
            ["  key: no", "  # no", "  a: b", "    d: e"]
        );
    }

    #[test]
    fn quotes_can_span_lines_and_flow_has_keys() {
        let text = "a: \"one\n  b: two\" \nc: {d: 1, e: [x, \"y\"]}\nf: []";
        assert_eq!(pieces(text, Token::Key), ["a", "c", "d", "e", "f"]);
        assert_eq!(
            pieces(text, Token::Text),
            ["\"one", "  b: two\"", "x", "\"y\""]
        );
    }

    #[test]
    fn coloring_never_changes_the_text() {
        let mut texts: Vec<String> = [
            "",
            "\n\n",
            "-",
            "- - a",
            "- -c",
            ":",
            ": x",
            "a:",
            "a: |x",
            "a: |2-  # c\n   t",
            "'",
            "\"\\",
            "\"\\\"",
            "a: \"é\\é\" ü",
            "{",
            "[a, 'b",
            "{é: ü, :}",
            "a: &x *y !!str z",
            "a: *",
            "\ta: b\r",
            "--- # x",
            "a:  b  ",
            "a: 'x' trailing",
            "é: ü # ñ",
            "a: b: c",
        ]
        .map(String::from)
        .to_vec();
        texts.push("a: 1\n".repeat(MAX_LINES + 3));
        // Every way to stop typing halfway.
        let typed =
            "spec:\n- \"kéy\": {a: 'b', c: [1, ~]} # d\n  e: |-\n    ü: f\n  g: \"h\\\"\n   i\"";
        texts.extend(typed.char_indices().map(|(at, _)| typed[..at].to_string()));
        for text in texts {
            let lines: Vec<String> = color(&text)
                .into_iter()
                .map(|line| line.into_iter().map(|(_, piece)| piece).collect())
                .collect();
            assert_eq!(lines.join("\n"), text);
        }
    }
}
