//! Shows YAML in the editor of GPUI Kit, with the colours of the core.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::input::{EditorState, HighlightStyleResolver, InputHighlighter, Rope};
use gpui_kit::*;
use podscope_core::yaml::{color, is_colored_in_editor, Token};

/// An editor with this text. It is not for typing when `readonly`, and then
/// longer texts have colours too.
pub fn editor(
    text: String,
    readonly: bool,
    window: &mut Window,
    cx: &mut App,
) -> Entity<EditorState> {
    let factory = move |_: &str| {
        let colors: Box<dyn InputHighlighter> = Box::new(Colors {
            readonly,
            pieces: Vec::new(),
        });
        Some(colors)
    };
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .line_number(false)
            .folding(false)
            .soft_wrap(false)
            .default_value(text);
        state.set_highlighter_factory(Rc::new(factory), cx);
        state
    })
}

/// The name that a piece has in the theme.
fn style_name(token: Token) -> &'static str {
    match token {
        Token::Plain => "",
        Token::Key => "property",
        Token::Text => "string",
        Token::Number => "number",
        Token::Word => "boolean",
        Token::Comment => "comment",
        Token::Mark => "punctuation",
    }
}

struct Colors {
    readonly: bool,
    /// Where each piece ends and what it is, over the whole text.
    pieces: Vec<(usize, Token)>,
}

fn pieces(text: &str) -> Vec<(usize, Token)> {
    let mut end = 0;
    let mut pieces = Vec::new();
    for line in color(text) {
        for (token, piece) in line {
            end += piece.len();
            pieces.push((end, token));
        }
        end += 1; // The line break.
        pieces.push((end, Token::Plain));
    }
    pieces
}

impl InputHighlighter for Colors {
    fn language(&self) -> SharedString {
        "yaml".into()
    }

    fn update(
        &mut self,
        _: Option<component::input::InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        let text = text.to_string();
        self.pieces = match self.readonly || is_colored_in_editor(&text) {
            true => pieces(&text),
            false => Vec::new(),
        };
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let first = self.pieces.partition_point(|(end, _)| *end <= range.start);
        let mut start = range.start;
        let mut styles = Vec::new();
        for (end, token) in &self.pieces[first..] {
            if start >= range.end {
                break;
            }
            let end = (*end).min(range.end);
            if end > start {
                let style = resolver.style(style_name(*token));
                styles.push((start..end, style.unwrap_or_default()));
                start = end;
            }
        }
        if start < range.end {
            styles.push((start..range.end, HighlightStyle::default()));
        }
        styles
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<component::input::FoldRange> {
        Vec::new()
    }
}
