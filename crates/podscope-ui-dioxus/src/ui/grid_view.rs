//! Draws the columns of a table from [`podscope_core::grid`]: the heads, which
//! sort the rows and can be dragged to another place and resized, and the list
//! of columns to choose from. The rows are drawn by the page of the table.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use dioxus::prelude::*;
use podscope_core::grid::{Choice, Grid, GridMessage as G, Shown, WIDTH_STEP};
use podscope_core::rows::CellView;

/// The width of the column with the tick boxes.
const TICKS: f32 = 34.0;
/// What the first column gets on top of its width, so that its text starts
/// where the title of the page does.
const EDGE: f32 = 4.0;
/// Two presses within this time are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// The room that the last table had. The next one is likely to have the same,
/// so its columns are in place before it is measured.
static LAST_ROOM: AtomicU32 = AtomicU32::new(1100);

/// A column that is being resized with the mouse.
#[derive(Clone, Debug, PartialEq)]
struct Resize {
    name: String,
    start_x: f64,
    start_width: f32,
    has_moved: bool,
}

/// A column that is being dragged to the place of another.
#[derive(Clone, Debug, PartialEq)]
struct Drag {
    name: String,
    over: Option<String>,
}

/// What the page adds to the columns.
pub struct Look<'a> {
    /// More classes for the table.
    pub class: &'a str,
    /// What there is to know about a column.
    pub hint: &'a dyn Fn(&str) -> Option<String>,
    /// Columns without a value to sort by.
    pub unsorted: &'a [&'a str],
    /// The box that ticks all rows. The rows need one each then.
    pub ticks: Option<Element>,
    /// How many rows there are, if not all of them are drawn.
    pub rows: Option<usize>,
}

