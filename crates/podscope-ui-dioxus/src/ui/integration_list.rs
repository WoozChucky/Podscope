//! The page with the table of one kind of Flux or External Secrets objects,
//! drawn from [`podscope_core::integration_table`].

use std::rc::Rc;

use dioxus::prelude::*;
use podscope_core::integration_table::{IntegrationMessage as M, IntegrationTable, Source};
use podscope_core::object_panel::PanelMessage;

use crate::app::AskSeed;
use crate::k8s::ClusterConn;
use crate::part::{use_part, Part};
use crate::rows::RowView;
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuState};
use crate::ui::dock::DockRequest;
use crate::ui::object_details::ObjectDetails;
use crate::ui::object_menu::{
    panel_dialogs, row_menu, use_jumps, Jump, NamespacePicker, PanelHost,
};
use crate::ui::resource_list::{render_cell, use_main_window};
use crate::ui::table_view::{row_class, use_table_view, widest, Piece};

/// Placeholder shown when the cluster has none of the kinds of the page.
pub fn not_installed(title: &str, source: Source) -> Element {
    let (text, hint) = source.not_installed();
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{title}" }
            }
            div { class: "page-body",
                div { class: "page-placeholder",
                    div { class: "placeholder-icon", {source.icon()} }
                    div { {text} }
                    div {
                        class: "dim",
                        style: "margin-top: 8px; max-width: 520px;",
                        {hint}
                    }
                }
            }
        }
    }
}

#[component]
pub fn IntegrationListPage(
    conn: ClusterConn,
    source: Source,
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
        || IntegrationTable::new(conn.clone(), source, ns_filter.clone(), main_window),
        move |table, request| {
            if let Err(e) = host.run(request) {
                table.send(M::Panel(PanelMessage::Status(Some((false, e)))));
            }
        },
    );
    use_effect(use_reactive((&ns_filter,), move |(namespaces,)| {
        table.send(M::Namespaces(namespaces));
    }));
    use_jumps(pane_key, source.page(), move |jump| {
        table.send(M::Arrive(jump))
    });
    let send = use_callback(move |message| table.send(M::Panel(message)));
    let menu = use_menu_ctx();

    let title = source.title();
    let state = table.read();
    if state.not_installed {
        return not_installed(title, source);
    }
    let panel = &state.panel;
    let details = panel.selected.clone().map(|row| {
        let kind = state.kind(&row);
        rsx! {
            ObjectDetails {
                conn: conn.clone(),
                group: source.group(),
                facts: state.facts(&row),
                entries: panel.menu(source.group(), &kind, &row),
                kind,
                row,
                tab: panel.tab,
                status: panel.status.clone(),
                send,
            }
        }
    });

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{title}" }
                span { class: "toolbar-meta", "{state.count_text()}" }
                div { class: "toolbar-spacer" }
                input {
                    class: "search-box",
                    r#type: "text",
                    placeholder: "Filter…",
                    value: "{state.filter}",
                    oninput: move |ev: FormEvent| table.send(M::Filter(ev.value())),
                }
            }
            match state.problem() {
                Some((true, text)) => rsx! {
                    div { class: "page-status warn", style: "white-space: pre-wrap;", "{text}" }
                },
                Some((false, text)) => rsx! { div { class: "page-error", "{text}" } },
                None => rsx! {},
            }
            if let Some((ok, text)) = &panel.status {
                div { class: if *ok { "page-status ok" } else { "page-status err" }, "{text}" }
            }
            div { class: "page-body",
                if let Some(text) = state.loading_text() {
                    div { class: "page-placeholder",
                        div { class: "spinner" }
                        div { "{text}" }
                    }
                } else {
                    table {
                        class: "res-table res-table-placed",
                        // Not all rows are there, so screen readers need their number.
                        aria_rowcount: state.shown_rows().len() as i64 + 1,
                        thead {
                            tr { aria_rowindex: 1,
                                th { "Namespace" }
                                th { "Name" }
                                for column in source.columns() {
                                    th { "{column}" }
                                }
                            }
                        }
                        TableRows { table, menu, send }
                    }
                    if let Some(text) = state.empty_text() {
                        div { class: "page-placeholder",
                            div { class: "placeholder-icon", {source.icon()} }
                            div { "{text}" }
                        }
                    }
                }
            }
            {panel_dialogs(panel, send)}
            {details}
        }
    }
}

/// The rows in view. Scrolling draws only these again and not the whole page.
#[component]
fn TableRows(
    table: Part<IntegrationTable>,
    menu: MenuState,
    send: Callback<PanelMessage>,
) -> Element {
    let view = use_table_view();
    // The columns are as wide as their texts, so the widest ones are always
    // there, or the columns would move while scrolling.
    let keep = use_memo(move || {
        let state = table.read();
        widest(state.shown_rows().iter().map(|row| {
            let cells = row.cells.iter().map(|cell| cell.text.as_str());
            let names = [row.namespace.as_str(), row.name.as_str()];
            names.into_iter().chain(cells).collect()
        }))
    });
    let state = table.read();
    let shown = state.shown_rows();
    let columns = state.source().columns().len() + 2;
    let pieces = view.pieces(shown.len(), &keep.read()).into_iter();
    let rows = pieces.flat_map(|piece| match piece {
        Piece::Space(places) => vec![view.space(&places, columns)],
        Piece::Rows(places) => {
            let rows = places.filter_map(|place| Some((place, shown.get(place)?)));
            rows.map(|(place, row)| table_row(&state, table, place, row, menu, send))
                .collect()
        }
    });
    rsx! {
        tbody { id: view.id(), onmounted: move |_| view.watch(), {rows} }
    }
}

fn table_row(
    state: &IntegrationTable,
    table: Part<IntegrationTable>,
    place: usize,
    row: &RowView,
    menu: MenuState,
    send: Callback<PanelMessage>,
) -> Element {
    let object = Rc::new(row.clone());
    let clicked = object.clone();
    rsx! {
        tr {
            // By place: rows that change under a watch must not move the page.
            key: "{place}",
            class: row_class(place, state.is_selected(row)),
            aria_rowindex: place as i64 + 2,
            onclick: move |_| send.call(PanelMessage::Open((*clicked).clone())),
            oncontextmenu: move |ev: MouseEvent| {
                let items = {
                    let state = table.read();
                    let (group, kind) = (state.source().group(), state.kind(&object));
                    row_menu(&state.panel, group, &kind, &object, send)
                };
                ctx_menu_event(ev, menu, items);
            },
            td { span { class: "dim", "{row.namespace}" } }
            td { "{row.name}" }
            {row.cells.iter().map(render_cell)}
        }
    }
}
