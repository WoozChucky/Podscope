//! The Flux section: a dashboard (summary cards, "Needs attention",
//! "Recent activity") and one list page per Flux CRD kind. When the cluster
//! has no Flux CRDs the pages show an explanatory not-installed state
//! (the menu itself is always present).

use std::time::Duration;

use dioxus::prelude::*;
use podscope_core::flux_view::{
    attention_banner, counts_text, event_type, NOT_INSTALLED, NOT_INSTALLED_HINT,
};

use crate::flux::{self, FluxSnapshot, FluxView};
use crate::k8s::ClusterConn;

/// Placeholder shown when the cluster has no Flux CRDs.
pub fn not_installed(title: &str) -> Element {
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{title}" }
            }
            div { class: "page-body",
                div { class: "page-placeholder",
                    div { class: "placeholder-icon", "⧉" }
                    div { {NOT_INSTALLED} }
                    div {
                        class: "dim",
                        style: "margin-top: 8px; max-width: 520px;",
                        {NOT_INSTALLED_HINT}
                    }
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

    let kust_counts = counts_text(&snap.kustomizations);
    let helm_counts = counts_text(&snap.helm_releases);
    let source_counts = counts_text(&snap.sources);

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "Flux" }
                span { class: "toolbar-meta", "GitOps reconciliation status" }
            }
            if let Some(banner) = attention_banner(snap.attention.len()) {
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
