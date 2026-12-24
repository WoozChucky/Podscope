//! The columns of a table: which there are, their order and widths, and what
//! the rows are sorted by. Every table of the app has one, so that all of them
//! can be changed in the same way.

use std::cmp::Ordering;
use std::collections::HashMap;

use podscope_settings as settings;

use crate::model::{Context, Model};
use crate::rows::CellView;

pub const MIN_WIDTH: u16 = 56;
pub const MAX_WIDTH: u16 = 1200;
/// Columns are not made wider than this for their content alone.
const WIDEST_FIT: f32 = 420.0;
/// A table that does not fit takes room from the columns that are wider than
/// this, and from names and messages down to a bit more.
const NARROWEST_SQUEEZED: f32 = 160.0;
const NARROWEST_NAME: f32 = 200.0;
/// Left and right of the text of a cell, together.
const PADDING: f32 = 24.0;
/// The dot of a state and the space after it.
const DOT: f32 = 16.0;
/// The arrow in the head of the column that the table is sorted by.
const ARROW: f32 = 16.0;
/// An average letter of a head, which is in capitals.
const CAPITAL: f32 = 8.4;
/// The step of a width that is changed with the keys.
pub const WIDTH_STEP: i32 = 16;

/// A column that a table can have.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// Its name, which also tells it apart.
    pub name: String,
    /// It cannot be hidden, as rows could not be told apart without it.
    pub is_needed: bool,
    /// Room that is left over goes to these. Without any it goes to all.
    pub takes_rest: bool,
    pub is_number: bool,
    /// The first click on it sorts from high to low.
    pub high_first: bool,
    /// What it needs besides its texts, for something that is drawn in it.
    pub least: f32,
}

impl Column {
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        let is = |names: &[&str]| names.iter().any(|other| name.eq_ignore_ascii_case(other));
        Self {
            is_needed: is(&["Name"]),
            takes_rest: is(&["Name", "Message", "Object", "URL", "Hosts", "Chart"]),
            is_number: false,
            high_first: false,
            least: 0.0,
            name,
        }
    }

    pub fn all(names: &[&str]) -> Vec<Self> {
        names.iter().map(|name| Self::new(*name)).collect()
    }

    pub fn at_least(self, least: f32) -> Self {
        Self { least, ..self }
    }

    pub fn number(name: impl Into<String>) -> Self {
        Self {
            is_number: true,
            high_first: true,
            ..Self::new(name)
        }
    }
}

/// How a column is drawn now.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    /// The place among all columns of the table, which is that of its cell.
    pub index: usize,
    pub name: String,
    pub width: f32,
    /// Whether the rows are sorted by it, and then whether from low to high.
    pub sorted: Option<bool>,
    pub is_number: bool,
}

/// An entry of the list of columns to choose from.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub name: String,
    pub is_shown: bool,
    pub can_hide: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GridMessage {
    /// Sort by a column, or the other way round if it is that already.
    Sort(String),
    /// Put a column in the place of another, which moves aside.
    Move {
        name: String,
        to: String,
    },
    /// Move a column by one place.
    Shift {
        name: String,
        later: bool,
    },
    Show(String, bool),
    /// While the mouse moves. [`GridMessage::SaveWidths`] comes at the end.
    SetWidth(String, i32),
    SaveWidths,
    /// As wide as its content.
    Fit(String),
    ResetColumns,
    ResetWidths,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    /// Where the choice is kept in the settings. Without it, it is not kept.
    store: Option<Store>,
    columns: Vec<Column>,
    /// The names of those that are shown, in their order.
    shown: Vec<String>,
    /// The order of a new user.
    first: Vec<String>,
    /// What the user chose.
    widths: HashMap<String, u16>,
    /// What the content needs, for each of the columns.
    needed: Vec<f32>,
    /// The same for texts that are too long to always get what they need.
    wished: Vec<f32>,
    sort: Option<(String, bool)>,
}

