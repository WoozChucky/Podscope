//! Marked text in logs and terminals, whose lines are not all drawn.

use std::ops::Range;

/// A place in the text. Lines are counted from the first one there ever was,
/// so that a place stays the same when old lines go away. What a column is,
/// bytes or cells, is up to the text.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Place {
    pub line: usize,
    pub column: usize,
}

/// The text from where the mouse went down to where it is now. Either can come
/// first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Selection {
    pub from: Place,
    pub to: Place,
}

impl Selection {
    pub fn at(place: Place) -> Self {
        Self {
            from: place,
            to: place,
        }
    }

    pub fn on(line: usize, columns: Range<usize>) -> Self {
        let place = |column| Place { line, column };
        Self {
            from: place(columns.start),
            to: place(columns.end),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.from == self.to
    }

    /// The first and the last line with marked text.
    pub fn lines(&self) -> (usize, usize) {
        let (first, last) = self.ends();
        (first.line, last.line)
    }

    /// The marked columns of a line that has `length` of them.
    pub fn columns(&self, line: usize, length: usize) -> Option<Range<usize>> {
        let (first, last) = self.ends();
        if self.is_empty() || line < first.line || line > last.line {
            return None;
        }
        let start = if line == first.line { first.column } else { 0 };
        let end = if line == last.line {
            last.column.min(length)
        } else {
            length
        };
        Some(start.min(end)..end)
    }

    fn ends(&self) -> (Place, Place) {
        (self.from.min(self.to), self.from.max(self.to))
    }
}

/// The word at a column, for a double click. `chars` are those of the line with
/// their columns, and `length` is where it ends. Names of Pods, paths and
/// addresses count as one word.
pub fn word_at(
    chars: impl Iterator<Item = (usize, char)>,
    length: usize,
    column: usize,
) -> Range<usize> {
    let kind = |c: char| {
        if c.is_whitespace() {
            0
        } else if c.is_alphanumeric() || "-_./:@~".contains(c) {
            1
        } else {
            2
        }
    };
    let mut start = 0;
    let mut last = None;
    for (place, c) in chars {
        if last != Some(kind(c)) {
            if place > column {
                return start..place;
            }
            start = place;
            last = Some(kind(c));
        }
    }
    start..length
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_covers_the_lines_between_its_ends() {
        let place = |line, column| Place { line, column };
        let marked = Selection {
            from: place(5, 3),
            to: place(3, 4),
        };
        assert_eq!(marked.lines(), (3, 5));
        assert_eq!(marked.columns(2, 9), None);
        assert_eq!(marked.columns(3, 9), Some(4..9));
        assert_eq!(marked.columns(4, 9), Some(0..9));
        assert_eq!(marked.columns(5, 9), Some(0..3));
        assert_eq!(marked.columns(6, 9), None);
        // The line can be shorter than the place in it.
        assert_eq!(marked.columns(3, 2), Some(2..2));
        assert_eq!(Selection::at(place(1, 1)).columns(1, 9), None);
    }

    #[test]
    fn a_double_click_finds_the_word() {
        let word = |column| {
            let line = "get pod/web-1 (ok)";
            &line[word_at(line.char_indices(), line.len(), column)]
        };
        assert_eq!(word(0), "get");
        assert_eq!(word(6), "pod/web-1");
        assert_eq!(word(3), " ");
        assert_eq!(word(15), "ok");
        assert_eq!(word(99), ")");
        assert_eq!(word_at(std::iter::empty(), 0, 3), 0..0);
    }
}
