//! The Flux section: a dashboard (summary cards, "Needs attention",
//! "Recent activity") and one list page per Flux CRD kind. When the cluster
//! has no Flux CRDs the pages show an explanatory not-installed state
//! (the menu itself is always present).

use std::time::Duration;

use dioxus::prelude::*;

use crate::app::{AskSeed, Page};
use crate::flux::{self, FluxSnapshot, FluxView};
use crate::k8s::ClusterConn;
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx};
use crate::ui::dock::DockRequest;
use crate::ui::object_details::{detail_facts, ObjectDetails};
use crate::ui::object_menu::{
    row_menu, use_jump_arrival, DetailTab, Jump, MenuTargets, ObjectDialogs,
};
use crate::ui::resource_list::use_main_window;

/// Placeholder shown when the cluster has no Flux CRDs.
fn not_installed(title: &str) -> Element {
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{title}" }
            }
            div { class: "page-body",
                div { class: "page-placeholder",
                    div { class: "placeholder-icon", "⧉" }
                    div { "Flux is not installed on this cluster" }
                    div {
                        class: "dim",
                        style: "margin-top: 8px; max-width: 520px;",
                        "No Flux CRDs were found. Install Flux (for example with `flux bootstrap`) \
                         and this page will populate automatically."
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- list ----

/// One Flux kind's table: polling list, client-side filter, read-only
/// details drawer (status + YAML).
#[component]
pub fn FluxListPage(
    conn: ClusterConn,
    view: FluxView,
    /// The pane this page is in, to tell which jumps are meant for it.
    pane_key: String,
    ns_filter: Vec<String>,
    on_jump: EventHandler<Jump>,
    on_ask_ai: EventHandler<AskSeed>,
    on_open_dock: EventHandler<DockRequest>,
) -> Element {
    let Some(kind) = view.kind() else {
        return not_installed(view.title());
    };

    let mut rows = use_signal(Vec::<crate::rows::RowView>::new);
    let mut error = use_signal(|| None::<String>);
    let mut loaded = use_signal(|| false);
    let mut crd_missing = use_signal(|| false);
    let mut filter = use_signal(String::new);
    let mut selected = use_signal(|| None::<crate::rows::RowView>);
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
        Page::Flux(view),
        rows,
        loaded,
        menu_targets,
        |_, _| {},
    );

    let client = use_signal(|| conn.client.clone());
    let versions = use_signal(|| conn.integration_versions.clone());
    let mut poll = use_future(move || async move {
        let client = client.read().clone();
        let versions = versions.read().clone();
        loop {
            match flux::list(&client, &versions, kind).await {
                Ok(objs) => {
                    let fresh = flux::rows_for(kind, &objs);
                    // Keep the drawer in sync; close it if the row went away.
                    let sel = selected.read().clone();
                    if let Some(sel) = sel {
                        match fresh
                            .iter()
                            .find(|r| r.name == sel.name && r.namespace == sel.namespace)
                        {
                            Some(f) => selected.set(Some(f.clone())),
                            None => selected.set(None),
                        }
                    }
                    rows.set(fresh);
                    error.set(None);
                    crd_missing.set(false);
                }
                Err(e) => {
                    if flux::is_not_found(&e) {
                        crd_missing.set(true);
                        rows.set(Vec::new());
                        error.set(None);
                    } else {
                        error.set(Some(format!("{e:#}")));
                    }
                }
            }
            loaded.set(true);
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });

    let q = filter.read().to_lowercase();
    let visible: Vec<crate::rows::RowView> = rows
        .read()
        .iter()
        .filter(|r| {
            if !ns_filter.is_empty() && !ns_filter.iter().any(|n| n == &r.namespace) {
                return false;
            }
            q.is_empty()
                || r.name.to_lowercase().contains(&q)
                || r.namespace.to_lowercase().contains(&q)
                || r.cells.iter().any(|c| c.text.to_lowercase().contains(&q))
        })
        .cloned()
        .collect();

    let err = error.read().clone();
    let has_err = err.is_some();
    let is_loaded = *loaded.read();
    let crd_missing_value = *crd_missing.read();
    let filter_value = filter.read().clone();
    let total = rows.read().len();
    let selected_row = selected.read().clone();
    let title = view.title();
    let columns = kind.columns();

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
                div { class: "page-error", "{e}" }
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
                                for col in columns {
                                    th { "{col}" }
                                }
                            }
                        }
                        tbody {
                            {visible.iter().map(|row| {
                                let key = format!("{}/{}", row.namespace, row.name);
                                let is_sel = selected_row
                                    .as_ref()
                                    .map(|s| s.namespace == row.namespace && s.name == row.name)
                                    .unwrap_or(false);
                                let name = row.name.clone();
                                let cells = row.cells.clone();
                                let onclick = {
                                    let row = row.clone();
                                    move |_| {
                                        menu_targets.open(&row);
                                    }
                                };
                                let oncontextmenu = {
                                    let (row, conn) = (row.clone(), conn.clone());
                                    move |ev: MouseEvent| {
                                        let (group, kind) = (kind.group(), kind.kind());
                                        let items = row_menu(&conn, group, kind, &row, menu_targets);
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
                                        {cells.iter().map(crate::ui::resource_list::render_cell)}
                                    }
                                }
                            })}
                        }
                    }
                    if visible.is_empty() && !has_err {
                        div { class: "page-placeholder",
                            div { class: "placeholder-icon", "⧉" }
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
                    group: kind.group(),
                    kind: kind.kind(),
                    facts: detail_facts(columns, &row),
                    row,
                    targets: menu_targets,
                }
            }
        }
    }
}