#[derive(Clone, Debug, PartialEq)]
struct Store {
    columns: String,
    widths: String,
}

impl Grid {
    /// A table that forgets its columns when its page is closed.
    pub fn new(columns: Vec<Column>) -> Self {
        let first: Vec<String> = columns.iter().map(|column| column.name.clone()).collect();
        let mut grid = Self {
            shown: first.clone(),
            first,
            columns,
            ..Self::default()
        };
        grid.forget_content();
        grid
    }

    /// A table whose columns are kept in the settings under `key`.
    pub fn load(key: &str, columns: Vec<Column>) -> Self {
        let first = columns.iter().map(|column| column.name.clone()).collect();
        // Tests must not depend on what the user of this computer has chosen.
        let (shown, widths) = match cfg!(test) {
            true => (None, HashMap::new()),
            false => (
                settings::load_table_columns(key),
                settings::load_table_column_widths(key),
            ),
        };
        Self::restore(key, key, columns, first, shown, widths)
    }

    /// The same with what was read from the settings.
    pub fn restore(
        columns_key: &str,
        widths_key: &str,
        columns: Vec<Column>,
        first: Vec<String>,
        shown: Option<Vec<String>>,
        widths: HashMap<String, u16>,
    ) -> Self {
        let mut grid = Self::new(columns);
        grid.first = first;
        grid.shown = grid.valid(shown.unwrap_or_else(|| grid.first.clone()));
        grid.widths = widths;
        grid.store = Some(Store {
            columns: columns_key.to_string(),
            widths: widths_key.to_string(),
        });
        grid
    }

