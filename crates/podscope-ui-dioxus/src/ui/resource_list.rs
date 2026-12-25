//! The page with the table of one kind of resource, drawn from
//! [`podscope_core::resource_table`].

use std::rc::Rc;

use dioxus::prelude::*;
use podscope_core::grid::Shown;
use podscope_core::object_panel::PanelMessage;
use podscope_core::resource_table::{
    Creating, Insights, ResourceTable, TableCell, TableMessage as M,
};

use crate::actions;
use crate::app::{AskSeed, Page};
use crate::k8s::ClusterConn;
use crate::part::{use_part, Part};
use crate::rows::RowView;
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuState};
use crate::ui::dock::DockRequest;
use crate::ui::grid_view::{cell_order, fill_cell, grid_cell, use_grid_view, GridView, Look};
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_details::ObjectDetails;
use crate::ui::object_menu::{
    panel_dialogs, row_menu, use_jumps, Jump, NamespacePicker, PanelHost,
};
use crate::ui::table_view::{row_class, use_table_view, Piece, TableView};
use crate::ui::yaml_editor::YamlEditorModal;
use podscope_core::object_menu::Place;

/// Marks a window with a single view. The dock and Ask AI are only in the main
/// window, so what opens them is left out.
#[derive(Clone, Copy)]
pub struct SeparateWindow;

pub fn use_main_window() -> bool {
    use_hook(|| try_consume_context::<SeparateWindow>().is_none())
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
        || {
            ResourceTable::new(
                conn.clone(),
                page.clone(),
                ns_filter.clone(),
                Place::web(main_window),
            )
        },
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
    let grid = use_grid_view(move |message| table.send(M::Grid(message)));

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
            {toolbar(&state, table, grid)}
            if let Some(error) = &state.error {
                div { class: "page-error", "{error}" }
            }
            match state.metrics_text() {
                Some((true, text)) => rsx! { div { class: "page-error", "{text}" } },
                Some((false, text)) => rsx! {
                    div { class: "page-note", role: "status", "{text}" }
                },
                None => rsx! {},
            }
            if let Some((ok, text)) = &panel.status {
                div { class: if *ok { "page-status ok" } else { "page-status err" }, "{text}" }
            }
            div { class: "page-body", onresize: move |ev| grid.measured(ev),
                if let Some(insights) = state.insights() {
                    {insights_bar(insights)}
                }
                {rows_table(&state, table, grid, menu, send)}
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
                {create_dialog(creating, state.example(), table)}
            }
            if state.asking_to_delete {
                {delete_dialog(&state, table)}
            }
        }
    }
}

fn toolbar(state: &ResourceTable, table: Part<ResourceTable>, grid: GridView) -> Element {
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
            {grid.chooser(state.grid())}
            button {
                class: "btn primary",
                title: "Create a resource from a YAML manifest",
                onclick: move |_| table.send(M::OpenCreate),
                "+ Create"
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
    grid: GridView,
    menu: MenuState,
    send: Callback<PanelMessage>,
) -> Element {
    let look = Look {
        class: "res-table-placed",
        hint: &|name| state.column_hint(name),
        ticks: Some(rsx! {
            input {
                r#type: "checkbox",
                title: "Select all visible resources",
                checked: state.all_checked(),
                disabled: state.deleting,
                onchange: move |ev: FormEvent| table.send(M::CheckAll(ev.checked())),
            }
        }),
        // Not all rows are there, so screen readers need their number.
        rows: Some(state.len()),
        ..Look::default()
    };
    grid.table(state.grid(), look, rsx! { TableRows { table, menu, send } })
}

/// The rows in view. Scrolling draws only these again and not the whole page.
#[component]
fn TableRows(table: Part<ResourceTable>, menu: MenuState, send: Callback<PanelMessage>) -> Element {
    let view = use_table_view();
    let state = table.read();
    let columns = cell_order(state.grid());
    // With the tick boxes and what is left over.
    let count = columns.len() + 2;
    let pieces = view.pieces(state.len()).into_iter();
    let rows = pieces.flat_map(|piece| match piece {
        Piece::Space(places) => vec![view.space(&places, count)],
        Piece::Rows(places) => {
            let rows = places.filter_map(|place| Some((place, state.row(place)?)));
            rows.map(|(place, row)| {
                table_row(&state, table, place, row, &columns, view, menu, send)
            })
            .collect()
        }
    });
    rsx! {
        tbody { id: view.id(), onmounted: move |_| view.watch(), {rows} }
    }
}

#[allow(clippy::too_many_arguments)]
fn table_row(
    state: &ResourceTable,
    table: Part<ResourceTable>,
    place: usize,
    row: &RowView,
    columns: &[Shown],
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
            for column in columns {
                {used_cell(state.cell_at(row, column.index), column)}
            }
            {fill_cell()}
        }
    }
}

/// A cell, with a bar for how much of a node is used.
fn used_cell(cell: TableCell, column: &Shown) -> Element {
    let Some(percent) = cell.used else {
        return grid_cell(&cell.cell, column);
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

fn create_dialog(
    creating: Creating,
    example: Option<String>,
    table: Part<ResourceTable>,
) -> Element {
    rsx! {
        YamlEditorModal {
            title: "Create resource from YAML".to_string(),
            initial: String::new(),
            example,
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
