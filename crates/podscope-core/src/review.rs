//! Compares two states of an object line by line, for a review of what a change
//! will do.

use std::ops::Range;
use std::time::{Duration, Instant};

use serde_json::Value;
use similar::{capture_diff_slices_deadline, Algorithm, DiffOp};

use crate::yaml::key_len;

/// Of longer objects only the changed parts are shown, without a comparison
/// inside the lines.
pub const MAX_LINES: usize = 5000;

/// How many equal lines stay around a change.
const CONTEXT: usize = 3;

/// Folding fewer lines than this hides more than it saves.
const MIN_FOLDED: usize = 4;

/// Longer lines, such as files in one line, are drawn in parts of this many
/// characters.
const MAX_CHARS: usize = 2000;

/// The comparison gets coarser after this time.
const PATIENCE: Duration = Duration::from_secs(1);

const HIDDEN: &str = "••••••••";
const HIDDEN_AND_CHANGED: &str = "•••••••• changed";

/// A line on one of the sides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub text: String,
    /// The bytes of the text that the other side does not have. Empty if the
    /// whole line is only on this side.
    pub marks: Vec<Range<usize>>,
    /// Whether this goes on with the line above, which was too long.
    pub continues: bool,
}

/// What is side by side in a comparison.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// On both sides.
    Same(Line),
    /// Only on the old side.
    Removed(Line),
    /// Only on the new side.
    Added(Line),
    Changed(Line, Line),
    /// Equal lines that are not shown yet. There are no rows if they cannot be.
    Folded {
        lines: usize,
        rows: Vec<Row>,
    },
}

impl Row {
    /// The old and the new side.
    pub fn sides(&self) -> [Option<&Line>; 2] {
        match self {
            Self::Same(line) => [Some(line), Some(line)],
            Self::Removed(line) => [Some(line), None],
            Self::Added(line) => [None, Some(line)],
            Self::Changed(old, new) => [Some(old), Some(new)],
            Self::Folded { .. } => [None, None],
        }
    }

