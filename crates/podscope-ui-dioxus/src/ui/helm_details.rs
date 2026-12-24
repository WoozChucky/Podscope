//! The details of one Helm release, in a panel at the side of the table.

use std::sync::Arc;

use dioxus::prelude::*;

use podscope_core::helm_view::{self, HelmTab, ReleaseCommand, ReleaseText};
use podscope_core::k8s::ClusterConn;

use crate::helm::{self, Release, ReleaseResource};
use crate::helm_cli::{self, HistoryEntry};
use crate::ui::context_menu::{use_menu_ctx, MenuItem};
use crate::ui::icons::IconName;
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_details::tool_buttons;
use crate::ui::object_menu::{self, Jump, Tool, ToolIcon, ToolRun};
use crate::ui::yaml::YamlView;

/// What can be done with a release from its row and from its details.
#[derive(Clone, Copy, PartialEq)]
pub struct HelmTargets {
    pub upgrade: Signal<Option<Release>>,
    pub rollback: Signal<Option<Release>>,
    pub uninstall: Signal<Option<Release>>,
    pub error: Signal<Option<String>>,
}

impl HelmTargets {
    /// Opens a dialog for the release.
    pub fn open(mut dialog: Signal<Option<Release>>, release: &Release) -> Callback {
        let release = release.clone();
        Callback::new(move |()| dialog.set(Some(release.clone())))
    }

    pub fn copy_items(self, release: &Release) -> Vec<MenuItem> {
        let mut error = self.error;
        let copy = |what: ReleaseText| {
            let text = what.of(release);
            let copy = move |()| {
                if let Err(e) = object_menu::copy(text.clone(), false) {
                    error.set(Some(e));
                }
            };
            MenuItem::action(what.label(), Callback::new(copy))
        };
        ReleaseText::ALL.map(copy).into()
    }

    fn tools(self, release: &Release) -> Vec<Option<Tool>> {
        let open = |dialog| ToolRun::Now(Self::open(dialog, release));
        let tool = |command: ReleaseCommand| {
            let (icon, run) = match command {
                ReleaseCommand::Upgrade => (IconName::Upgrade, open(self.upgrade)),
                ReleaseCommand::RollBack => (IconName::RollBack, open(self.rollback)),
                ReleaseCommand::Copy => (IconName::Copy, ToolRun::Menu(self.copy_items(release))),
                ReleaseCommand::Uninstall => (IconName::Delete, open(self.uninstall)),
            };
            Tool {
                icon: ToolIcon::Named(icon),
                label: command.tool_label().to_string(),
                tip: command.tool_tip().to_string(),
                danger: command.is_danger(),
                run,
            }
        };
        let tools = helm_view::release_tools(helm_view::can_change(release));
        tools.into_iter().map(|command| command.map(tool)).collect()
    }
}

