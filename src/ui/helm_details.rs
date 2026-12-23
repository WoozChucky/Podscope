//! The details of one Helm release, in a panel at the side of the table.

use std::sync::Arc;

use dioxus::prelude::*;

use crate::helm::{self, Release, ReleaseResource, ResourceHealth};
use crate::helm_cli::{self, HistoryEntry};
use crate::k8s::ClusterConn;
use crate::ui::context_menu::{use_menu_ctx, MenuItem};
use crate::ui::helm_ops::normalize_user_values;
use crate::ui::icons::IconName;
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_details::tool_buttons;
use crate::ui::object_menu::{self, Jump, Tool, ToolIcon, ToolRun};
use crate::ui::yaml::YamlView;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum HelmTab {
    #[default]
    Summary,
    Values,
    History,
    Notes,
}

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
        let copy = |label: &str, text: String| {
            let copy = move |()| {
                if let Err(e) = object_menu::copy(text.clone(), false) {
                    error.set(Some(e));
                }
            };
            MenuItem::action(label, Callback::new(copy))
        };
        let chart = format!("{} {}", release.chart, release.chart_version);
        vec![
            copy("Name", release.name.clone()),
            copy("Chart and Version", chart),
        ]
    }

    fn tools(self, release: &Release) -> Vec<Option<Tool>> {
        let tool = |icon, label: &str, tip: &str, danger, run| {
            Some(Tool {
                icon: ToolIcon::Named(icon),
                label: label.to_string(),
                tip: tip.to_string(),
                danger,
                run,
            })
        };
        let open = |dialog| ToolRun::Now(Self::open(dialog, release));
        let copy = tool(
            IconName::Copy,
            "Copy",
            "Copy",
            false,
            ToolRun::Menu(self.copy_items(release)),
        );
        if !helm_cli::available() || !release.can_change() {
            return vec![copy];
        }
        vec![
            tool(
                IconName::Upgrade,
                "Upgrade",
                "Upgrade: change the version or the values",
                false,
                open(self.upgrade),
            ),
            tool(
                IconName::RollBack,
                "Roll back",
                "Roll back: return to an earlier revision",
                false,
                open(self.rollback),
            ),
            None,
            copy,
            None,
            tool(
                IconName::Delete,
                "Uninstall",
                "Uninstall: deletes everything in the release",
                true,
                open(self.uninstall),
            ),
        ]
    }
}

/// "pending-upgrade" as "Pending upgrade".
fn status_text(status: &str) -> String {
    let text = status.replace('-', " ");
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => "Unknown".to_string(),
    }
}

/// CSS class, name, and place in the list: what needs attention comes first.
fn health(of: &ResourceHealth) -> (&'static str, &'static str, u8) {
    match of {
        ResourceHealth::Missing => ("error", "Missing", 0),
        ResourceHealth::Failing => ("error", "Failing", 1),
        ResourceHealth::Unknown => ("unknown", "Unknown", 2),
        ResourceHealth::Healthy => ("ok", "Healthy", 3),
    }
}

/// CSS class and text of the badge that sums up the resources.
fn health_badge(resources: &[ReleaseResource]) -> (&'static str, String) {
    let count = |wanted: &[ResourceHealth]| {
        let matching = resources.iter().filter(|r| wanted.contains(&r.health));
        matching.count()
    };
    let bad = count(&[ResourceHealth::Failing, ResourceHealth::Missing]);
    let unknown = count(&[ResourceHealth::Unknown]);
    if bad > 0 {
        ("error", format!("{bad} not healthy"))
    } else if unknown > 0 {
        ("", format!("{unknown} unknown"))
    } else {
        ("ok", "All healthy".to_string())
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
                let mut all = helm::fetch_release_resources(&shared.0.client, &shared.1)
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                all.sort_by_key(|resource| health(&resource.health).2);
                Ok::<_, String>(all)
            }
        })
    };
    let values = {
        let shared = shared.clone();
        use_resource(move || {
            let shared = shared.clone();
            async move {
                let (context, release) = (&shared.0.context, &shared.1);
                helm_cli::release_values(context, &release.name, &release.storage_namespace)
                    .await
                    .map(|text| normalize_user_values(&text))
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
    let notes_text = notes_text.trim();
    // The tab says so already.
    let notes_text = notes_text.strip_prefix("NOTES:").unwrap_or(notes_text);
    let notes_text = notes_text.trim_start_matches(['\r', '\n']);
    let mut tabs = vec![(HelmTab::Summary, "Summary")];
    if helm_cli::available() {
        tabs.push((HelmTab::Values, "Values"));
        tabs.push((HelmTab::History, "History"));
    }
    if !notes_text.is_empty() {
        tabs.push((HelmTab::Notes, "Notes"));
    }
    let shown = tabs.iter().map(|(this, _)| *this).find(|t| *t == tab());
    let shown = shown.unwrap_or_default();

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
    let status = status_text(&release.status);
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
                        "Its records are in namespace {release.storage_namespace} and its resources in {release.namespace}, which Flux can set up but the Helm CLI does not support. Change the HelmRelease that it belongs to instead."
                    }
                }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Release" }
            dl { class: "sum-fields",
                dt { "Chart" }
                dd { "{release.chart} {release.chart_version}" }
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
    let (tone, badge) = health_badge(&resources);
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
                                    let ReleaseResource { api_version, kind, namespace: own, name, health: state } = resource;
                                    let group = api_version.rsplit_once('/').map_or("", |(group, _)| group);
                                    let jump = Jump::to_object(group, &kind, &own, &name, &conn.discovery)
                                        .filter(|_| state != ResourceHealth::Missing);
                                    let (tone, text, _) = health(&state);
                                    let elsewhere = !own.is_empty() && own != namespace;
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
            div { class: "drawer-tab-empty", "No values were set. The defaults of the chart apply." }
        } else if show() {
            div { class: "drawer-section", YamlView { text: text.trim_end().to_string() } }
        } else {
            div { class: "drawer-tab-empty",
                p { "The values are hidden because they can hold passwords." }
                button { class: "btn", onclick: move |_| show.set(true), "Show values" }
            }
        }
    }
}

#[component]
fn History(entries: Vec<HistoryEntry>) -> Element {
    let current = entries.iter().map(|entry| entry.revision).max();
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
                    dd { "{status_text(&entry.status)}" }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_reads_as_text() {
        assert_eq!(status_text("deployed"), "Deployed");
        assert_eq!(status_text("pending-upgrade"), "Pending upgrade");
        assert_eq!(status_text(""), "Unknown");
    }

    #[test]
    fn the_badge_names_the_worst() {
        use ResourceHealth::*;
        let badge = |all: &[ResourceHealth]| {
            let all = all.iter().map(|health| ReleaseResource {
                api_version: "v1".into(),
                kind: "Service".into(),
                namespace: "a".into(),
                name: "b".into(),
                health: *health,
            });
            health_badge(&all.collect::<Vec<_>>()).1
        };
        assert_eq!(badge(&[Healthy, Healthy]), "All healthy");
        assert_eq!(badge(&[Healthy, Unknown]), "1 unknown");
        assert_eq!(badge(&[Missing, Unknown, Failing]), "2 not healthy");
    }
}