    /// The row in words, for those who do not see where it is.
    pub fn in_words(&self) -> String {
        match self {
            Self::Same(line) => line.text.clone(),
            Self::Removed(line) => format!("Removed: {}", line.text),
            Self::Added(line) => format!("Added: {}", line.text),
            Self::Changed(old, new) => {
                format!("Changed: {}, now: {}", old.text.trim(), new.text.trim())
            }
            Self::Folded { lines, .. } => format!("{lines} lines the same"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Comparison {
    pub rows: Vec<Row>,
    /// A changed line counts as one, and so do lines that come or go together.
    pub changes: usize,
    /// Whether this is only the changed parts, because of [`MAX_LINES`].
    pub is_shortened: bool,
}

/// What is different in `new`. The values of Secrets are left out of the result.
/// This can take a second.
pub fn compare(old: &Value, new: &Value) -> Comparison {
    let is_secret = |object: &Value| object["kind"] == "Secret" && object["apiVersion"] == "v1";
    if is_secret(old) || is_secret(new) {
        let (old, new) = without_values(old, new);
        return compare_texts(&text_of(&old), &text_of(&new), MAX_LINES);
    }
    compare_texts(&text_of(old), &text_of(new), MAX_LINES)
}

fn text_of(object: &Value) -> String {
    serde_yaml_ng::to_string(object).unwrap_or_else(|e| format!("# {e}"))
}

/// Two states of a Secret without its values. A changed one says only that.
/// `kubectl apply` keeps a copy of them in an annotation.
fn without_values(old: &Value, new: &Value) -> (Value, Value) {
    let (mut old_shown, mut new_shown) = (old.clone(), new.clone());
    let applied = "/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration";
    for path in ["/data", "/stringData", applied] {
        let (old, new) = (old.pointer(path), new.pointer(path));
        if let Some(shown) = old_shown.pointer_mut(path) {
            hide(shown, None);
        }
        if let Some(shown) = new_shown.pointer_mut(path) {
            hide(shown, old.zip(new));
        }
    }
    (old_shown, new_shown)
}

/// Replaces a value, or those of a map. `states` are the old and the new one if
/// there are both, to say what has changed.
fn hide(shown: &mut Value, states: Option<(&Value, &Value)>) {
    if let Value::Object(map) = shown {
        for (key, shown) in map {
            let states = states.and_then(|(old, new)| old.get(key).zip(new.get(key)));
            // A value that is a map again, which no server accepts.
            *shown = Value::Null;
            hide(shown, states);
        }
        return;
    }
    let is_changed = states.is_some_and(|(old, new)| old != new);
    let text = if is_changed {
        HIDDEN_AND_CHANGED
    } else {
        HIDDEN
    };
    *shown = text.into();
}

fn lines_of(text: &str) -> Vec<&str> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    text.split('\n').collect()
}

fn compare_texts(old: &str, new: &str, max_lines: usize) -> Comparison {
    let (old, new) = (lines_of(old), lines_of(new));
    let is_shortened = old.len().max(new.len()) > max_lines;
    let mut pairing = Pairing {
        old: &old,
        new: &new,
        in_lines: !is_shortened,
        deadline: Instant::now() + PATIENCE,
        rows: Vec::new(),
    };
    let ops = capture_diff_slices_deadline(Algorithm::Patience, &old, &new, Some(pairing.deadline));
    for op in ops {
        pairing.add(op);
    }
    let rows = pairing.rows;
    let changes = count(&rows);
    let rows = fold(rows, !is_shortened);
    Comparison {
        rows: rows.into_iter().flat_map(split).collect(),
        changes,
        is_shortened,
    }
}

impl Comparison {
    /// Shows the lines that are folded in this row.
    pub fn open(&mut self, at: usize) {
        if let Some(Row::Folded { rows, .. }) = self.rows.get_mut(at) {
            if !rows.is_empty() {
                let rows = std::mem::take(rows);
                self.rows.splice(at..=at, rows);
            }
        }
    }
}

/// Finds out which of the replaced lines belong together.
struct Pairing<'a> {
    old: &'a [&'a str],
    new: &'a [&'a str],
    /// Whether to look into the lines.
    in_lines: bool,
    deadline: Instant,
    rows: Vec<Row>,
}

impl Pairing<'_> {
    fn add(&mut self, op: DiffOp) {
        match op {
            DiffOp::Equal { old_index, len, .. } => {
                let lines = &self.old[old_index..old_index + len];
                self.rows
                    .extend(lines.iter().map(|text| Row::Same(line(text))));
            }
            DiffOp::Delete { .. } | DiffOp::Insert { .. } => {
                self.alone(op.old_range(), op.new_range());
            }
            DiffOp::Replace { .. } => self.replaced(op.old_range(), op.new_range()),
        }
    }

    /// Lines without a counterpart.
    fn alone(&mut self, old: Range<usize>, new: Range<usize>) {
        let (old, new) = (&self.old[old], &self.new[new]);
        let old = old.iter().map(|text| Row::Removed(line(text)));
        let new = new.iter().map(|text| Row::Added(line(text)));
        self.rows.extend(old.chain(new));
    }

    /// Lines that became others. Those with the same key belong together.
    fn replaced(&mut self, old: Range<usize>, new: Range<usize>) {
        // Lines without a key get something that no other line has.
        let keys = |lines: &'_ [&'_ str], first: usize| -> Vec<(String, usize)> {
            let numbers = (first..).step_by(2);
            let keys = lines.iter().zip(numbers).map(|(line, number)| {
                key_of(line).map_or((String::new(), number), |key| (key.to_string(), 0))
            });
            keys.collect()
        };
        let old_keys = keys(&self.old[old.clone()], 1);
        let new_keys = keys(&self.new[new.clone()], 2);
        let deadline = Some(self.deadline);
        let ops = capture_diff_slices_deadline(Algorithm::Myers, &old_keys, &new_keys, deadline);
        for op in ops {
            let (from_old, from_new) = (op.old_range(), op.new_range());
            let here_old = old.start + from_old.start..old.start + from_old.end;
            let here_new = new.start + from_new.start..new.start + from_new.end;
            match op {
                DiffOp::Equal { .. } => {
                    for (old, new) in here_old.zip(here_new) {
                        self.pair(old, new);
                    }
                }
                _ => self.alike(here_old, here_new),
            }
        }
    }

    /// Like [`Pairing::replaced`], for lines that have no key in common. They
    /// belong together if they are alike.
    fn alike(&mut self, old: Range<usize>, new: Range<usize>) {
        const MOST: usize = 200;
        const AHEAD: usize = 8;
        let (mut old_done, mut new_done) = (old.start, new.start);
        if self.in_lines && old.len() <= MOST && new.len() <= MOST {
            for at in old.clone() {
                let ahead = new_done..new.end.min(new_done + AHEAD);
                let found = ahead.into_iter().find(|other| {
                    let (_, _, shared) = marks(self.old[at], self.new[*other], self.deadline);
                    shared >= 0.5
                });
                if let Some(other) = found {
                    self.alone(old_done..at, new_done..other);
                    self.pair(at, other);
                    (old_done, new_done) = (at + 1, other + 1);
                }
            }
        }
        self.alone(old_done..old.end, new_done..new.end);
    }

    fn pair(&mut self, old: usize, new: usize) {
        let (old, new) = (self.old[old], self.new[new]);
        if old == new {
            self.rows.push(Row::Same(line(old)));
            return;
        }
        let (mut old_line, mut new_line) = (line(old), line(new));
        if self.in_lines {
            let (old_marks, new_marks, _) = marks(old, new, self.deadline);
            (old_line.marks, new_line.marks) = (old_marks, new_marks);
        }
        self.rows.push(Row::Changed(old_line, new_line));
    }
}

