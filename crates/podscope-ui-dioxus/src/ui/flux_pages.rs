//! The Flux section: a dashboard (summary cards, "Needs attention",
//! "Recent activity") and one list page per Flux CRD kind. When the cluster
//! has no Flux CRDs the pages show an explanatory not-installed state
//! (the menu itself is always present).

use dioxus::prelude::*;
use podscope_core::flux_view::{
    attention_banner, cards, event_type, FluxDashboard, FluxStatus, ACTIVITY_COLUMNS,
    ATTENTION_COLUMNS, LOADING, NO_ACTIVITY, NO_ATTENTION, SUBTITLE, TITLE,
};
use podscope_core::integration_table::Source;

use crate::flux::FluxView;
use crate::k8s::ClusterConn;
use crate::part::use_part;
use crate::ui::integration_list::not_installed;

/// Flux overview: summary cards, degraded banner, "Needs attention" and
/// "Recent activity" tables.
#[component]
pub fn FluxDashboardPage(conn: ClusterConn, on_navigate: EventHandler<FluxView>) -> Element {
    let page = use_part(|| FluxDashboard::new(conn), |_, ()| {});
    let state = page.read();
    let snap = match state.status() {
        FluxStatus::Known(snapshot) => snapshot,
        FluxStatus::NotInstalled => {
            return not_installed(TITLE, Source::Flux(FluxView::Dashboard));
        }
        FluxStatus::Failed(error) => {
            return nothing_yet(rsx! { div { class: "dialog-error", "{error}" } });
        }
        FluxStatus::Loading => {
            return nothing_yet(rsx! {
                div { class: "spinner" }
                div { {LOADING} }
            });
        }
    };

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { {TITLE} }
                span { class: "toolbar-meta", {SUBTITLE} }
            }
            if let Some(banner) = attention_banner(snap.attention.len()) {
                div { class: "page-status warn", "{banner}" }
            }
            div { class: "ov-section-title", "Overview" }
            div { class: "ov-cards",
                for card in cards(snap) {
                    button { class: "ov-card", onclick: move |_| on_navigate.call(card.view),
                        span { class: "ov-count", "{card.count}" }
                        span { class: "ov-label", {card.label} }
                    }
                }
            }

            div { class: "ov-section-title", "Needs attention" }
            if snap.attention.is_empty() {
                div { class: "page-placeholder", style: "padding: 18px;",
                    div { {NO_ATTENTION} }
                }
            } else {
                table { class: "res-table",
                    thead {
                        tr {
                            for column in ATTENTION_COLUMNS {
                                th { {column} }
                            }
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
                    div { {NO_ACTIVITY} }
                }
            } else {
                table { class: "res-table",
                    thead {
                        tr {
                            for column in ACTIVITY_COLUMNS {
                                th { {column} }
                            }
                        }
                    }
                    tbody {
                        {snap.activity.iter().enumerate().map(|(i, a)| {
                            let dot_cls = if a.warning { "status-dot warning" } else { "status-dot ok" };
                            let type_label = event_type(a);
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

/// The page while there is no status to show.
fn nothing_yet(content: Element) -> Element {
    rsx! {
        div { class: "page",
            div { class: "page-toolbar", h2 { {TITLE} } }
            div { class: "page-body",
                div { class: "page-placeholder", {content} }
            }
        }
    }
}
