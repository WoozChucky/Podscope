//! Cluster overview dashboard: connection info, cluster-wide resource
//! counts (clicking a card opens the matching page) and the cluster
//! issues (Warnings) card — node problems plus the warning events that
//! still matter.

use dioxus::prelude::*;
use podscope_core::overview::{Loaded, Overview, OverviewMessage as M, Warnings};

use crate::app::Page;
use crate::k8s::ClusterConn;
use crate::part::use_part;
use crate::ui::capacity::CapacitySection;
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_menu::Jump;

#[component]
pub fn OverviewPage(
    conn: ClusterConn,
    context: String,
    on_navigate: EventHandler<Page>,
    on_jump: EventHandler<Jump>,
) -> Element {
    let overview = use_part(|| Overview::new(conn, context), |_, ()| {});
    let mut warnings = use_signal(|| None::<std::rc::Rc<MountedData>>);
    use_future(move || async move {
        let minutes = document::eval("return new Date().getTimezoneOffset()").join::<i64>();
        if let Ok(minutes) = minutes.await {
            overview.send(M::UtcOffset(-minutes * 60));
        }
    });
    let state = overview.read();

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "Overview" }
                if let Some(text) = state.stale_text() {
                    span { class: "toolbar-meta", role: "status", "{text}" }
                }
            }
            if let Some(err) = &state.error {
                div { class: "page-error", "{err}" }
            }

            // Status chips: a critical
            // "Warnings" chip with the count while issues exist, otherwise
            // a success "No issues" chip. Hidden until the first snapshot.
            if let Some(count) = state.issue_count() {
                div { class: "ov-chips",
                    if count == 0 {
                        span {
                            class: "chip chip-success",
                            span { class: "chip-label", "No issues" }
                        }
                    } else {
                        button {
                            class: "chip chip-critical",
                            title: "Show the warnings",
                            onclick: move |_| async move {
                                let card = warnings.peek().clone();
                                if let Some(card) = card {
                                    let _ = card.scroll_to(ScrollBehavior::Smooth).await;
                                }
                            },
                            span { class: "chip-label", "Warnings" }
                            span { class: "chip-value", "{count}" }
                        }
                    }
                }
            }

            div { class: "page-body",
                if let Some(view) = state.capacity() {
                    CapacitySection {
                        view: view.clone(),
                        send: move |message| overview.send(M::Capacity(message)),
                    }
                }
                div { class: "overview-grid",
                    div { class: "overview-card",
                        h3 { "Cluster" }
                        {facts(state.cluster())}
                    }
                    div { class: "overview-card",
                        h3 { "Pods" }
                        {loaded(state.pods(), facts)}
                    }
                    div { class: "overview-card",
                        h3 { "Nodes" }
                        {loaded(state.nodes(), facts)}
                    }
                }

                div { class: "ov-section-title", "Resources" }
                {loaded(state.counts(), |_| rsx! {})}
                div { class: "ov-cards",
                    if let Loaded::Known(counts) = state.counts() {
                        for (page, count) in counts.iter().cloned() {
                            {
                                let title = page.title();
                                rsx! {
                                    button {
                                        key: "{title}",
                                        class: "ov-card",
                                        title: "Open {title}",
                                        onclick: move |_| on_navigate.call(page.clone()),
                                        span { class: "ov-count", "{count}" }
                                        span { class: "ov-label", "{title}" }
                                    }
                                }
                            }
                        }
                    }
                }

                // The Warnings card: the
                // cluster's current issues with Message/Object/Type/Age
                // columns; clicking a row opens the involved object.
                div {
                    class: "ov-section-title",
                    onmounted: move |ev| warnings.set(Some(ev.data())),
                    "Warnings"
                    if let Some(count) = state.issue_count().filter(|count| *count > 0) {
                        span { class: "ov-warn-badge", "{count}" }
                    }
                }
                div { class: "ov-warnings",
                    match state.warnings() {
                        Warnings::Unknown(text) => rsx! {
                            div { class: "ov-warn-empty", "{text}" }
                        },
                        Warnings::Loading(text) => rsx! {
                            LoadingIndicator { message: text.to_string() }
                        },
                        Warnings::Failed(text, hint) => rsx! {
                            div { class: "ov-warn-empty",
                                div { class: "ov-warn-state err", "{text}" }
                                div { class: "ov-warn-state-hint", "{hint}" }
                            }
                        },
                        Warnings::None(text, hint) => rsx! {
                            div { class: "ov-warn-empty",
                                div { class: "ov-warn-state ok", "{text}" }
                                div { class: "ov-warn-state-hint", "{hint}" }
                            }
                        },
                        Warnings::Some(issues) => rsx! {
                            table { class: "ev-table ov-issues",
                                thead {
                                    tr {
                                        th { class: "wi-msg", "Message" }
                                        th { class: "wi-obj", "Object" }
                                        th { class: "wi-type", "Type" }
                                        th { class: "wi-age", "Age" }
                                    }
                                }
                                tbody {
                                    for issue in issues {
                                        {
                                            let jump = issue.jump;
                                            rsx! {
                                                tr {
                                                    key: "{issue.key}",
                                                    class: if jump.is_some() { "clickable" },
                                                    title: "{issue.hint}",
                                                    onclick: move |_| {
                                                        if let Some(jump) = jump.clone() {
                                                            on_jump.call(jump);
                                                        }
                                                    },
                                                    td { class: "wi-msg", "{issue.message}" }
                                                    td { class: "wi-obj", "{issue.object}" }
                                                    td { class: "wi-type", "{issue.kind}" }
                                                    td { class: "wi-age", "{issue.age}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                    }
                }
            }
        }
    }
}

fn facts(facts: Vec<(&'static str, String)>) -> Element {
    rsx! {
        for (label, value) in facts {
            div { class: "kv",
                span { class: "k", "{label}" }
                span { class: "v", "{value}" }
            }
        }
    }
}

/// Draws what is known, or says why it is not there.
fn loaded<T>(value: Loaded<T>, draw: impl FnOnce(T) -> Element) -> Element {
    match value {
        Loaded::Known(value) => draw(value),
        Loaded::Loading(text) => rsx! {
            LoadingIndicator { message: text.to_string() }
        },
        Loaded::Unknown(text) => rsx! {
            div { class: "dim", "{text}" }
        },
    }
}