fn line(text: &str) -> Line {
    Line {
        text: text.to_string(),
        ..Line::default()
    }
}

/// The start of a line up to the end of its key.
fn key_of(line: &str) -> Option<&str> {
    let start = line.len() - line.trim_start_matches([' ', '-']).len();
    Some(&line[..start + key_len(&line[start..])?])
}

/// Words, and everything between them one by one.
fn words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let end = at + c.len_utf8();
        let goes_on = chars.peek().is_some_and(|(_, next)| {
            (c.is_alphanumeric() && next.is_alphanumeric()) || (c == ' ' && *next == ' ')
        });
        if !goes_on {
            words.push(&text[start..end]);
            start = end;
        }
    }
    words
}

/// What is different in two lines, and how much of them is not, from 0 to 1.
fn marks(old: &str, new: &str, deadline: Instant) -> (Vec<Range<usize>>, Vec<Range<usize>>, f64) {
    let (old_words, new_words) = (words(old), words(new));
    let ops =
        capture_diff_slices_deadline(Algorithm::Myers, &old_words, &new_words, Some(deadline));
    let (mut old_marks, mut new_marks) = (Vec::new(), Vec::new());
    let (mut old_at, mut new_at, mut shared) = (0, 0, 0);
    for op in ops {
        let (old_op, new_op) = (&old_words[op.old_range()], &new_words[op.new_range()]);
        let len = |words: &[&str]| words.iter().map(|word| word.len()).sum::<usize>();
        let (old_len, new_len) = (len(old_op), len(new_op));
        if matches!(op, DiffOp::Equal { .. }) {
            shared += old_op.concat().trim().len();
        } else {
            mark(&mut old_marks, old_at..old_at + old_len);
            mark(&mut new_marks, new_at..new_at + new_len);
        }
        old_at += old_len;
        new_at += new_len;
    }
    let all = old.trim().len().max(new.trim().len()).max(1);
    (old_marks, new_marks, shared as f64 / all as f64)
}

/// Adds a mark, together with the last one if hardly anything is between them.
fn mark(marks: &mut Vec<Range<usize>>, next: Range<usize>) {
    if next.is_empty() {
        return;
    }
    match marks.last_mut() {
        Some(last) if next.start - last.end < 2 => last.end = next.end,
        _ => marks.push(next),
    }
}