    /// Without what is unknown or there twice, and with what is needed.
    fn valid(&self, names: Vec<String>) -> Vec<String> {
        let mut valid: Vec<String> = Vec::new();
        for name in names {
            if self.place(&name).is_some() && !valid.contains(&name) {
                valid.push(name);
            }
        }
        let missing = self
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.is_needed && !valid.contains(&column.name));
        let missing: Vec<_> = missing
            .map(|(at, column)| (at, column.name.clone()))
            .collect();
        for (at, name) in missing {
            valid.insert(at.min(valid.len()), name);
        }
        valid
    }

    /// The place among all columns.
    pub fn place(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column.name == name)
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// The column that the rows are sorted by, and whether from low to high.
    pub fn sort(&self) -> Option<(usize, bool)> {
        let (name, ascending) = self.sort.as_ref()?;
        Some((self.place(name)?, *ascending))
    }

    pub fn sort_by(&mut self, name: &str, ascending: bool) {
        self.sort = Some((name.to_string(), ascending));
    }

    // ---------------------------------------------------------- widths ---

    fn forget_content(&mut self) {
        let head = |column: &Column| {
            let name = column.name.chars().count() as f32 * CAPITAL + PADDING + ARROW;
            name.max(column.least)
        };
        self.needed = self.columns.iter().map(head).collect();
        self.wished = self.needed.clone();
    }

    /// Takes over how long the texts in a row are, whose cells come in the order
    /// of all columns. Columns only get wider by that: if they followed each
    /// change of the rows, they would move away from the mouse.
    pub fn measure<'a>(&mut self, cells: impl IntoIterator<Item = (&'a str, bool)>) {
        let widths = self.needed.iter_mut().zip(&mut self.wished);
        for ((needed, wished), (text, has_dot)) in widths.zip(cells) {
            let width = text_width(text, has_dot);
            *needed = needed.max(width.min(WIDEST_FIT));
            *wished = wished.max(width.min(MAX_WIDTH.into()));
        }
    }

    fn chosen_width(&self, name: &str) -> Option<f32> {
        let width = *self.widths.get(name)?;
        Some(f32::from(width.clamp(MIN_WIDTH, MAX_WIDTH)))
    }

    /// The columns for a table with this much room. Widths that the user chose
    /// stay. The others share what is left over, or make room down to a point
    /// from which on the table is scrolled.
    pub fn layout(&self, room: f32) -> Vec<Shown> {
        let shown = self.shown.iter().filter_map(|name| self.place(name));
        let mut shown: Vec<(usize, f32)> = shown
            .map(|at| {
                let width = self.chosen_width(&self.columns[at].name);
                (at, width.unwrap_or(self.needed[at]))
            })
            .collect();
        let is_free = |at: usize| !self.widths.contains_key(&self.columns[at].name);
        let floor = |at: usize| match self.columns[at].takes_rest {
            true => NARROWEST_NAME,
            false => NARROWEST_SQUEEZED,
        };
        // A state or an age is of no use if it is cut, so only wide columns give.
        share(&mut shown, room, |at, width| match is_free(at) {
            true => (floor(at) - width).min(0.0),
            false => 0.0,
        });
        // Long texts get what they need first.
        share(&mut shown, room, |at, width| match is_free(at) {
            true => (self.wished[at] - width).max(0.0),
            false => 0.0,
        });
        // The rest goes to all, so that the texts of a row stay close to each
        // other, but more of it to names and messages.
        let left = room - total(&shown);
        let weights = shown.iter().map(|(at, width)| match is_free(*at) {
            true if self.columns[*at].takes_rest => width * 3.0,
            true => *width,
            false => 0.0,
        });
        let weights: Vec<f32> = weights.collect();
        let sum: f32 = weights.iter().sum();
        if left > 0.0 && sum > 0.0 {
            for ((_, width), weight) in shown.iter_mut().zip(weights) {
                *width += left * weight / sum;
            }
        }
        let shown = shown.into_iter().map(|(index, width)| {
            let column = &self.columns[index];
            let sort = self.sort.as_ref().filter(|(name, _)| *name == column.name);
            Shown {
                index,
                name: column.name.clone(),
                width: width.floor(),
                sorted: sort.map(|(_, ascending)| *ascending),
                is_number: column.is_number,
            }
        });
        shown.collect()
    }

    /// The columns for a table that cannot be scrolled sideways, because it is
    /// part of a longer page: what does not fit gets narrower.
    pub fn layout_fitted(&self, room: f32) -> Vec<Shown> {
        let mut shown = self.layout(room);
        // The widest give way first, so that short texts stay readable.
        let is_too_wide = |shown: &[Shown], most: f32| {
            shown
                .iter()
                .map(|column| column.width.min(most))
                .sum::<f32>()
                > room
        };
        let (mut low, mut high) = (0.0, MAX_WIDTH as f32);
        if is_too_wide(&shown, high) {
            while high - low > 0.5 {
                let most = (low + high) / 2.0;
                match is_too_wide(&shown, most) {
                    true => high = most,
                    false => low = most,
                }
            }
            for column in &mut shown {
                column.width = column.width.min(low).floor();
            }
        }
        shown
    }

    // --------------------------------------------------------- choices ---

    /// First those that are shown, in their order.
    pub fn choices(&self) -> Vec<Choice> {
        let hidden = self.columns.iter().map(|column| &column.name);
        let hidden = hidden.filter(|name| !self.shown.contains(name));
        let names = self.shown.iter().chain(hidden).enumerate();
        let count = self.shown.len();
        let choice = |(at, name): (usize, &String)| Choice {
            name: name.clone(),
            is_shown: at < count,
            can_hide: !self
                .place(name)
                .is_some_and(|at| self.columns[at].is_needed),
            can_move_up: at > 0 && at < count,
            can_move_down: at + 1 < count,
        };
        names.map(choice).collect()
    }

    /// Whether this differs from the columns of a new user.
    pub fn is_changed(&self) -> bool {
        self.shown != self.first || !self.widths.is_empty()
    }

    /// Does what the user wants. Tells whether the rows have to be sorted again.
    pub fn update<T: Model>(&mut self, message: GridMessage, cx: &mut Context<T>) -> bool {
        use GridMessage as M;
        match message {
            M::Sort(name) => {
                let high_first = self
                    .place(&name)
                    .is_some_and(|at| self.columns[at].high_first);
                let ascending = match &self.sort {
                    Some((sorted, ascending)) if *sorted == name => !ascending,
                    _ => !high_first,
                };
                self.sort = Some((name, ascending));
                return true;
            }
            M::Move { name, to } => {
                let place = |name: &str| self.shown.iter().position(|shown| shown == name);
                if let (Some(from), Some(to)) = (place(&name), place(&to)) {
                    let name = self.shown.remove(from);
                    self.shown.insert(to, name);
                    self.save_columns(cx);
                }
            }
            M::Shift { name, later } => {
                let from = self.shown.iter().position(|shown| *shown == name);
                let to = from.and_then(|from| match later {
                    true => Some(from + 1).filter(|to| *to < self.shown.len()),
                    false => from.checked_sub(1),
                });
                if let (Some(from), Some(to)) = (from, to) {
                    self.shown.swap(from, to);
                    self.save_columns(cx);
                }
            }
            M::Show(name, true) => {
                if self.place(&name).is_some() && !self.shown.contains(&name) {
                    self.shown.push(name);
                    self.save_columns(cx);
                }
            }
            M::Show(name, false) => {
                let is_needed = |at: usize| self.columns[at].is_needed;
                if !self.place(&name).is_some_and(is_needed) {
                    self.shown.retain(|shown| *shown != name);
                    self.save_columns(cx);
                }
            }
            M::SetWidth(name, width) => self.set_width(name, width),
            M::SaveWidths => self.save_widths(cx),
            M::Fit(name) => {
                if let Some(at) = self.place(&name) {
                    self.set_width(name, self.needed[at].ceil() as i32);
                    self.save_widths(cx);
                }
            }
            M::ResetColumns => {
                self.shown = self.valid(self.first.clone());
                self.save_columns(cx);
            }
            M::ResetWidths => {
                self.widths.clear();
                self.save_widths(cx);
            }
        }
        false
    }

    fn set_width(&mut self, name: String, width: i32) {
        let width = width.clamp(MIN_WIDTH.into(), MAX_WIDTH.into()) as u16;
        self.widths.insert(name, width);
    }

    fn save_columns<T: Model>(&self, cx: &mut Context<T>) {
        if let Some(store) = &self.store {
            let (key, shown) = (store.columns.clone(), self.shown.clone());
            cx.save(move || settings::save_table_columns(&key, &shown));
        }
    }

    fn save_widths<T: Model>(&self, cx: &mut Context<T>) {
        if let Some(store) = &self.store {
            let (key, widths) = (store.widths.clone(), self.widths.clone());
            cx.save(move || settings::save_table_column_widths(&key, &widths));
        }
    }
}