impl Default for Look<'_> {
    fn default() -> Self {
        Self {
            class: "",
            hint: &|_| None,
            unsorted: &[],
            ticks: None,
            rows: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct GridView {
    /// How wide the table can be without scrolling.
    room: Signal<f32>,
    resize: Signal<Option<Resize>>,
    pressed: CopyValue<Option<(String, Instant)>>,
    drag: Signal<Option<Drag>>,
    is_choosing: Signal<bool>,
    send: Callback<G>,
}

/// `send` passes on what the user does with the columns.
pub fn use_grid_view(send: impl FnMut(G) + 'static) -> GridView {
    let send = use_callback(send);
    use_hook(|| GridView::new(send))
}

/// The same for a page with several tables, which `send` tells apart by their
/// place.
pub fn use_grid_views(count: usize, send: impl FnMut((usize, G)) + 'static) -> Vec<GridView> {
    let send = use_callback(send);
    use_hook(|| {
        let view = |at| GridView::new(Callback::new(move |message| send.call((at, message))));
        (0..count).map(view).collect()
    })
}

impl GridView {
    fn new(send: Callback<G>) -> Self {
        Self {
            room: Signal::new(LAST_ROOM.load(Ordering::Relaxed) as f32),
            resize: Signal::new(None),
            pressed: CopyValue::new(None),
            drag: Signal::new(None),
            is_choosing: Signal::new(false),
            send,
        }
    }

    /// For `onresize` of the box that the table is in.
    pub fn measured(mut self, ev: Event<ResizeData>) {
        let Ok(size) = ev.get_content_box_size() else {
            return;
        };
        let room = size.width.floor();
        // A box that is not shown has no width.
        if room > 0.0 && room as f32 != *self.room.peek() {
            LAST_ROOM.store(room as u32, Ordering::Relaxed);
            self.room.set(room as f32);
        }
    }

    /// The table in a box of its own, for pages with more than the table. Its
    /// columns get narrower if they do not fit.
    pub fn boxed(self, grid: &Grid, look: Look, rows: Element) -> Element {
        let columns = grid.layout_fitted(self.room_for_columns(&look));
        rsx! {
            div {
                class: "grid-box",
                onresize: move |ev| self.measured(ev),
                {self.draw(columns, look, rows)}
            }
        }
    }

    fn room_for_columns(self, look: &Look) -> f32 {
        *self.room.read() - beside(look)
    }

    /// The table. The box around it scrolls, and tells its size with
    /// [`GridView::measured`].
    pub fn table(self, grid: &Grid, look: Look, rows: Element) -> Element {
        self.draw(grid.layout(self.room_for_columns(&look)), look, rows)
    }

    fn draw(self, columns: Vec<Shown>, look: Look, rows: Element) -> Element {
        let width = table_width(&columns, &look);
        let has_ticks = look.ticks.is_some();
        let ticks = if has_ticks { "with-ticks" } else { "" };
        let first = if has_ticks { 0.0 } else { EDGE };
        let widths = columns.iter().enumerate();
        let widths = widths.map(|(at, column)| column.width + if at == 0 { first } else { 0.0 });
        rsx! {
            table {
                class: "res-table grid-table {ticks} {look.class}",
                style: "min-width: {width}px;",
                aria_rowcount: look.rows.map(|rows| rows as i64 + 1),
                colgroup {
                    if has_ticks {
                        col { style: "width: {TICKS}px;" }
                    }
                    for width in widths {
                        col { style: "width: {width}px;" }
                    }
                    // What is left over if the user chose all widths.
                    col {}
                }
                thead {
                    tr { aria_rowindex: look.rows.map(|_| 1),
                        if let Some(ticks) = look.ticks {
                            th { class: "select-col", {ticks} }
                        }
                        for (at, column) in columns.iter().enumerate() {
                            {self.head(&columns, at, (look.hint)(&column.name), !look.unsorted.contains(&column.name.as_str()))}
                        }
                        th { class: "table-fill-column", aria_hidden: "true" }
                    }
                }
                {rows}
            }
            {self.resize_overlay()}
        }
    }

    fn head(self, columns: &[Shown], at: usize, hint: Option<String>, can_sort: bool) -> Element {
        let Self { mut drag, send, .. } = self;
        let column = &columns[at];
        let name = &column.name;
        let mark = drag
            .read()
            .as_ref()
            .and_then(|drag| drop_mark(columns, at, drag));
        let is_dragged = drag.read().as_ref().is_some_and(|drag| drag.name == *name);
        let arrow = match column.sorted {
            Some(true) => "▲",
            Some(false) => "▼",
            None => "",
        };
        let aria_sort = can_sort.then_some(match column.sorted {
            Some(true) => "ascending",
            Some(false) => "descending",
            None => "none",
        });
        let does = match can_sort {
            true => "Click to sort, drag to move",
            false => "Drag to move",
        };
        let tip = match hint {
            Some(hint) => format!("{hint}\n{does}"),
            None => format!("{name}\n{does}"),
        };
        let class = [
            "grid-head",
            if can_sort { "sortable" } else { "" },
            if column.is_number { "num" } else { "" },
            if is_dragged { "dragged" } else { "" },
            mark.unwrap_or(""),
        ];
        let class = class.join(" ");
        let (sorted, sorted_by_key) = (name.clone(), name.clone());
        let (started, entered, left) = (name.clone(), name.clone(), name.clone());
        let dropped = name.clone();
        rsx! {
            th {
                key: "{name}",
                class,
                aria_sort,
                ondragover: move |ev: DragEvent| {
                    let is_over = match &*drag.peek() {
                        Some(drag) => drag.over.as_ref() == Some(&entered),
                        None => return,
                    };
                    ev.prevent_default();
                    if !is_over {
                        if let Some(drag) = &mut *drag.write() {
                            drag.over = Some(entered.clone());
                        }
                    }
                },
                ondragleave: move |_| {
                    let was_over = matches!(&*drag.peek(), Some(drag) if drag.over.as_ref() == Some(&left));
                    if was_over {
                        if let Some(drag) = &mut *drag.write() {
                            drag.over = None;
                        }
                    }
                },
                ondrop: move |ev: DragEvent| {
                    let dragged = drag.peek().clone();
                    if let Some(Drag { name, .. }) = dragged {
                        ev.prevent_default();
                        ev.stop_propagation();
                        drag.set(None);
                        if name != dropped {
                            send.call(G::Move { name, to: dropped.clone() });
                        }
                    }
                },
                div {
                    class: "grid-label",
                    role: if can_sort { "button" },
                    tabindex: if can_sort { "0" },
                    title: tip,
                    draggable: true,
                    ondragstart: move |_: DragEvent| {
                        drag.set(Some(Drag { name: started.clone(), over: None }));
                    },
                    ondragend: move |_| drag.set(None),
                    onclick: move |_| {
                        if can_sort {
                            send.call(G::Sort(sorted.clone()));
                        }
                    },
                    onkeydown: move |ev: KeyboardEvent| {
                        let is_space = ev.key() == Key::Character(" ".to_string());
                        if can_sort && (is_space || ev.key() == Key::Enter) {
                            ev.prevent_default();
                            send.call(G::Sort(sorted_by_key.clone()));
                        }
                    },
                    span { class: "grid-name", "{name}" }
                    if !arrow.is_empty() {
                        span { class: "grid-arrow", aria_hidden: "true", {arrow} }
                    }
                }
                {self.resizer(column)}
            }
        }
    }

    fn resizer(self, column: &Shown) -> Element {
        let Self {
            mut resize,
            mut pressed,
            send,
            ..
        } = self;
        let width = column.width;
        let name = &column.name;
        let (dragged, changed) = (name.clone(), name.clone());
        rsx! {
            button {
                r#type: "button",
                class: "column-resizer",
                title: "Drag to resize, double-click to fit the content",
                aria_label: "Resize {name} column",
                onmousedown: move |ev: MouseEvent| {
                    ev.stop_propagation();
                    if ev.trigger_button() != Some(dioxus::html::input_data::MouseButton::Primary) {
                        return;
                    }
                    // The overlay takes the end of the first click, so the page
                    // never sees a double click.
                    let now = Instant::now();
                    if is_double(pressed.replace(Some((dragged.clone(), now))), &dragged, now) {
                        pressed.set(None);
                        send.call(G::Fit(dragged.clone()));
                        return;
                    }
                    resize.set(Some(Resize {
                        name: dragged.clone(),
                        start_x: ev.client_coordinates().x,
                        start_width: width,
                        has_moved: false,
                    }));
                },
                onclick: move |ev: MouseEvent| ev.stop_propagation(),
                onkeydown: move |ev: KeyboardEvent| {
                    let by = match ev.key() {
                        Key::ArrowLeft => -WIDTH_STEP,
                        Key::ArrowRight => WIDTH_STEP,
                        _ => return,
                    };
                    ev.prevent_default();
                    ev.stop_propagation();
                    send.call(G::SetWidth(changed.clone(), width as i32 + by));
                    send.call(G::SaveWidths);
                },
            }
        }
    }

    /// Follows the mouse over the whole window while a column is resized.
    fn resize_overlay(self) -> Element {
        let Self {
            mut resize,
            mut pressed,
            send,
            ..
        } = self;
        if resize.read().is_none() {
            return rsx! {};
        }
        let mut finish = move || {
            if resize.take().is_some_and(|resize| resize.has_moved) {
                send.call(G::SaveWidths);
            }
        };
        rsx! {
            div {
                class: "table-resize-overlay",
                onmousemove: move |ev: MouseEvent| {
                    // The button was let go where the window did not see it.
                    if ev.held_buttons().is_empty() {
                        finish();
                        return;
                    }
                    let Some(now) = resize.peek().clone() else {
                        return;
                    };
                    let moved = ev.client_coordinates().x - now.start_x;
                    if moved.abs() < 1.0 && !now.has_moved {
                        return;
                    }
                    if !now.has_moved {
                        pressed.set(None);
                        resize.set(Some(Resize { has_moved: true, ..now.clone() }));
                    }
                    let width = f64::from(now.start_width) + moved;
                    send.call(G::SetWidth(now.name, width.round() as i32));
                },
                onmouseup: move |_| finish(),
            }
        }
    }

    /// The button with the list of columns.
    pub fn chooser(self, grid: &Grid) -> Element {
        let Self {
            mut is_choosing,
            send,
            ..
        } = self;
        let is_open = is_choosing();
        rsx! {
            div {
                class: "column-chooser",
                onkeydown: move |ev: KeyboardEvent| {
                    if is_choosing() && ev.key() == Key::Escape {
                        ev.stop_propagation();
                        is_choosing.set(false);
                    }
                },
                button {
                    r#type: "button",
                    class: "btn column-chooser-button",
                    title: "Choose the columns and their order",
                    aria_expanded: "{is_open}",
                    onclick: move |_| is_choosing.toggle(),
                    "Columns ▾"
                }
                if is_open {
                    div {
                        class: "column-chooser-backdrop",
                        onclick: move |_| is_choosing.set(false),
                    }
                    div { class: "column-chooser-panel",
                        div { class: "column-chooser-title", "Visible columns" }
                        for choice in grid.choices() {
                            {column_choice(choice, send)}
                        }
                        button {
                            r#type: "button",
                            class: "column-chooser-reset",
                            disabled: !grid.is_changed(),
                            onclick: move |_| send.call(G::ResetColumns),
                            "Reset columns"
                        }
                        button {
                            r#type: "button",
                            class: "column-chooser-reset",
                            disabled: !grid.is_changed(),
                            onclick: move |_| send.call(G::ResetWidths),
                            "Reset widths"
                        }
                    }
                }
            }
        }
    }
}

fn column_choice(choice: Choice, send: Callback<G>) -> Element {
    let Choice {
        name,
        is_shown,
        can_hide,
        can_move_up,
        can_move_down,
    } = choice;
    let shift = {
        let name = name.clone();
        move |later| {
            let name = name.clone();
            move |_: MouseEvent| {
                let name = name.clone();
                send.call(G::Shift { name, later });
            }
        }
    };
    let toggled = name.clone();
    rsx! {
        div { key: "{name}", class: "column-chooser-entry",
            label {
                class: "column-chooser-row",
                title: if !can_hide { "This column is always shown" },
                input {
                    r#type: "checkbox",
                    checked: is_shown,
                    disabled: !can_hide,
                    onchange: move |ev: FormEvent| {
                        send.call(G::Show(toggled.clone(), ev.checked()));
                    },
                }
                span { "{name}" }
            }
            div { class: "column-reorder-buttons",
                button {
                    r#type: "button",
                    class: "column-reorder-button",
                    title: "Move column earlier",
                    disabled: !can_move_up,
                    onclick: shift(false),
                    "↑"
                }
                button {
                    r#type: "button",
                    class: "column-reorder-button",
                    title: "Move column later",
                    disabled: !can_move_down,
                    onclick: shift(true),
                    "↓"
                }
            }
        }
    }
}

/// The columns in their order, for the cells of a row. Rows do not depend on
/// the widths, so they are not drawn again when the window changes its size.
pub fn cell_order(grid: &Grid) -> Vec<Shown> {
    grid.layout(0.0)
}

/// What takes room beside the columns.
fn beside(look: &Look) -> f32 {
    if look.ticks.is_some() {
        TICKS
    } else {
        EDGE
    }
}

fn table_width(columns: &[Shown], look: &Look) -> f32 {
    beside(look) + columns.iter().map(|column| column.width).sum::<f32>()
}

/// Where the dragged column will be: it takes the place of the one it is
/// dropped on, which makes room on the side it came from.
fn drop_mark(columns: &[Shown], at: usize, drag: &Drag) -> Option<&'static str> {
    if drag.over.as_ref() != Some(&columns[at].name) {
        return None;
    }
    let from = columns.iter().position(|column| column.name == drag.name)?;
    match from.cmp(&at) {
        std::cmp::Ordering::Less => Some("drop-after"),
        std::cmp::Ordering::Greater => Some("drop-before"),
        std::cmp::Ordering::Equal => None,
    }
}

fn is_double(before: Option<(String, Instant)>, name: &str, now: Instant) -> bool {
    before.is_some_and(|(pressed, at)| pressed == name && now.duration_since(at) < DOUBLE_CLICK)
}

/// A cell with an optional dot in front of its text. The text is there as a
/// tooltip too, as it can be cut.
pub fn grid_cell(cell: &CellView, column: &Shown) -> Element {
    text_cell(cell, column.is_number, None)
}

/// The same with another tooltip.
pub fn text_cell(cell: &CellView, is_number: bool, tip: Option<String>) -> Element {
    let CellView { text, class, dot } = cell;
    let tip = tip.or_else(|| (!text.is_empty()).then(|| text.clone()));
    rsx! {
        td { class: if is_number { "num" }, title: tip,
            if let Some(dot) = dot {
                div { class: "cell-status",
                    span { class: "status-dot {dot}" }
                    span { class: "cell-text {class}", "{text}" }
                }
            } else {
                span { class: *class, "{text}" }
            }
        }
    }
}

/// The empty cell below the last head.
pub fn fill_cell() -> Element {
    rsx! {
        td { class: "table-fill-column" }
    }
}

#[cfg(test)]
mod tests {
    use podscope_core::grid::Column;

    use super::*;

    fn grid() -> Grid {
        Grid::new(vec![
            Column::new("Name"),
            Column::new("Status"),
            Column::number("Count"),
        ])
    }

    fn drag(name: &str, over: &str) -> Drag {
        Drag {
            name: name.to_string(),
            over: Some(over.to_string()),
        }
    }

    #[test]
    fn the_mark_is_on_the_side_where_the_column_will_be() {
        let columns = cell_order(&grid());
        let mark = |at, name, over| drop_mark(&columns, at, &drag(name, over));
        assert_eq!(mark(2, "Name", "Count"), Some("drop-after"));
        assert_eq!(mark(0, "Count", "Name"), Some("drop-before"));
        assert_eq!(mark(1, "Count", "Name"), None);
        assert_eq!(mark(0, "Name", "Name"), None);
    }

    #[test]
    fn two_quick_presses_on_one_column_are_a_double_click() {
        let now = Instant::now();
        let soon = now + Duration::from_millis(100);
        let before = || Some(("Name".to_string(), now));
        assert!(is_double(before(), "Name", soon));
        assert!(!is_double(before(), "Status", soon));
        assert!(!is_double(before(), "Name", now + Duration::from_secs(1)));
        assert!(!is_double(None, "Name", now));
    }

    #[test]
    fn the_table_fills_its_room() {
        for ticks in [None, Some(rsx! {})] {
            let look = Look {
                ticks,
                ..Look::default()
            };
            for room in [900.0, 1366.0, 2560.0] {
                let width = table_width(&grid().layout(room - beside(&look)), &look);
                assert!(width <= room && width > room - 4.0, "{width} of {room}");
            }
        }
    }

    #[test]
    fn every_column_has_a_head_that_sorts_and_resizes() {
        use dioxus::core::{AttributeValue, Mutation};

        fn table() -> Element {
            let view = use_grid_view(|_| {});
            let mut grid = grid();
            grid.sort_by("Count", false);
            let look = Look {
                unsorted: &["Status"],
                ..Look::default()
            };
            rsx! {
                {view.chooser(&grid)}
                {view.boxed(&grid, look, rsx! { tbody {} })}
            }
        }
        let made = VirtualDom::new(table).rebuild_to_vec();
        let values = |wanted: &str| -> Vec<String> {
            let value = |edit: &Mutation| match edit {
                Mutation::SetAttribute {
                    name,
                    value: AttributeValue::Text(value),
                    ..
                } if *name == wanted => Some(value.clone()),
                _ => None,
            };
            made.edits.iter().filter_map(value).collect()
        };
        assert_eq!(values("aria-sort"), ["none", "descending"]);
        let labels = values("aria-label");
        for name in ["Name", "Status", "Count"] {
            assert!(
                labels.contains(&format!("Resize {name} column")),
                "{labels:?}"
            );
        }
    }
}