fn count(rows: &[Row]) -> usize {
    let is_alone = |row: &Row| matches!(row, Row::Removed(_) | Row::Added(_));
    let mut count = 0;
    let mut goes_on = false;
    for row in rows {
        let alone = is_alone(row);
        if matches!(row, Row::Changed(..)) || (alone && !goes_on) {
            count += 1;
        }
        goes_on = alone;
    }
    count
}

/// Folds equal lines that are not near a change.
fn fold(rows: Vec<Row>, can_open: bool) -> Vec<Row> {
    let mut folded = Vec::new();
    let mut same: Vec<Row> = Vec::new();
    let count = rows.len();
    for (at, row) in rows.into_iter().enumerate() {
        let is_same = matches!(row, Row::Same(_));
        let mut other = None;
        if is_same {
            same.push(row);
        } else {
            other = Some(row);
        }
        let is_last = at + 1 == count;
        if is_same && !is_last {
            continue;
        }
        let before = if folded.is_empty() { 0 } else { CONTEXT };
        let after = if is_same { 0 } else { CONTEXT };
        let mut run = std::mem::take(&mut same);
        if run.len() >= before + after + MIN_FOLDED {
            let tail = run.split_off(run.len() - after);
            let rows = run.split_off(before);
            folded.extend(run);
            folded.push(Row::Folded {
                lines: rows.len(),
                rows: if can_open { rows } else { Vec::new() },
            });
            folded.extend(tail);
        } else {
            folded.extend(run);
        }
        folded.extend(other);
    }
    folded
}

/// Divides a row with long lines into several.
fn split(row: Row) -> Vec<Row> {
    match row {
        Row::Same(line) => split_line(line).into_iter().map(Row::Same).collect(),
        Row::Removed(line) => split_line(line).into_iter().map(Row::Removed).collect(),
        Row::Added(line) => split_line(line).into_iter().map(Row::Added).collect(),
        Row::Changed(old, new) => {
            let (mut old, mut new) = (split_line(old).into_iter(), split_line(new).into_iter());
            let rows = std::iter::from_fn(|| match (old.next(), new.next()) {
                (Some(old), Some(new)) => Some(Row::Changed(old, new)),
                (Some(old), None) => Some(Row::Removed(old)),
                (None, Some(new)) => Some(Row::Added(new)),
                (None, None) => None,
            });
            rows.collect()
        }
        Row::Folded { lines, rows } => vec![Row::Folded {
            lines,
            rows: rows.into_iter().flat_map(split).collect(),
        }],
    }
}