/// Keyed by the release and its revision, so that an upgrade loads it anew.
#[component]
pub fn HelmDetails(
    conn: ClusterConn,
    release: Release,
    tab: Signal<HelmTab>,
    targets: HelmTargets,
    on_jump: EventHandler<Jump>,
    on_close: EventHandler<()>,
) -> Element {
    let menu = use_menu_ctx();
    let mut tab = tab;
    let shared = use_hook(|| Arc::new((conn.clone(), release.clone())));

    // Each on its own, so that a slow one does not hold up the others.
    let resources = {
        let shared = shared.clone();
        use_resource(move || {
            let shared = shared.clone();
            async move {
                helm_view::release_resources(&shared.0.client, &shared.1)
                    .await
                    .map_err(|e| format!("{e:#}"))
            }
        })
    };
    let values = {
        let shared = shared.clone();
        use_resource(move || {
            let shared = shared.clone();
            async move {
                let (context, release) = (&shared.0.context, &shared.1);
                helm_view::user_values(context, &release.name, &release.storage_namespace)
                    .await
                    .map_err(|e| format!("{e:#}"))
            }
        })
    };
    let history = {
        let shared = shared.clone();
        use_resource(move || {
            let shared = shared.clone();
            async move {
                let (context, release) = (&shared.0.context, &shared.1);
                helm_cli::history(context, &release.name, &release.storage_namespace)
                    .await
                    .map_err(|e| format!("{e:#}"))
            }
        })
    };
    let notes = use_resource(move || {
        let shared = shared.clone();
        async move {
            let (context, release) = (&shared.0.context, &shared.1);
            helm_cli::release_notes(context, &release.name, &release.storage_namespace)
                .await
                .unwrap_or_default()
        }
    });

    let notes_text = notes.read().clone().unwrap_or_default();
    let notes_text = helm_view::notes_text(&notes_text);
    let tabs = helm_view::release_tabs(helm_cli::available(), notes_text);
    let shown = helm_view::shown_tab(&tabs, tab());

    rsx! {
        div { class: "drawer-backdrop", onclick: move |_| on_close.call(()) }
        crate::ui::resizable_panel::ResizablePanel { kind: crate::settings::PanelKind::Details, class: "drawer".to_string(),
            div { class: "drawer-header",
                div { class: "drawer-title",
                    div { class: "drawer-kind", "Helm Release" }
                    div { class: "drawer-name", "{release.name}" }
                    div { class: "drawer-ns dim", "{release.namespace}" }
                }
                button {
                    class: "drawer-close",
                    title: "Close",
                    onclick: move |_| on_close.call(()),
                    "✕"
                }
                {tool_buttons(targets.tools(&release), menu)}
            }
            div { class: "drawer-tabs",
                for (this, label) in tabs {
                    button {
                        key: "{label}",
                        class: if this == shown { "drawer-tab active" } else { "drawer-tab" },
                        onclick: move |_| tab.set(this),
                        "{label}"
                    }
                }
            }
            div { class: "drawer-body",
                match shown {
                    HelmTab::Summary => rsx! {
                        Summary { release: release.clone() }
                        match &*resources.read() {
                            None => rsx! { LoadingIndicator { message: "Checking the resources…" } },
                            Some(Err(e)) => rsx! {
                                div { class: "drawer-tab-error", "The resources could not be checked: {e}" }
                            },
                            Some(Ok(all)) => rsx! {
                                Resources {
                                    conn: conn.clone(),
                                    namespace: release.namespace.clone(),
                                    resources: all.clone(),
                                    on_jump,
                                }
                            },
                        }
                    },
                    HelmTab::Values => match &*values.read() {
                        None => rsx! { LoadingIndicator { message: "Loading the values…" } },
                        Some(Err(e)) => rsx! { div { class: "drawer-tab-error", "{e}" } },
                        Some(Ok(text)) => rsx! { Values { text: text.clone() } },
                    },
                    HelmTab::History => match &*history.read() {
                        None => rsx! { LoadingIndicator { message: "Loading the history…" } },
                        Some(Err(e)) => rsx! { div { class: "drawer-tab-error", "{e}" } },
                        Some(Ok(entries)) => rsx! { History { entries: entries.clone() } },
                    },
                    HelmTab::Notes => rsx! {
                        pre { class: "helm-notes mono", "{notes_text}" }
                    },
                }
            }
        }
    }
}

