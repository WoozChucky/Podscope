//! The page with the table of one kind of resource, drawn from
//! [`podscope_core::resource_table`].

use std::rc::Rc;

use dioxus::prelude::*;
use podscope_core::object_panel::PanelMessage;
use podscope_core::resource_table::{
    ColumnChoice, Creating, Header, Insights, ResourceTable, TableCell, TableMessage as M,
};

use crate::actions;
use crate::app::{AskSeed, Page};
use crate::k8s::ClusterConn;
use crate::part::{use_part, Part};
use crate::rows::{CellView, RowView};
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuState};
use crate::ui::dock::DockRequest;
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_details::ObjectDetails;
use crate::ui::object_menu::{
    panel_dialogs, row_menu, use_jumps, Jump, NamespacePicker, PanelHost,
};
use crate::ui::table_view::{row_class, use_table_view, Piece, TableView};
use crate::ui::yaml_editor::YamlEditorModal;

/// Marks a window with a single view. The dock and Ask AI are only in the main
/// window, so what opens them is left out.
#[derive(Clone, Copy)]
pub struct SeparateWindow;

pub fn use_main_window() -> bool {
    use_hook(|| try_consume_context::<SeparateWindow>().is_none())
}

/// A column that is being resized with the mouse.
#[derive(Clone, Debug, PartialEq)]
struct ColumnDrag {
    key: String,
    start_x: f64,
    start_width: u16,
}

#[component]
pub fn ResourceListPage(
    conn: ClusterConn,
    page: Page,
    /// The pane this page is in, to tell which jumps are meant for it.
    pane_key: String,
    ns_filter: Vec<String>,
    on_jump: EventHandler<Jump>,
    on_ask_ai: EventHandler<AskSeed>,
    on_open_dock: EventHandler<DockRequest>,
) -> Element {
    let main_window = use_main_window();
    let host = PanelHost {
        on_jump,
        on_ask_ai,
        on_open_dock,
        namespaces: use_hook(try_consume_context::<NamespacePicker>),
    };
    let table = use_part(
        || ResourceTable::new(conn.clone(), page.clone(), ns_filter.clone(), main_window),
        move |table, request| {
            if let Err(e) = host.run(request) {
                table.send(M::Panel(PanelMessage::Status(Some((false, e)))));
            }
        },
    );
    use_effect(use_reactive((&ns_filter,), move |(namespaces,)| {
        table.send(M::Namespaces(namespaces));
    }));
    use_jumps(pane_key, page, move |jump| table.send(M::Arrive(jump)));
    let send = use_callback(move |message| table.send(M::Panel(message)));

    let menu = use_menu_ctx();
    let columns_open = use_signal(|| false);
    let mut drag = use_signal(|| None::<ColumnDrag>);

    let state = table.read();
    let panel = &state.panel;
    let details = panel.selected.clone().map(|row| {
        let entries = match state.has_menu() {
            true => panel.menu(state.group(), state.kind(), &row),
            false => Vec::new(),
        };
        rsx! {
            ObjectDetails {
                conn: conn.clone(),
                group: state.group(),
                kind: state.kind(),
                facts: state.facts(&row),
                entries,
                row,
                tab: panel.tab,
                status: panel.status.clone(),
                send,
            }
        }
    });

    rsx! {
        div { class: "page",
            {toolbar(&state, table, columns_open)}
            if let Some(error) = &state.error {
                div { class: "page-error", "{error}" }
            }
            match state.metrics_text() {
                Some((true, text)) => rsx! { div { class: "page-error", "{text}" } },
                Some((false, text)) => rsx! {
                    div { class: "toolbar-meta dim", role: "status", "{text}" }
                },
                None => rsx! {},
            }
            if let Some((ok, text)) = &panel.status {
                div { class: if *ok { "page-status ok" } else { "page-status err" }, "{text}" }
            }
            div { class: "page-body",
                if let Some(insights) = state.insights() {
                    {insights_bar(insights)}
                }
                {rows_table(&state, table, menu, drag, send)}
                if let Some(message) = state.loading_text() {
                    LoadingIndicator { message }
                } else if let Some(text) = state.empty_text() {
                    div { class: "page-placeholder",
                        div { class: "placeholder-icon", "▤" }
                        div { "{text}" }
                    }
                }
            }
            {details}
            {panel_dialogs(panel, send)}
            if let Some(creating) = state.creating.clone() {
                {create_dialog(creating, table)}
            }
            if state.asking_to_delete {
                {delete_dialog(&state, table)}
            }
            if drag().is_some() {
                div {
                    class: "table-resize-overlay",
                    onmousemove: move |ev: MouseEvent| {
                        if let Some(drag) = drag() {
                            let moved = ev.client_coordinates().x - drag.start_x;
                            let width = f64::from(drag.start_width) + moved;
                            table.send(M::SetWidth(drag.key, width.round() as i32));
                        }
                    },
                    onmouseup: move |_| {
                        drag.set(None);
                        table.send(M::SaveWidths);
                    },
                }
            }
        }
    }
}