fn split_line(line: Line) -> Vec<Line> {
    if line.text.len() <= MAX_CHARS {
        return vec![line];
    }
    let starts = line.text.char_indices().step_by(MAX_CHARS);
    let starts: Vec<usize> = starts.map(|(at, _)| at).collect();
    let ends = starts.iter().skip(1).copied().chain([line.text.len()]);
    let parts = starts.iter().zip(ends).map(|(&start, end)| {
        let marks = line.marks.iter().map(|mark| {
            let within = |at: usize| at.clamp(start, end) - start;
            within(mark.start)..within(mark.end)
        });
        Line {
            text: line.text[start..end].to_string(),
            marks: marks.filter(|mark| !mark.is_empty()).collect(),
            continues: start > 0,
        }
    });
    parts.collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The rows as a unified diff, with `[ ]` around what is marked.
    fn drawn(rows: &[Row]) -> Vec<String> {
        let text = |line: &Line| {
            let mut text = line.text.clone();
            for mark in line.marks.iter().rev() {
                text.insert(mark.end, ']');
                text.insert(mark.start, '[');
            }
            text
        };
        let row = |row: &Row| match row {
            Row::Same(line) => vec![format!("  {}", text(line))],
            Row::Removed(line) => vec![format!("- {}", text(line))],
            Row::Added(line) => vec![format!("+ {}", text(line))],
            Row::Changed(old, new) => {
                vec![format!("- {}", text(old)), format!("+ {}", text(new))]
            }
            Row::Folded { lines, .. } => vec![format!("⋯ {lines}")],
        };
        rows.iter().flat_map(row).collect()
    }

    fn texts(old: &str, new: &str) -> Comparison {
        compare_texts(old, new, MAX_LINES)
    }

    /// Puts the two texts together again from what is shown.
    fn sides(comparison: &Comparison) -> [String; 2] {
        let mut comparison = comparison.clone();
        let is_folded = |row: &Row| matches!(row, Row::Folded { .. });
        while let Some(at) = comparison.rows.iter().position(is_folded) {
            comparison.open(at);
        }
        let side = |side: usize| {
            let mut text = String::new();
            for line in comparison.rows.iter().filter_map(|row| row.sides()[side]) {
                if !line.continues && !text.is_empty() {
                    text.push('\n');
                }
                text += &line.text;
            }
            text
        };
        [side(0), side(1)]
    }

    #[test]
    fn a_changed_line_is_beside_the_old_one() {
        let old = json!({"spec": {"image": "web:1.4", "name": "web", "replicas": 2}});
        let new = json!({"spec": {"image": "web:1.5", "name": "web", "replicas": 5}});
        let comparison = compare(&old, &new);
        assert_eq!(
            drawn(&comparison.rows),
            [
                "  spec:",
                "-   image: web:1.[4]",
                "+   image: web:1.[5]",
                "    name: web",
                "-   replicas: [2]",
                "+   replicas: [5]",
            ]
        );
        assert_eq!(comparison.changes, 2);
        assert!(!comparison.is_shortened);
    }

    #[test]
    fn nothing_changed_is_no_change() {
        let object = json!({"spec": {"replicas": 2}});
        assert_eq!(compare(&object, &object).changes, 0);
    }

    #[test]
    fn replaced_lines_are_paired_by_their_key_or_when_they_are_alike() {
        let old = "a: 1\nb: 2\n- --port=80\n- completely\nc: 3";
        let new = "a: 9\nx: 0\nb: 8\n- --port=81\n- different\nc: 4";
        let comparison = texts(old, new);
        assert_eq!(
            drawn(&comparison.rows),
            [
                "- a: [1]",
                "+ a: [9]",
                "+ x: 0",
                "- b: [2]",
                "+ b: [8]",
                "- - --port=[80]",
                "+ - --port=[81]",
                "- - completely",
                "+ - different",
                "- c: [3]",
                "+ c: [4]",
            ]
        );
        assert_eq!(comparison.changes, 6);
    }

    #[test]
    fn lines_that_come_together_are_one_change() {
        let old = "containers:\n- name: web\n  image: a";
        let new = "containers:\n- name: web\n  image: a\n- name: log\n  image: b\nx: 1";
        let comparison = texts(old, new);
        assert_eq!(comparison.changes, 1);
        assert_eq!(texts(new, old).changes, 1);
    }

    #[test]
    fn equal_lines_away_from_a_change_are_folded_and_can_be_opened() {
        let text = |number: &str| {
            let mut lines: Vec<String> = (0..30).map(|n| format!("k{n}: {n}")).collect();
            lines[10] = format!("k10: {number}");
            lines[18] = format!("k18: {number}");
            lines.join("\n")
        };
        let (old, new) = (text("a"), text("b"));
        let mut comparison = texts(&old, &new);
        let shown = drawn(&comparison.rows);
        assert_eq!(shown[..3], ["⋯ 7", "  k7: 7", "  k8: 8"]);
        // Seven lines are between the two changes. Folding one saves nothing.
        assert!(!shown[1..shown.len() - 1]
            .iter()
            .any(|row| row.contains('⋯')));
        assert_eq!(shown.last().unwrap(), "⋯ 8");
        assert_eq!(sides(&comparison), [old, new]);

        comparison.open(0);
        assert_eq!(drawn(&comparison.rows)[..2], ["  k0: 0", "  k1: 1"]);
        let before = comparison.clone();
        comparison.open(0);
        comparison.open(1000);
        assert_eq!(comparison, before);
    }

    #[test]
    fn values_of_a_secret_are_not_in_the_review() {
        const APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
        let secret = |password: &str, extra: Value| {
            let mut data = json!({"password": password, "user": "dXNlcg=="});
            data.as_object_mut()
                .unwrap()
                .append(&mut extra.as_object().unwrap().clone());
            json!({
                "apiVersion": "v1",
                "data": data,
                "kind": "Secret",
                "metadata": {
                    "annotations": {APPLIED: format!("{{\"password\":\"{password}\"}}")},
                    "name": "creds",
                },
                "stringData": {"plain": password},
            })
        };
        let old = secret("b2xk", json!({}));
        let new = secret("bmV3", json!({"token": "dG9rZW4="}));
        let comparison = compare(&old, &new);
        let shown = drawn(&comparison.rows).join("\n");
        for value in ["b2xk", "bmV3", "dXNlcg==", "dG9rZW4="] {
            let all = format!("{comparison:?}");
            assert!(!all.contains(value), "{value} in {all}");
        }
        assert!(shown.contains("-   password: ••••••••\n"), "{shown}");
        assert!(
            shown.contains("+   password: ••••••••[ changed]"),
            "{shown}"
        );
        assert!(shown.contains("+   token: ••••••••"), "{shown}");
        assert!(shown.contains("\n    user: ••••••••\n"), "{shown}");
        assert_eq!(comparison.changes, 4);

        // Other kinds can have data too.
        let map =
            |value: &str| json!({"apiVersion": "v1", "kind": "ConfigMap", "data": {"a": value}});
        let shown = drawn(&compare(&map("1"), &map("2")).rows).join("\n");
        assert!(shown.contains('2'), "{shown}");
    }

    #[test]
    fn a_secret_that_is_wrong_does_not_show_its_values_either() {
        let secret = |data: Value| json!({"apiVersion": "v1", "kind": "Secret", "data": data});
        for data in [
            json!("geheim"),
            json!(["geheim"]),
            json!({"a": {"b": "geheim"}}),
        ] {
            let comparison = compare(&secret(json!({"a": "geheim"})), &secret(data.clone()));
            assert!(!format!("{comparison:?}").contains("geheim"), "{data}");
        }
    }

    #[test]
    fn long_texts_show_only_what_changed() {
        let text = |number: usize| -> String {
            let lines = (0..100).map(|n| format!("k{n}: {}\n", if n == 50 { number } else { n }));
            lines.collect()
        };
        let mut comparison = compare_texts(&text(1), &text(2), 99);
        assert!(comparison.is_shortened);
        assert_eq!(comparison.changes, 1);
        let shown = drawn(&comparison.rows);
        assert_eq!(shown.first().unwrap(), "⋯ 47");
        // Without what is different in the line.
        assert!(shown.contains(&"+ k50: 2".to_string()));
        let before = comparison.clone();
        comparison.open(0);
        assert_eq!(comparison, before);
    }

    #[test]
    fn a_very_long_line_is_divided() {
        let long = |end: &str| format!("a: {}{end}", "é ".repeat(2500));
        let (old, new) = (long("1"), long("2345"));
        let comparison = texts(&old, &new);
        assert_eq!(comparison.changes, 1);
        assert_eq!(comparison.rows.len(), 3);
        assert_eq!(sides(&comparison), [old, new]);
        let last = comparison.rows.last().unwrap().sides()[1].unwrap();
        assert_eq!(&last.text[last.marks[0].clone()], "2345");
        assert!(last.continues);
    }

    #[test]
    fn no_line_gets_lost() {
        // Numbers that look random and are always the same.
        let mut seed = 7_u32;
        let mut random = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % below
        };
        for _ in 0..300 {
            let old: Vec<String> = (0..random(40) + 1)
                .map(|_| {
                    format!(
                        "{}k{}: v {}",
                        "  ".repeat(random(3) as usize),
                        random(5),
                        random(4)
                    )
                })
                .collect();
            let mut new = old.clone();
            for _ in 0..random(8) {
                let at = random(new.len() as u32) as usize;
                match random(3) {
                    0 if new.len() > 1 => drop(new.remove(at)),
                    1 => new.insert(at, format!("- --flag={}", random(9))),
                    _ => new[at] += "é",
                }
            }
            let (old, new) = (old.join("\n"), new.join("\n"));
            let comparison = texts(&old, &new);
            assert_eq!(comparison.changes == 0, old == new);
            assert_eq!(sides(&comparison), [old, new]);
        }
    }
}
