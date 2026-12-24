//! YAML with colors, to read or to edit.

use dioxus::prelude::*;
use podscope_core::yaml::{color, is_colored_in_editor, Token, MAX_LINES};

use crate::ui::text_box::TextBox;

fn token_class(token: Token) -> &'static str {
    match token {
        Token::Plain => "",
        Token::Key => "y-key",
        Token::Text => "y-text",
        Token::Number => "y-number",
        Token::Word => "y-word",
        Token::Comment => "y-comment",
        Token::Mark => "y-mark",
    }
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
                span { class: token_class(token), "{piece}" }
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

/// YAML to edit: a plain text area, whose own text is invisible, in front of the
/// colored text. Both have the size of the text and scroll together.
#[component]
pub fn YamlEditor(
    text: Signal<String>,
    #[props(default)] class: String,
    #[props(default)] placeholder: String,
    #[props(default)] disabled: bool,
    /// Called after the user changed the text.
    on_input: Option<EventHandler<String>>,
) -> Element {
    let value = text.read().clone();
    let is_colored = is_colored_in_editor(&value);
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
                TextBox { text, label: "YAML", placeholder, disabled, spellcheck: false, on_input }
            }
        }
    }
}