// ------------------------------------------------------------ dashboard ---

/// Flux overview: summary cards, degraded banner, "Needs attention" and
/// "Recent activity" tables.
#[component]
pub fn FluxDashboardPage(conn: ClusterConn, on_navigate: EventHandler<FluxView>) -> Element {
    let mut snap = use_signal(|| None::<FluxSnapshot>);
    // Shown until there is something better to show.
    let mut error = use_signal(|| None::<String>);

    let client = use_signal(|| conn.client.clone());
    let versions = use_signal(|| conn.integration_versions.clone());
    use_future(move || async move {
        let client = client.read().clone();
        let versions = versions.read().clone();
        loop {
            match flux::snapshot(&client, &versions).await {
                Ok(s) => {
                    snap.set(Some(s));
                    error.set(None);
                }
                Err(e) => error.set(Some(format!("{e:#}"))),
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });

    let value = snap.read().clone();

    let Some(snap) = value else {
        return rsx! {
            div { class: "page",
                div { class: "page-toolbar", h2 { "Flux" } }
                div { class: "page-body",
                    div { class: "page-placeholder",
                        if let Some(error) = error() {
                            div { class: "dialog-error", "Flux status could not be read: {error}" }
                        } else {
                            div { class: "spinner" }
                            div { "Loading Flux status…" }
                        }
                    }
                }
            }
        };
    };
    if !snap.installed {
        return not_installed("Flux");
    }

    // Callback is Copy, so each card closure captures its own handle.
    let nav_kustomizations = move |_| on_navigate.call(FluxView::Kustomizations);
    let nav_helm = move |_| on_navigate.call(FluxView::HelmReleases);
    let nav_sources = move |_| on_navigate.call(FluxView::GitRepositories);

    // Pre-formatted "ready/total" strings (rsx templates need named exprs).
    let kust_counts = format!(
        "{}/{}",
        snap.kustomizations.ready, snap.kustomizations.total
    );
    let helm_counts = format!("{}/{}", snap.helm_releases.ready, snap.helm_releases.total);
    let source_counts = format!("{}/{}", snap.sources.ready, snap.sources.total);
    let n_attention = snap.attention.len();
    let banner = if n_attention == 1 {
        "Degraded — 1 resource is failing reconciliation".to_string()
    } else {
        format!("Degraded — {n_attention} resources are failing reconciliation")
    };

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "Flux" }
                span { class: "toolbar-meta", "GitOps reconciliation status" }
            }
            if n_attention > 0 {
                div { class: "page-status warn", "{banner}" }
            }
            div { class: "ov-section-title", "Overview" }
            div { class: "ov-cards",
                button { class: "ov-card", onclick: nav_kustomizations,
                    span { class: "ov-count", "{kust_counts}" }
                    span { class: "ov-label", "Kustomizations ready" }
                }
                button { class: "ov-card", onclick: nav_helm,
                    span { class: "ov-count", "{helm_counts}" }
                    span { class: "ov-label", "Helm Releases ready" }
                }
                button { class: "ov-card", onclick: nav_sources,
                    span { class: "ov-count", "{source_counts}" }
                    span { class: "ov-label", "Sources ready" }
                }
            }

            div { class: "ov-section-title", "Needs attention" }
            if snap.attention.is_empty() {
                div { class: "page-placeholder", style: "padding: 18px;",
                    div { "Nothing needs attention" }
                }
            } else {
                table { class: "res-table",
                    thead {
                        tr {
                            th { "Kind" }
                            th { "Namespace" }
                            th { "Name" }
                            th { "Message" }
                        }
                    }
                    tbody {
                        {snap.attention.iter().map(|a| {
                            rsx! {
                                tr {
                                    key: "{a.kind}/{a.namespace}/{a.name}",
                                    td { "{a.kind}" }
                                    td { span { class: "dim", "{a.namespace}" } }
                                    td { "{a.name}" }
                                    td { span { class: "dim", "{a.message}" } }
                                }
                            }
                        })}
                    }
                }
            }

            div { class: "ov-section-title", "Recent activity" }
            if snap.activity.is_empty() {
                div { class: "page-placeholder", style: "padding: 18px;",
                    div { "No recent Flux activity" }
                }
            } else {
                table { class: "res-table",
                    thead {
                        tr {
                            th { "Age" }
                            th { "Type" }
                            th { "Object" }
                            th { "Message" }
                        }
                    }
                    tbody {
                        {snap.activity.iter().enumerate().map(|(i, a)| {
                            let dot_cls = if a.warning { "status-dot warning" } else { "status-dot ok" };
                            let type_label = if a.warning { "Warning" } else { "Normal" };
                            rsx! {
                                tr {
                                    key: "{i}",
                                    td { span { class: "dim", "{a.age}" } }
                                    td {
                                        div { class: "cell-status",
                                            span { class: "{dot_cls}" }
                                            span { "{type_label}" }
                                        }
                                    }
                                    td { span { class: "dim mono", "{a.object}" } }
                                    td { span { class: "dim", "{a.message}" } }
                                }
                            }
                        })}
                    }
                }
            }
        }
    }
}
