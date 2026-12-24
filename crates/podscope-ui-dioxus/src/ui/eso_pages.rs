//! The External Secrets section: a dashboard (figures, what needs attention,
//! stores, operator events, managed Secrets) and list pages for the
//! operator's kinds.

use dioxus::prelude::*;
use podscope_core::eso_view::{
    self, activity_note, attention_note, figure_text, hidden_events_text, managed_secrets_note,
    open_url, shown_events, stores_note, used_by_text, used_text, EsoDashboard, EsoStatus,
    GETTING_STARTED,
};
use podscope_core::integration_table::Source;

use crate::eso::dashboard::{Activity, Attention, Dashboard, Figure, ManagedSecret, StoreRow};
use crate::eso::EsoView;
use crate::k8s::ClusterConn;
use crate::part::use_part;
use crate::ui::integration_list::not_installed;
use crate::ui::loading::LoadingIndicator;
use crate::ui::resource_list::render_cell;

/// Figures by health, what needs attention, the stores and their use, recent
/// operator events and the managed Secrets.
#[component]
pub fn EsoDashboardPage(conn: ClusterConn, on_navigate: EventHandler<EsoView>) -> Element {
    let page = use_part(|| EsoDashboard::new(conn), |_, ()| {});
    let state = page.read();
    let content = match state.status() {
        EsoStatus::NotInstalled => {
            let source = Source::ExternalSecrets(EsoView::Dashboard);
            return not_installed(source.title(), source);
        }
        EsoStatus::NotAllowed => not_allowed(),
        EsoStatus::Unused => nothing_created(),
        EsoStatus::Known(dashboard) => figures_view(dashboard, on_navigate),
        EsoStatus::Failed => rsx! {
            div { class: "page-placeholder", {eso_view::NOT_LOADED} }
        },
        EsoStatus::Loading => rsx! {
            LoadingIndicator { message: eso_view::LOADING }
        },
    };
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { {EsoView::Dashboard.title()} }
                if let Some(text) = state.stale_text() {
                    span { class: "toolbar-meta", role: "status", {text} }
                }
            }
            if let Some(error) = &state.error {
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
                {eso_view::OPEN_GUIDE}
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
                    for column in eso_view::ATTENTION_COLUMNS {
                        th { {column} }
                    }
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
                    for column in eso_view::STORE_COLUMNS {
                        th { {column} }
                    }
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
                    for column in eso_view::EVENT_COLUMNS {
                        th { {column} }
                    }
                }
            }
            tbody {
                for row in shown_events(rows) {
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
                    for column in eso_view::SECRET_COLUMNS {
                        th { {column} }
                    }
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