fn total(shown: &[(usize, f32)]) -> f32 {
    shown.iter().map(|(_, width)| width).sum()
}

/// Brings the table closer to the room there is. `most` is how much a column can
/// take, or give if it is negative, and all do so in proportion to that.
fn share(shown: &mut [(usize, f32)], room: f32, most: impl Fn(usize, f32) -> f32) {
    let left = room - total(shown);
    let most: Vec<f32> = shown.iter().map(|(at, width)| most(*at, *width)).collect();
    let sum: f32 = most.iter().sum();
    if left * sum > 0.0 {
        let part = (left / sum).min(1.0);
        for ((_, width), most) in shown.iter_mut().zip(most) {
            *width += most * part;
        }
    }
}

/// How wide a cell with this text has to be.
pub fn text_width(text: &str, has_dot: bool) -> f32 {
    let dot = if has_dot { DOT } else { 0.0 };
    text.chars().map(letter_width).sum::<f32>() + PADDING + dot
}

/// About as wide as in the fonts of the tables, rather a bit more.
fn letter_width(letter: char) -> f32 {
    match letter {
        'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | ' ' => 3.7,
        'f' | 'r' | 't' | '(' | ')' | '[' | ']' | '-' | '/' | '"' => 5.2,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 11.8,
        'A'..='Z' => 8.8,
        '\u{2e80}'.. => 13.5,
        _ => 7.4,
    }
}