fn toolbar(
    state: &ResourceTable,
    table: Part<ResourceTable>,
    mut columns_open: Signal<bool>,
) -> Element {
    let deleting = state.deleting;
    rsx! {
        div { class: "page-toolbar",
            h2 { "{state.title()}" }
            if state.loaded {
                span { class: "toolbar-meta", "{state.count_text()}" }
                if let Some(what) = state.only_text() {
                    button {
                        class: "btn only-chip",
                        title: "{what}. Click to show all.",
                        onclick: move |_| table.send(M::ShowAll),
                        "{what} ✕"
                    }
                }
                if let Some(text) = state.stale_text() {
                    span { class: "toolbar-meta", role: "status", {text} }
                }
            }
            if let Some(text) = state.checked_text() {
                span { class: "toolbar-meta selection-count", "{text}" }
                button {
                    class: "btn danger",
                    disabled: deleting,
                    onclick: move |_| table.send(M::AskToDelete),
                    if deleting { "Deleting…" } else { "Delete selected" }
                }
                button {
                    class: "btn-link",
                    disabled: deleting,
                    onclick: move |_| table.send(M::ClearChecked),
                    "Clear"
                }
            }
            div { class: "toolbar-spacer" }
            input {
                class: "search-box",
                r#type: "text",
                placeholder: "Filter…",
                value: "{state.filter}",
                oninput: move |ev: FormEvent| table.send(M::Filter(ev.value())),
            }
            div { class: "column-chooser",
                button {
                    class: "btn column-chooser-button",
                    title: "Choose visible columns",
                    aria_label: "Choose visible columns",
                    onclick: move |_| columns_open.toggle(),
                    "Columns ▾"
                }
                if columns_open() {
                    div {
                        class: "column-chooser-backdrop",
                        onclick: move |_| columns_open.set(false),
                    }
                    div {
                        class: "column-chooser-panel",
                        onkeydown: move |ev: KeyboardEvent| {
                            if ev.key() == keyboard_types::Key::Escape {
                                columns_open.set(false);
                            }
                        },
                        div { class: "column-chooser-title", "Visible columns" }
                        for choice in state.column_choices() {
                            {column_choice(choice, table)}
                        }
                        button {
                            class: "column-chooser-reset",
                            onclick: move |_| table.send(M::ResetColumns),
                            "Reset visible columns"
                        }
                        button {
                            class: "column-chooser-reset",
                            onclick: move |_| table.send(M::ResetWidths),
                            "Reset column widths"
                        }
                    }
                }
            }
            button {
                class: "btn primary",
                title: "Create a resource from a YAML manifest",
                onclick: move |_| table.send(M::OpenCreate),
                "+ Create"
            }
        }
    }
}

