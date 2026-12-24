//! The External Secrets section: a dashboard (figures, what needs attention,
//! stores, operator events, managed Secrets) and list pages for the
//! operator's kinds.

use std::time::Duration;

use dioxus::prelude::*;
use podscope_core::eso_view::{
    self, activity_note, attention_note, figure_text, hidden_events_text, kind_of,
    managed_secrets_note, open_url, row_key, stores_note, used_by_text, used_text, GETTING_STARTED,
    SHOWN_EVENTS,
};

use crate::app::{AskSeed, Page};
use crate::eso::dashboard::{
    self, Activity, Attention, Dashboard, Figure, ManagedSecret, Snapshot, StoreRow,
};
use crate::eso::{self, EsoView};
use crate::k8s::ClusterConn;
use crate::rows::RowView;
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx};
use crate::ui::dock::DockRequest;
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_details::{detail_facts, ObjectDetails};
use crate::ui::object_menu::{
    row_menu, use_jump_arrival, DetailTab, Jump, MenuTargets, ObjectDialogs,
};
use crate::ui::resource_list::render_cell;
use crate::ui::resource_list::use_main_window;

/// Placeholder shown when the cluster has no External Secrets CRDs.
fn not_installed(title: &str) -> Element {
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{title}" }
            }
            div { class: "page-body",
                div { class: "page-placeholder",
                    div { class: "placeholder-icon", "☁" }
                    div { {eso_view::NOT_INSTALLED} }
                    div {
                        class: "dim",
                        style: "margin-top: 8px; max-width: 520px;",
                        {eso_view::NOT_INSTALLED_HINT}
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- list ----

/// One ESO kind list (or all generator kinds): polling list, client-side
/// filter, read-only details drawer (status + YAML).
#[component]
pub fn EsoListPage(
    conn: ClusterConn,
    view: EsoView,
    /// The pane this page is in, to tell which jumps are meant for it.
    pane_key: String,
    ns_filter: Vec<String>,
    on_jump: EventHandler<Jump>,
    on_ask_ai: EventHandler<AskSeed>,
    on_open_dock: EventHandler<DockRequest>,
) -> Element {
    let targets: Vec<eso::ListTarget> = eso::list_targets(view).unwrap_or_default();
    let title = view.title();

    let mut rows = use_signal(Vec::<RowView>::new);
    let mut error = use_signal(|| None::<String>);
    let mut loaded = use_signal(|| false);
    let mut partial = use_signal(|| false);
    let mut crd_missing = use_signal(|| false);
    let mut filter = use_signal(String::new);
    let selected = use_signal(|| None::<RowView>);
    let status = use_signal(|| None::<(bool, String)>);
    let menu = use_menu_ctx();
    let menu_targets = MenuTargets {
        on_jump,
        on_ask_ai,
        on_open_dock,
        request: use_signal(|| None),
        status,
        selected,
        tab: use_signal(DetailTab::default),
        namespaces: None,
        main_window: use_main_window(),
    };
    use_jump_arrival(
        pane_key,
        Page::ExternalSecrets(view),
        rows,
        loaded,
        menu_targets,
        |_, _| {},
    );

    let client = use_signal(|| conn.client.clone());
    let versions = use_signal(|| conn.integration_versions.clone());
    let columns = eso_view::columns(&targets);
    let group = targets.first().map_or("", |target| target.group);
    let poll_targets = targets.clone();
    let mut poll = use_future(move || {
        // FnMut: clone out of the capture rather than moving it.
        let poll_targets = poll_targets.clone();
        async move {
            let client = client.read().clone();
            let versions = versions.read().clone();
            loop {
                let listing = eso_view::list(&client, &versions, &poll_targets).await;
                crd_missing.set(listing.not_installed);
                if let Some(listed) = listing.rows {
                    rows.set(listed);
                }
                partial.set(listing.any_listed);
                error.set(listing.problem);
                loaded.set(true);
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    });

    let visible = eso_view::visible_rows(&rows.read(), &ns_filter, &filter.read());

    let err = error.read().clone();
    let has_err = err.is_some();
    let is_loaded = *loaded.read();
    let crd_missing_value = *crd_missing.read();
    let filter_value = filter.read().clone();
    let total = rows.read().len();
    let selected_row = selected.read().clone();

    if crd_missing_value {
        return not_installed(title);
    }

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{title}" }
                span { class: "toolbar-meta", "{visible.len()} of {total}" }
                div { class: "toolbar-spacer" }
                input {
                    class: "search-box",
                    r#type: "text",
                    placeholder: "Filter…",
                    value: "{filter_value}",
                    oninput: move |ev: FormEvent| filter.set(ev.value()),
                }
            }
            if let Some(e) = err {
                if partial() {
                    div { class: "page-status warn", style: "white-space: pre-wrap;", "{e}" }
                } else {
                    div { class: "page-error", "{e}" }
                }
            }
            if let Some((ok, message)) = status() {
                div { class: if ok { "page-status ok" } else { "page-status err" }, "{message}" }
            }
            div { class: "page-body",
                if !is_loaded {
                    div { class: "page-placeholder",
                        div { class: "spinner" }
                        div { "Loading {title}…" }
                    }
                } else {
                    table { class: "res-table",
                        thead {
                            tr {
                                th { "Namespace" }
                                th { "Name" }
                                for col in columns.iter() {
                                    th { "{col}" }
                                }
                            }
                        }
                        tbody {
                            {visible.iter().map(|row| {
                                let key = row_key(row);
                                let is_sel = selected_row
                                    .as_ref()
                                    .is_some_and(|s| row_key(s) == key);
                                let name = row.name.clone();
                                let cells = row.cells.clone();
                                let onclick = {
                                    let row = row.clone();
                                    move |_| {
                                        menu_targets.open(&row);
                                    }
                                };
                                let oncontextmenu = {
                                    let (row, conn, group) = (row.clone(), conn.clone(), group);
                                    move |ev: MouseEvent| {
                                        let items =
                                            row_menu(&conn, group, kind_of(&row), &row, menu_targets);
                                        ctx_menu_event(ev, menu, items);
                                    }
                                };
                                rsx! {
                                    tr {
                                        key: "{key}",
                                        class: if is_sel { "selected" } else { "" },
                                        onclick,
                                        oncontextmenu,
                                        td { span { class: "dim", "{row.namespace}" } }
                                        td { "{name}" }
                                        {cells.iter().map(render_cell)}
                                    }
                                }
                            })}
                        }
                    }
                    if visible.is_empty() && !has_err {
                        div { class: "page-placeholder",
                            div { class: "placeholder-icon", "☁" }
                            div { "No {title} found" }
                        }
                    }
                }
            }
            ObjectDialogs {
                conn: conn.clone(),
                request: menu_targets.request,
                status,
                on_done: move |()| poll.restart(),
            }
            if let Some(row) = selected_row {
                ObjectDetails {
                    conn: conn.clone(),
                    group,
                    kind: kind_of(&row).to_string(),
                    facts: detail_facts(columns, &row)
                        .into_iter()
                        .chain(eso::status_details(&row.object).into_iter().map(|(k, v)| (k.to_string(), v)))
                        .collect::<Vec<_>>(),
                    row,
                    targets: menu_targets,
                }
            }
        }
    }
}

// ------------------------------------------------------------- dashboard ---

/// Figures by health, what needs attention, the stores and their use, recent
/// operator events and the managed Secrets.
#[component]
pub fn EsoDashboardPage(conn: ClusterConn, on_navigate: EventHandler<EsoView>) -> Element {
    let mut snapshot = use_signal(|| None::<Snapshot>);
    let mut refresh_error = use_signal(|| None::<String>);

    let client = use_signal(|| conn.client.clone());
    let versions = use_signal(|| conn.integration_versions.clone());
    use_future(move || async move {
        let client = client.read().clone();
        let versions = versions.read().clone();
        loop {
            match dashboard::snapshot(&client, &versions).await {
                // Older figures say more than none.
                Snapshot::Unreachable(error) => refresh_error.set(Some(error)),
                current => {
                    snapshot.set(Some(current));
                    refresh_error.set(None);
                }
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });

    let error = refresh_error();
    let content = match &*snapshot.read() {
        Some(Snapshot::NotInstalled) => return not_installed(EsoView::Dashboard.title()),
        Some(Snapshot::NotAllowed) => not_allowed(),
        Some(Snapshot::Empty) => nothing_created(),
        Some(Snapshot::Figures(dashboard)) => figures_view(dashboard, on_navigate),
        None | Some(Snapshot::Unreachable(_)) if error.is_some() => rsx! {
            div { class: "page-placeholder", "The status of External Secrets could not be loaded" }
        },
        None | Some(Snapshot::Unreachable(_)) => rsx! {
            LoadingIndicator { message: "Loading External Secrets status…".to_string() }
        },
    };
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { {EsoView::Dashboard.title()} }
                if error.is_some() && snapshot.read().is_some() {
                    span { class: "toolbar-meta", role: "status", "Refresh failed · Showing earlier status" }
                }
            }
            if let Some(error) = error {
                div { class: "page-error", "{error}" }
            }
            div { class: "page-body", {content} }
        }
    }
}

fn not_allowed() -> Element {
    rsx! {
        div { class: "page-placeholder",
            div { {eso_view::NOT_ALLOWED} }
            div { class: "dim", style: "margin: 8px auto 0; max-width: 520px;",
                {eso_view::NOT_ALLOWED_HINT}
            }
        }
    }
}

fn nothing_created() -> Element {
    rsx! {
        div { class: "page-placeholder",
            div { {eso_view::NOTHING_CREATED} }
            div { class: "dim", style: "margin: 8px auto 12px; max-width: 520px;",
                {eso_view::NOTHING_CREATED_HINT}
            }
            button { class: "btn-link", onclick: move |_| open_url(GETTING_STARTED),
                "Open the getting started guide"
            }
        }
    }
}

fn figures_view(dashboard: &Dashboard, on_navigate: EventHandler<EsoView>) -> Element {
    let attention_count = dashboard.attention.len();
    rsx! {
        if let Some(incomplete) = &dashboard.incomplete {
            div { class: "page-status warn", style: "white-space: pre-wrap;", "{incomplete}" }
        }
        div { class: "ov-cards", style: "margin: 16px 0; grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));",
            for figure in &dashboard.figures {
                {figure_card(figure, on_navigate)}
            }
        }

        div { class: "ov-section-title",
            "Needs attention"
            if attention_count > 0 {
                span { class: "ov-warn-badge", "{attention_count}" }
            }
        }
        if let Some(text) = attention_note(dashboard) {
            {note(&text)}
        } else {
            {attention_table(&dashboard.attention, on_navigate)}
        }

        div { class: "ov-section-title", "Stores" }
        if let Some(text) = stores_note(dashboard) {
            {note(&text)}
        } else if let Ok(stores) = &dashboard.stores {
            {stores_table(stores, on_navigate)}
        }

        div { class: "ov-section-title", "Recent operator events" }
        if let Some(text) = activity_note(dashboard) {
            {note(&text)}
        } else if let Ok(activity) = &dashboard.activity {
            {activity_table(activity, on_navigate)}
        }

        div { class: "ov-section-title", "Managed Kubernetes Secrets" }
        {note(&managed_secrets_note(dashboard))}
        if let Some(secrets) = dashboard.managed_secrets.as_ref().ok().filter(|s| !s.is_empty()) {
            {managed_secrets_table(secrets, on_navigate)}
        }
    }
}

fn note(text: &str) -> Element {
    rsx! {
        div { class: "dim", style: "margin: 0 16px 8px; font-size: 13px;", "{text}" }
    }
}

fn figure_card(figure: &Figure, on_navigate: EventHandler<EsoView>) -> Element {
    let view = figure.view;
    let (total, detail) = figure_text(figure);
    rsx! {
        button {
            key: "{figure.title}",
            class: "ov-card",
            title: "Open {view.title()}",
            onclick: move |_| on_navigate.call(view),
            span { class: "ov-count", "{total}" }
            span { class: "ov-label", "{figure.title}" }
            span { class: "ov-warn-state-hint", "{detail}" }
        }
    }
}

fn attention_table(rows: &[Attention], on_navigate: EventHandler<EsoView>) -> Element {
    rsx! {
        table { class: "res-table",
            thead {
                tr {
                    th { "Status" }
                    th { "Kind" }
                    th { "Namespace" }
                    th { "Name" }
                    th { "Message" }
                }
            }
            tbody {
                for row in rows {
                    tr {
                        key: "{row.kind}/{row.namespace}/{row.name}",
                        onclick: {
                            let view = EsoView::of_kind(row.kind);
                            move |_| on_navigate.call(view)
                        },
                        {render_cell(&row.status)}
                        td { "{row.kind}" }
                        td { span { class: "dim", "{row.namespace}" } }
                        td { "{row.name}" }
                        td { style: "white-space: normal; max-width: 640px;",
                            span { class: "dim", "{row.message}" }
                        }
                    }
                }
            }
        }
    }
}

fn stores_table(rows: &[StoreRow], on_navigate: EventHandler<EsoView>) -> Element {
    rsx! {
        table { class: "res-table",
            thead {
                tr {
                    th { "Status" }
                    th { "Kind" }
                    th { "Namespace" }
                    th { "Name" }
                    th { "Provider" }
                    th { "External secrets" }
                }
            }
            tbody {
                for row in rows {
                    tr {
                        key: "{row.store.kind}/{row.store.namespace}/{row.store.name}",
                        onclick: move |_| on_navigate.call(EsoView::SecretStores),
                        {render_cell(&row.status)}
                        td { "{row.store.kind}" }
                        td { span { class: "dim", "{row.store.namespace}" } }
                        td { "{row.store.name}" }
                        td { span { class: "dim", "{row.provider}" } }
                        td { {used_by_text(row.used_by)} }
                    }
                }
            }
        }
    }
}

fn activity_table(rows: &[Activity], on_navigate: EventHandler<EsoView>) -> Element {
    rsx! {
        table { class: "res-table",
            thead {
                tr {
                    th { "Reason" }
                    th { "Object" }
                    th { "Namespace" }
                    th { "Count" }
                    th { "Last seen" }
                    th { "Message" }
                }
            }
            tbody {
                for row in rows.iter().take(SHOWN_EVENTS) {
                    tr {
                        key: "{row.kind}/{row.namespace}/{row.name}/{row.reason}",
                        onclick: {
                            let view = EsoView::of_kind(&row.kind);
                            move |_| on_navigate.call(view)
                        },
                        td {
                            div { class: "cell-status",
                                span { class: if row.warning { "status-dot warning" } else { "status-dot ok" } }
                                span { "{row.reason}" }
                            }
                        }
                        td { "{row.kind}/{row.name}" }
                        td { span { class: "dim", "{row.namespace}" } }
                        td { "{row.count}" }
                        td { span { class: "dim", {crate::rows::format_age(row.last_seen)} } }
                        td { style: "white-space: normal; max-width: 640px;",
                            span { class: "dim", "{row.message}" }
                        }
                    }
                }
            }
        }
        if let Some(text) = hidden_events_text(rows.len()) {
            {note(&text)}
        }
    }
}

fn managed_secrets_table(rows: &[ManagedSecret], on_navigate: EventHandler<EsoView>) -> Element {
    rsx! {
        table { class: "res-table",
            thead {
                tr {
                    th { "Referenced by a pod" }
                    th { "Namespace" }
                    th { "Secret" }
                    th { "External secret" }
                }
            }
            tbody {
                for row in rows {
                    tr {
                        key: "{row.namespace}/{row.name}",
                        onclick: move |_| on_navigate.call(EsoView::ExternalSecrets),
                        td {
                            {used_text(row.used)}
                        }
                        td { span { class: "dim", "{row.namespace}" } }
                        td { "{row.name}" }
                        td { span { class: "dim", {row.external_secrets.join(", ")} } }
                    }
                }
            }
        }
    }
}