// ----------------------------------------------------------------- rows ---

/// A cell with what it is sorted by, if its text does not tell.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub view: CellView,
    pub value: Option<f64>,
}

impl Cell {
    pub fn text(text: impl Into<String>) -> Self {
        Self::styled(text, "")
    }

    /// A text that matters less.
    pub fn dim(text: impl Into<String>) -> Self {
        Self::styled(text, "dim")
    }

    pub fn styled(text: impl Into<String>, class: &'static str) -> Self {
        Self::from(CellView {
            text: text.into(),
            class,
            dot: None,
        })
    }

    pub fn state(text: impl Into<String>, dot: &'static str) -> Self {
        Self::from(CellView {
            text: text.into(),
            class: "",
            dot: Some(dot),
        })
    }

    pub fn sorted_by(self, value: f64) -> Self {
        Self {
            value: Some(value),
            ..self
        }
    }
}

impl From<CellView> for Cell {
    fn from(view: CellView) -> Self {
        Self { view, value: None }
    }
}

/// A table with its rows: which of them are shown, in which order.
pub struct Sheet<T> {
    pub grid: Grid,
    /// Each with a cell for each of the columns.
    rows: Vec<(T, Vec<Cell>)>,
    filter: String,
    shown: Vec<usize>,
}

impl<T> Sheet<T> {
    pub fn new(grid: Grid) -> Self {
        Self {
            grid,
            rows: Vec::new(),
            filter: String::new(),
            shown: Vec::new(),
        }
    }

    pub fn set_rows(&mut self, rows: Vec<(T, Vec<Cell>)>) {
        self.rows = rows;
        self.arrange();
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.arrange();
    }

    pub fn update<M: Model>(&mut self, message: GridMessage, cx: &mut Context<M>) {
        if self.grid.update(message, cx) {
            self.arrange();
        }
    }

    fn arrange(&mut self) {
        let filter = self.filter.trim().to_lowercase();
        let matches = |cells: &[Cell]| {
            let mut texts = cells.iter().map(|cell| cell.view.text.to_lowercase());
            filter.is_empty() || texts.any(|text| text.contains(&filter))
        };
        let rows = self.rows.iter().enumerate();
        let shown = rows.filter(|(_, (_, cells))| matches(cells));
        self.shown = shown.map(|(at, _)| at).collect();
        if let Some((column, ascending)) = self.grid.sort() {
            let rows = &self.rows;
            sort_by_key(&mut self.shown, ascending, |at| {
                match rows[*at].1.get(column) {
                    Some(Cell {
                        value: Some(value), ..
                    }) => SortKey::Number(*value),
                    Some(cell) => SortKey::of(cell.view.text.clone()),
                    None => SortKey::Nothing,
                }
            });
        }
        for at in &self.shown {
            let cells = self.rows[*at].1.iter();
            let texts = cells.map(|cell| (cell.view.text.as_str(), cell.view.dot.is_some()));
            self.grid.measure(texts);
        }
    }

    /// How many rows are shown.
    pub fn len(&self) -> usize {
        self.shown.len()
    }

    pub fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    /// How many rows there are without the filter.
    pub fn total(&self) -> usize {
        self.rows.len()
    }

    /// The row at this place of the table.
    pub fn row(&self, place: usize) -> Option<(&T, &[Cell])> {
        let (item, cells) = self.rows.get(*self.shown.get(place)?)?;
        Some((item, cells))
    }