#[component]
fn Summary(release: Release) -> Element {
    let tone = helm::status_dot(&release.status);
    let chart = helm_view::chart_text(&release);
    let status = helm_view::status_text(&release.status);
    let updated = helm::when(&release.updated);
    rsx! {
        div { class: "sum-state {tone}",
            span { class: "status-dot {tone}" }
            div {
                div { class: "sum-state-text", "{status}" }
                if !release.description.is_empty() {
                    div { class: "sum-state-reason", "{release.description}" }
                }
            }
        }
        if !release.can_change() {
            div { class: "sum-state warning",
                span { class: "status-dot warning" }
                div {
                    div { class: "sum-state-text", "Helm cannot change this release" }
                    div { class: "sum-state-reason",
                        "{helm_view::cannot_change_reason(&release)}"
                    }
                }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Release" }
            dl { class: "sum-fields",
                dt { "Chart" }
                dd { "{chart}" }
                dt { "App version" }
                dd { "{release.app_version}" }
                dt { "Revision" }
                dd { "{release.revision}" }
                dt { "Updated" }
                dd { span { title: "{release.updated}", "{updated}" } }
            }
        }
    }
}

#[component]
fn Resources(
    conn: ClusterConn,
    /// Of the release. Resources elsewhere say where they are.
    namespace: String,
    resources: Vec<ReleaseResource>,
    on_jump: EventHandler<Jump>,
) -> Element {
    let (tone, badge) = helm_view::health_badge(&resources);
    rsx! {
        div { class: "drawer-section",
            div { class: "helm-resources-head",
                div { class: "drawer-section-title", "Resources ({resources.len()})" }
                if !resources.is_empty() {
                    span { class: "sum-badge {tone}", "{badge}" }
                }
            }
            if resources.is_empty() {
                div { class: "dim", "This release has no resources." }
            } else {
                div { class: "sum-table-wrap",
                    table { class: "sum-table",
                        thead {
                            tr {
                                th { "Name" }
                                th { "Kind" }
                                th { "State" }
                            }
                        }
                        tbody {
                            for resource in resources {
                                {
                                    let can_open = helm_view::can_open(&resource);
                                    let elsewhere = helm_view::is_elsewhere(&resource, &namespace);
                                    let group = helm_view::resource_group(&resource).to_string();
                                    let ReleaseResource { api_version, kind, namespace: own, name, health: state } = resource;
                                    let jump = Jump::to_object(&group, &kind, &own, &name, &conn.discovery)
                                        .filter(|_| can_open);
                                    let (tone, text, _) = helm_view::health(&state);
                                    rsx! {
                                        tr { key: "{api_version}/{kind}/{own}/{name}",
                                            td {
                                                match jump {
                                                    Some(jump) => rsx! {
                                                        button {
                                                            class: "sum-link",
                                                            title: "Open {kind} {name}",
                                                            onclick: move |_| on_jump.call(jump.clone()),
                                                            "{name}"
                                                        }
                                                    },
                                                    None => rsx! { "{name}" },
                                                }
                                                if elsewhere { div { class: "dim", "in {own}" } }
                                            }
                                            td { "{kind}" }
                                            td {
                                                div { class: "cell-status",
                                                    span { class: "status-dot {tone}" }
                                                    span { "{text}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The values that the user gave. They can hold passwords, so they are shown
/// only when asked for.
#[component]
fn Values(text: String) -> Element {
    let mut show = use_signal(|| false);
    rsx! {
        if text.trim().is_empty() {
            div { class: "drawer-tab-empty", "{helm_view::NO_VALUES}" }
        } else if show() {
            div { class: "drawer-section", YamlView { text: text.trim_end().to_string() } }
        } else {
            div { class: "drawer-tab-empty",
                p { "{helm_view::VALUES_HIDDEN}" }
                button { class: "btn", onclick: move |_| show.set(true), "Show values" }
            }
        }
    }
}

#[component]
fn History(entries: Vec<HistoryEntry>) -> Element {
    let current = helm_view::current_revision(&entries);
    rsx! {
        if entries.is_empty() {
            div { class: "drawer-tab-empty", "This release has no history." }
        }
        for entry in entries.into_iter().rev() {
            div { key: "{entry.revision}", class: "sum-card",
                div { class: "sum-card-head helm-revision",
                    span { class: "status-dot {helm::status_dot(&entry.status)}" }
                    span { class: "sum-card-title",
                        "Revision {entry.revision}"
                        if Some(entry.revision) == current { span { class: "dim", " · current" } }
                    }
                    span { class: "dim", title: "{entry.updated}", "{helm::when(&entry.updated)}" }
                }
                dl { class: "sum-fields",
                    dt { "Status" }
                    dd { "{helm_view::status_text(&entry.status)}" }
                    dt { "Chart" }
                    dd { "{entry.chart}" }
                    if !entry.description.is_empty() {
                        dt { "Description" }
                        dd { "{entry.description}" }
                    }
                }
            }
        }
    }
}