fn column_choice(choice: ColumnChoice, table: Part<ResourceTable>) -> Element {
    let ColumnChoice {
        name,
        shown,
        can_move_up,
        can_move_down,
    } = choice;
    let shift = {
        let name = name.clone();
        move |later| {
            let name = name.clone();
            move |_: MouseEvent| {
                let name = name.clone();
                table.send(M::MoveColumn { name, later });
            }
        }
    };
    let toggled = name.clone();
    rsx! {
        div { key: "{name}", class: "column-chooser-entry",
            label { class: "column-chooser-row",
                input {
                    r#type: "checkbox",
                    checked: shown,
                    onchange: move |ev: FormEvent| {
                        table.send(M::ShowColumn(toggled.clone(), ev.checked()));
                    },
                }
                span { "{name}" }
            }
            div { class: "column-reorder-buttons",
                button {
                    class: "column-reorder-button",
                    title: "Move column earlier",
                    disabled: !can_move_up,
                    onclick: shift(false),
                    "↑"
                }
                button {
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

/// The strip above the Deployments that sums up those in view.
fn insights_bar(insights: &Insights) -> Element {
    rsx! {
        div { class: "insights-bar",
            div { class: "insight",
                span { class: "insight-label", "Items:" }
                span {
                    class: "insight-value",
                    title: "{insights.items_tooltip}",
                    "{insights.items}"
                }
            }
            div { class: "insight",
                span { class: "insight-label", "Availability:" }
                span {
                    class: "insight-value",
                    title: "Availability = total available ÷ total desired (current view). If total desired is 0, shows n/a",
                    "{insights.availability}"
                }
            }
            div { class: "insight",
                span { class: "insight-label", "Status:" }
                for (status, count) in &insights.statuses {
                    span {
                        key: "{status.label()}",
                        class: "insight-value insight-status",
                        title: "{status.description()}",
                        "{status.label()}: {count}"
                    }
                }
            }
            div { class: "insight",
                span { class: "insight-label", "Namespaces:" }
                span {
                    class: "insight-value",
                    title: "Number of unique namespaces that have at least one deployment in the currently filtered list",
                    "{insights.namespaces}"
                }
            }
            div { class: "insight",
                span { class: "insight-label", "Warnings:" }
                span {
                    class: "insight-value",
                    title: "Number of deployments in this view that have warnings",
                    "{insights.warnings}"
                }
            }
        }
    }
}

fn rows_table(
    state: &ResourceTable,
    table: Part<ResourceTable>,
    menu: MenuState,
    drag: Signal<Option<ColumnDrag>>,
    send: Callback<PanelMessage>,
) -> Element {
    let headers = state.headers();
    let widths = headers.iter().map(|header| u32::from(header.width));
    let table_width = 34 + widths.sum::<u32>();
    // Those with the tick boxes and the rest of the width, too.
    let columns = headers.len() + 2;
    rsx! {
        table {
            class: "res-table res-table-resizable res-table-placed",
            style: "width: 100%; min-width: {table_width}px; table-layout: fixed;",
            // Not all rows are there, so screen readers need their number.
            aria_rowcount: state.len() as i64 + 1,
            colgroup {
                col { style: "width: 34px;" }
                for header in &headers {
                    col { style: "width: {header.width}px;" }
                }
                col {}
            }
            thead {
                tr { aria_rowindex: 1,
                    th { class: "select-col",
                        input {
                            r#type: "checkbox",
                            title: "Select all visible resources",
                            checked: state.all_checked(),
                            disabled: state.deleting,
                            onchange: move |ev: FormEvent| table.send(M::CheckAll(ev.checked())),
                        }
                    }
                    for header in headers {
                        {column_header(header, table, drag)}
                    }
                    th { class: "table-fill-column" }
                }
            }
            TableRows { table, columns, menu, send }
        }
    }
}

fn column_header(
    header: Header,
    table: Part<ResourceTable>,
    mut drag: Signal<Option<ColumnDrag>>,
) -> Element {
    let Header {
        text,
        label,
        sort,
        key,
        width,
        hint,
    } = header;
    let dragged = key.clone();
    rsx! {
        th {
            class: "sortable resizable-column",
            title: hint,
            style: "width: {width}px;",
            onclick: move |_| table.send(M::Sort(sort)),
            "{text}"
            button {
                r#type: "button",
                class: "column-resizer",
                title: "Resize {label} column",
                aria_label: "Resize {label} column",
                onmousedown: move |ev: MouseEvent| {
                    ev.stop_propagation();
                    drag.set(Some(ColumnDrag {
                        key: dragged.clone(),
                        start_x: ev.client_coordinates().x,
                        start_width: width,
                    }));
                },
                onclick: move |ev: MouseEvent| ev.stop_propagation(),
                onkeydown: move |ev: KeyboardEvent| {
                    let by = match ev.key() {
                        keyboard_types::Key::ArrowLeft => -16,
                        keyboard_types::Key::ArrowRight => 16,
                        _ => return,
                    };
                    ev.prevent_default();
                    table.send(M::ChangeWidth(key.clone(), by));
                },
            }
        }
    }
}

/// The rows in view. Scrolling draws only these again and not the whole page.
#[component]
fn TableRows(
    table: Part<ResourceTable>,
    columns: usize,
    menu: MenuState,
    send: Callback<PanelMessage>,
) -> Element {
    let view = use_table_view();
    let state = table.read();
    let pieces = view.pieces(state.len(), &[]).into_iter();
    let rows = pieces.flat_map(|piece| match piece {
        Piece::Space(places) => vec![view.space(&places, columns)],
        Piece::Rows(places) => {
            let rows = places.filter_map(|place| Some((place, state.row(place)?)));
            rows.map(|(place, row)| table_row(&state, table, place, row, view, menu, send))
                .collect()
        }
    });
    rsx! {
        tbody { id: view.id(), onmounted: move |_| view.watch(), {rows} }
    }
}

fn table_row(
    state: &ResourceTable,
    table: Part<ResourceTable>,
    place: usize,
    row: &RowView,
    view: TableView,
    menu: MenuState,
    send: Callback<PanelMessage>,
) -> Element {
    let key = (row.namespace.clone(), row.name.clone());
    let has_menu = state.has_menu();
    // One copy for both handlers: the object can be large.
    let object = Rc::new(row.clone());
    let clicked = object.clone();
    rsx! {
        tr {
            // By place: rows that change under a watch must not move the page or
            // take the focus away.
            key: "{place}",
            class: row_class(place, state.is_selected(row)),
            aria_rowindex: place as i64 + 2,
            onclick: move |_| send.call(PanelMessage::Open((*clicked).clone())),
            oncontextmenu: move |ev: MouseEvent| {
                if has_menu {
                    let items = {
                        let state = table.read();
                        row_menu(&state.panel, state.group(), state.kind(), &object, send)
                    };
                    ctx_menu_event(ev, menu, items);
                }
            },
            td { class: "select-col",
                input {
                    r#type: "checkbox",
                    checked: state.is_checked(row),
                    disabled: state.deleting,
                    onfocus: move |_| view.focus(place),
                    onclick: move |ev: MouseEvent| ev.stop_propagation(),
                    onchange: move |ev: FormEvent| table.send(M::Check(key.clone(), ev.checked())),
                }
            }
            if state.namespaced() {
                td { span { class: "dim", "{row.namespace}" } }
            }
            td { "{row.name}" }
            for cell in state.cells(row) {
                {used_cell(cell)}
            }
            td { class: "table-fill-column" }
        }
    }
}

/// A cell, with a bar for how much of a node is used.
fn used_cell(cell: TableCell) -> Element {
    let Some(percent) = cell.used else {
        return render_cell(&cell.cell);
    };
    let text = &cell.cell.text;
    let width = percent.clamp(0.0, 100.0);
    let color = if cell.is_cpu {
        "node-usage-cpu"
    } else {
        "node-usage-memory"
    };
    rsx! {
        td {
            title: cell.used_text(),
            div { class: "node-usage-cell",
                span { class: "node-usage-track",
                    span { class: "node-usage-fill {color}", style: "width: {width}%;" }
                }
                span { "{text}" }
            }
        }
    }
}

/// Render one table cell (optionally with a leading status dot).
pub fn render_cell(c: &CellView) -> Element {
    match c.dot {
        Some(dot) => rsx! {
            td {
                div { class: "cell-status",
                    span { class: "status-dot {dot}" }
                    span { class: "{c.class}", "{c.text}" }
                }
            }
        },
        None => rsx! {
            td { span { class: "{c.class}", "{c.text}" } }
        },
    }
}

fn create_dialog(creating: Creating, table: Part<ResourceTable>) -> Element {
    rsx! {
        YamlEditorModal {
            title: "Create resource from YAML".to_string(),
            initial: String::new(),
            apply_label: creating.apply_label(),
            error: creating.error,
            busy: creating.busy,
            on_apply: move |yaml| table.send(M::Create(yaml)),
            on_cancel: move |_| table.send(M::CancelCreate),
        }
    }
}

fn delete_dialog(state: &ResourceTable, table: Part<ResourceTable>) -> Element {
    let rows = state.checked_rows();
    let cancel = move |_| table.send(M::CancelDelete);
    rsx! {
        div { class: "modal-backdrop", onclick: cancel }
        div { class: "modal",
            div { class: "modal-title", "Delete {rows.len()} {state.kind()} resource(s)?" }
            div { class: "modal-text",
                "This permanently deletes the resources below. Resources managed by a controller may be recreated. This cannot be undone."
            }
            div { class: "delete-list", tabindex: "0",
                for row in rows {
                    div { key: "{row.namespace}/{row.name}",
                        if !row.namespace.is_empty() {
                            span { class: "dim", "{row.namespace} / " }
                        }
                        "{row.name}"
                        if let Some(more) = actions::also_deleted(&row.object) {
                            div { class: "dialog-warning", "{more}" }
                        }
                    }
                }
            }
            div { class: "modal-buttons",
                button { class: "btn", onclick: cancel, "Cancel" }
                button {
                    class: "btn danger",
                    onclick: move |_| table.send(M::DeleteChecked),
                    "Delete selected"
                }
            }
        }
    }
}