    pub fn shown(&self) -> impl ExactSizeIterator<Item = (&T, &[Cell])> {
        let rows = self.shown.iter().map(|at| &self.rows[*at]);
        rows.map(|(item, cells)| (item, cells.as_slice()))
    }

    pub fn count_text(&self) -> String {
        count_text(self.len(), self.total())
    }
}

/// How many rows are shown, and of how many if some are not.
pub fn count_text(shown: usize, all: usize) -> String {
    match shown == all {
        true => all.to_string(),
        false => format!("{shown} of {all}"),
    }
}

// --------------------------------------------------------------- sorting ---

/// Sorts rows by the texts in one of their columns. Rows that are equal keep
/// their order, and those without a text come last in both directions.
pub fn sort_rows<T>(rows: &mut Vec<T>, ascending: bool, text: impl Fn(&T) -> String) {
    sort_by_key(rows, ascending, |row| SortKey::of(text(row)));
}

fn sort_by_key<T>(rows: &mut Vec<T>, ascending: bool, key: impl Fn(&T) -> SortKey) {
    let keyed = std::mem::take(rows).into_iter();
    let mut keyed: Vec<_> = keyed.map(|row| (key(&row), row)).collect();
    keyed.sort_by(|(a, _), (b, _)| a.compare(b, ascending));
    rows.extend(keyed.into_iter().map(|(_, row)| row));
}

/// The text of a cell, for sorting. Texts of different sorts are kept apart,
/// so that a column with a mix of them has one order.
pub enum SortKey {
    Fraction((i64, i64)),
    Duration(f64),
    Number(f64),
    /// In small letters, and as it is.
    Text(String, String),
    Nothing,
}

impl SortKey {
    pub fn of(text: String) -> Self {
        let trimmed = text.trim();
        if matches!(trimmed, "" | "-" | "—" | "–" | "N/A") {
            Self::Nothing
        } else if let Some(fraction) = parse_frac(trimmed) {
            Self::Fraction(fraction)
        } else if let Some(seconds) = parse_duration_secs(trimmed) {
            Self::Duration(seconds)
        } else if let Ok(number) = trimmed.parse() {
            Self::Number(number)
        } else {
            Self::Text(trimmed.to_lowercase(), text)
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Fraction(_) => 0,
            Self::Duration(_) => 1,
            Self::Number(_) => 2,
            Self::Text(..) => 3,
            Self::Nothing => 4,
        }
    }

    pub fn compare(&self, other: &Self, ascending: bool) -> Ordering {
        let order = match (self, other) {
            (Self::Nothing, _) | (_, Self::Nothing) => return self.rank().cmp(&other.rank()),
            (Self::Fraction(a), Self::Fraction(b)) => a.cmp(b),
            (Self::Duration(a), Self::Duration(b)) | (Self::Number(a), Self::Number(b)) => {
                a.total_cmp(b)
            }
            (Self::Text(a, exact_a), Self::Text(b, exact_b)) => {
                a.cmp(b).then_with(|| exact_a.cmp(exact_b))
            }
            _ => self.rank().cmp(&other.rank()),
        };
        match ascending {
            true => order,
            false => order.reverse(),
        }
    }
}

/// "3/3" → (3, 3).
fn parse_frac(s: &str) -> Option<(i64, i64)> {
    let (a, b) = s.split_once('/')?;
    let a: i64 = a.trim().parse().ok()?;
    let b: i64 = b.trim().parse().ok()?;
    Some((a, b))
}

/// "5m32s" / "2d4h" / "1w" → total seconds; `None` unless the whole string
/// is a pure duration.
fn parse_duration_secs(s: &str) -> Option<f64> {
    let mut total = 0f64;
    let mut num = String::new();
    let mut any = false;
    for ch in s.trim().chars() {
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
        } else if matches!(ch, 'w' | 'd' | 'h' | 'm' | 's') {
            let mult = match ch {
                'w' => 604_800.0,
                'd' => 86_400.0,
                'h' => 3_600.0,
                'm' => 60.0,
                _ => 1.0,
            };
            total += num.parse::<f64>().ok()? * mult;
            num.clear();
            any = true;
        } else {
            return None;
        }
    }
    if any && num.is_empty() {
        Some(total)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Host;

    impl Model for Host {
        type Message = ();
        type Request = ();
        fn start(&mut self, _: &mut Context<Self>) {}
        fn update(&mut self, (): (), _: &mut Context<Self>) {}
    }

    fn grid() -> Grid {
        let names = ["Namespace", "Name", "Ready", "Age"];
        Grid::new(names.into_iter().map(Column::new).collect())
    }

    fn send(grid: &mut Grid, message: GridMessage) -> bool {
        grid.update(message, &mut Context::<Host>::default())
    }

    fn names(grid: &Grid) -> Vec<String> {
        let shown = grid.layout(800.0).into_iter();
        shown.map(|column| column.name).collect()
    }

    fn total(grid: &Grid, room: f32) -> f32 {
        grid.layout(room).iter().map(|column| column.width).sum()
    }

    #[test]
    fn a_wide_table_is_filled_and_a_narrow_one_is_squeezed_and_then_scrolled() {
        let mut grid = grid();
        let long = "a-name-that-is-quite-long-0123456789";
        grid.measure([
            ("default", false),
            (long, false),
            ("1/1", true),
            ("5m", false),
        ]);
        let needed = total(&grid, 0.0_f32.max(1.0));
        for room in [900.0, 2560.0] {
            assert!((total(&grid, room) - room).abs() < 5.0, "{room}");
        }
        // The name takes most of what is left over.
        let grown = |at: usize| grid.layout(2560.0)[at].width - grid.layout(900.0)[at].width;
        assert!(grown(1) > 3.0 * grown(3) && grown(3) > 0.0);
        // Down to a point names give way.
        assert_eq!(grid.layout(400.0)[1].width, NARROWEST_NAME);
        assert!(total(&grid, 100.0) >= needed - 5.0);
    }

    #[test]
    fn a_long_text_gets_spare_room_first() {
        let mut grid = grid();
        let long = "long ".repeat(20);
        grid.measure([
            ("", false),
            (long.as_str(), false),
            ("", false),
            ("", false),
        ]);
        let others = |room: f32| total(&grid, room) - grid.layout(room)[1].width;
        // It is cut until there is room for all of it.
        assert_eq!(others(600.0), others(800.0));
        assert!(grid.layout(1600.0)[1].width >= text_width(&long, false));
    }

    #[test]
    fn columns_do_not_get_narrower_when_rows_change() {
        let mut grid = grid();
        grid.measure([
            ("", false),
            ("", false),
            ("CrashLoopBackOff", true),
            ("", false),
        ]);
        let wide = grid.layout(100.0)[2].width;
        assert_eq!(wide, text_width("CrashLoopBackOff", true).floor());
        grid.measure([("", false), ("", false), ("1/1", true), ("", false)]);
        assert_eq!(grid.layout(100.0)[2].width, wide);
    }

    #[test]
    fn what_the_user_chose_stays() {
        let mut grid = grid();
        send(&mut grid, GridMessage::SetWidth("Name".into(), 90));
        for room in [300.0, 2000.0] {
            assert_eq!(grid.layout(room)[1].width, 90.0);
        }
        assert!((total(&grid, 2000.0) - 2000.0).abs() < 5.0);
        send(&mut grid, GridMessage::SetWidth("Name".into(), 5));
        assert_eq!(grid.layout(800.0)[1].width, f32::from(MIN_WIDTH));
        send(&mut grid, GridMessage::ResetWidths);
        assert!(!grid.is_changed());
    }

    #[test]
    fn columns_are_moved_hidden_and_brought_back() {
        let mut grid = grid();
        let (from, to) = ("Age".to_string(), "Name".to_string());
        send(&mut grid, GridMessage::Move { name: from, to });
        assert_eq!(names(&grid), ["Namespace", "Age", "Name", "Ready"]);
        let (from, to) = ("Namespace".to_string(), "Ready".to_string());
        send(&mut grid, GridMessage::Move { name: from, to });
        assert_eq!(names(&grid), ["Age", "Name", "Ready", "Namespace"]);
        send(&mut grid, GridMessage::Show("Name".into(), false));
        send(&mut grid, GridMessage::Show("Age".into(), false));
        assert_eq!(names(&grid), ["Name", "Ready", "Namespace"]);
        let choices = grid.choices();
        assert!(!choices[0].can_hide && !choices[0].can_move_up);
        assert!(!choices[3].is_shown && !choices[3].can_move_down);
        send(&mut grid, GridMessage::ResetColumns);
        assert_eq!(names(&grid), ["Namespace", "Name", "Ready", "Age"]);
    }

    #[test]
    fn a_saved_choice_can_be_from_another_version() {
        let columns = ["Name", "Ready", "Age"].map(Column::new).to_vec();
        let first = vec!["Name".into(), "Ready".into(), "Age".into()];
        let saved = ["Gone", "Age", "Age"].map(String::from).to_vec();
        let grid = Grid::restore("k", "k", columns, first, Some(saved), HashMap::new());
        assert_eq!(names(&grid), ["Name", "Age"]);
    }

    #[test]
    fn a_second_click_turns_the_order_round() {
        let mut grid = grid();
        assert!(send(&mut grid, GridMessage::Sort("Age".into())));
        assert_eq!(grid.sort(), Some((3, true)));
        send(&mut grid, GridMessage::Sort("Age".into()));
        assert_eq!(grid.layout(800.0)[3].sorted, Some(false));
    }

    #[test]
    fn rows_are_filtered_and_sorted_by_what_they_stand_for() {
        let columns = vec![Column::new("Name"), Column::number("Memory")];
        let mut sheet = Sheet::new(Grid::new(columns));
        let row = |name: &'static str, text: &str, bytes: f64| {
            (
                name,
                vec![Cell::text(name), Cell::text(text).sorted_by(bytes)],
            )
        };
        sheet.set_rows(vec![
            row("web", "2 GiB", 2e9),
            row("api", "900 MiB", 9e8),
            row("webhook", "3 GiB", 3e9),
        ]);
        let names = |sheet: &Sheet<&'static str>| -> Vec<&'static str> {
            sheet.shown().map(|(name, _)| *name).collect()
        };
        let sort = |sheet: &mut Sheet<_>, name: &str| {
            let message = GridMessage::Sort(name.into());
            sheet.update(message, &mut Context::<Host>::default());
        };
        assert_eq!(names(&sheet), ["web", "api", "webhook"]);
        sort(&mut sheet, "Memory");
        assert_eq!(names(&sheet), ["webhook", "web", "api"]);
        sort(&mut sheet, "Memory");
        assert_eq!(names(&sheet), ["api", "web", "webhook"]);
        sheet.set_filter(" WEB".into());
        assert_eq!(names(&sheet), ["web", "webhook"]);
        assert_eq!(sheet.count_text(), "2 of 3");
        assert_eq!(sheet.row(1).unwrap().1[1].view.text, "3 GiB");
    }

    #[test]
    fn a_mixed_column_has_one_order() {
        let texts = ["1x", "10", "—", "5", "2d", "1/2", "3h", "a", "B"];
        let mut rows: Vec<String> = texts.map(String::from).to_vec();
        sort_rows(&mut rows, true, Clone::clone);
        assert_eq!(rows, ["1/2", "3h", "2d", "5", "10", "1x", "a", "B", "—"]);
        sort_rows(&mut rows, false, Clone::clone);
        assert_eq!(rows.last().unwrap(), "—");
    }
}
