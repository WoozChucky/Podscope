//! The details of one Helm release, in a panel at the side of the table.

use dioxus::prelude::*;

use podscope_core::helm_releases::{HelmMessage as M, HelmReleases, ReleaseDetails, Revision};
use podscope_core::helm_view::{self, HelmTab, ReleaseCommand, ReleaseText};
use podscope_core::k8s::ClusterConn;
use podscope_integrations::helm::{self, Release, ReleaseResource};
use podscope_kube::summary::Field;

use crate::part::{use_part, Part};
use crate::ui::context_menu::{use_menu_ctx, MenuItem};
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_details::tool_buttons;
use crate::ui::object_menu::{Tool, ToolIcon, ToolRun};
use crate::ui::yaml::YamlView;

/// One entry for each text of a release that can be copied.
pub fn copy_items(release: &Release, page: Part<HelmReleases>) -> Vec<MenuItem> {
    let copy = |what: ReleaseText| {
        let release = release.clone();
        let copy = move |()| page.send(M::Copy(release.clone(), what));
        MenuItem::action(what.label(), Callback::new(copy))
    };
    ReleaseText::ALL.map(copy).into()
}

/// The buttons in the header.
fn tools(release: &Release, page: Part<HelmReleases>) -> Vec<Option<Tool>> {
    let tool = |command: ReleaseCommand| {
        let run = match command {
            ReleaseCommand::Copy => ToolRun::Menu(copy_items(release, page)),
            ReleaseCommand::Upgrade | ReleaseCommand::RollBack | ReleaseCommand::Uninstall => {
                let release = release.clone();
                let run = move |()| page.send(M::Run(release.clone(), command));
                ToolRun::Now(Callback::new(run))
            }
        };
        Tool {
            icon: ToolIcon::Named(command.icon()),
            label: command.tool_label().to_string(),
            tip: command.tool_tip().to_string(),
            danger: command.is_danger(),
            run,
        }
    };
    let tools = helm_view::release_tools(helm_view::can_change(release));
    tools.into_iter().map(|command| command.map(tool)).collect()
}

/// Keyed by the release and its revision, so that an upgrade loads it anew.
#[component]
pub fn HelmDetails(conn: ClusterConn, release: Release, page: Part<HelmReleases>) -> Element {
    let menu = use_menu_ctx();
    let details = {
        let release = release.clone();
        use_part(|| ReleaseDetails::new(conn, release), |_, ()| {})
    };
    let state = details.read();
    let (tabs, shown) = state.tabs(page.read().tab);

    rsx! {
        div { class: "drawer-backdrop", onclick: move |_| page.send(M::CloseDetails) }
        crate::ui::resizable_panel::ResizablePanel { kind: crate::settings::PanelKind::Details, class: "drawer".to_string(),
            div { class: "drawer-header",
                div { class: "drawer-title",
                    div { class: "drawer-kind", {helm_view::RELEASE_KIND} }
                    div { class: "drawer-name", "{release.name}" }
                    div { class: "drawer-ns dim", "{release.namespace}" }
                }
                button {
                    class: "drawer-close",
                    title: "Close",
                    onclick: move |_| page.send(M::CloseDetails),
                    "✕"
                }
                {tool_buttons(tools(&release, page), menu)}
            }
            div { class: "drawer-tabs",
                for (this, label) in tabs {
                    button {
                        key: "{label}",
                        class: if this == shown { "drawer-tab active" } else { "drawer-tab" },
                        onclick: move |_| page.send(M::SelectTab(this)),
                        "{label}"
                    }
                }
            }
            div { class: "drawer-body",
                match shown {
                    HelmTab::Summary => rsx! {
                        {summary(&release)}
                        match &state.resources {
                            None => rsx! { LoadingIndicator { message: helm_view::CHECKING_RESOURCES } },
                            Some(Err(e)) => rsx! {
                                div { class: "drawer-tab-error", {helm_view::resources_problem(e)} }
                            },
                            Some(Ok(all)) => rsx! { {resources(&state, all, page)} },
                        }
                    },
                    HelmTab::Values => match &state.values {
                        None => rsx! { LoadingIndicator { message: helm_view::LOADING_VALUES } },
                        Some(Err(e)) => rsx! { div { class: "drawer-tab-error", "{e}" } },
                        Some(Ok(text)) => rsx! { {values(text, page)} },
                    },
                    HelmTab::History => match state.revisions() {
                        None => rsx! { LoadingIndicator { message: helm_view::LOADING_HISTORY } },
                        Some(Err(e)) => rsx! { div { class: "drawer-tab-error", "{e}" } },
                        Some(Ok(revisions)) => rsx! { {history(&revisions)} },
                    },
                    HelmTab::Notes => rsx! {
                        pre { class: "helm-notes mono", {state.notes()} }
                    },
                }
            }
        }
    }
}

fn fields(fields: Vec<Field>) -> Element {
    rsx! {
        dl { class: "sum-fields",
            for Field { label, value, exact, .. } in fields {
                dt { "{label}" }
                dd {
                    if exact.is_empty() {
                        "{value}"
                    } else {
                        span { title: "{exact}", "{value}" }
                    }
                }
            }
        }
    }
}

fn summary(release: &Release) -> Element {
    let tone = helm::status_dot(&release.status);
    rsx! {
        div { class: "sum-state {tone}",
            span { class: "status-dot {tone}" }
            div {
                div { class: "sum-state-text", {helm_view::status_text(&release.status)} }
                if !release.description.is_empty() {
                    div { class: "sum-state-reason", "{release.description}" }
                }
            }
        }
        if !release.can_change() {
            div { class: "sum-state warning",
                span { class: "status-dot warning" }
                div {
                    div { class: "sum-state-text", {helm_view::CANNOT_CHANGE} }
                    div { class: "sum-state-reason",
                        "{helm_view::cannot_change_reason(release)}"
                    }
                }
            }
        }
        div { class: "drawer-section",
            div { class: "drawer-section-title", "Release" }
            {fields(helm_view::release_fields(release))}
        }
    }
}

fn resources(
    details: &ReleaseDetails,
    resources: &[ReleaseResource],
    page: Part<HelmReleases>,
) -> Element {
    let (tone, badge) = helm_view::health_badge(resources);
    rsx! {
        div { class: "drawer-section",
            div { class: "helm-resources-head",
                div { class: "drawer-section-title", {helm_view::resources_title(resources)} }
                if !resources.is_empty() {
                    span { class: "sum-badge {tone}", "{badge}" }
                }
            }
            if resources.is_empty() {
                div { class: "dim", {helm_view::NO_RESOURCES} }
            } else {
                div { class: "sum-table-wrap",
                    table { class: "sum-table",
                        thead {
                            tr {
                                for column in helm_view::RESOURCE_COLUMNS {
                                    th { {column} }
                                }
                            }
                        }
                        tbody {
                            for resource in resources {
                                {resource_row(details, resource, page)}
                            }
                        }
                    }
                }
            }
        }
    }
}

fn resource_row(
    details: &ReleaseDetails,
    resource: &ReleaseResource,
    page: Part<HelmReleases>,
) -> Element {
    let jump = helm_view::resource_jump(resource, &details.conn().discovery);
    let is_elsewhere = helm_view::is_elsewhere(resource, &details.release.namespace);
    let (tone, text, _) = helm_view::health(&resource.health);
    let ReleaseResource {
        api_version,
        kind,
        namespace,
        name,
        ..
    } = resource;
    rsx! {
        tr { key: "{api_version}/{kind}/{namespace}/{name}",
            td {
                match jump {
                    Some(jump) => rsx! {
                        button {
                            class: "sum-link",
                            title: helm_view::open_resource(resource),
                            onclick: move |_| page.send(M::Jump(jump.clone())),
                            "{name}"
                        }
                    },
                    None => rsx! { "{name}" },
                }
                if is_elsewhere { div { class: "dim", {helm_view::elsewhere_text(resource)} } }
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

/// The values that the user gave. They can hold passwords, so they are shown
/// only when asked for.
fn values(text: &str, page: Part<HelmReleases>) -> Element {
    rsx! {
        if text.trim().is_empty() {
            div { class: "drawer-tab-empty", "{helm_view::NO_VALUES}" }
        } else if page.read().values_shown {
            div { class: "drawer-section", YamlView { text: text.trim_end().to_string() } }
        } else {
            div { class: "drawer-tab-empty",
                p { "{helm_view::VALUES_HIDDEN}" }
                button {
                    class: "btn",
                    onclick: move |_| page.send(M::ShowValues),
                    {helm_view::SHOW_VALUES}
                }
            }
        }
    }
}

fn history(revisions: &[Revision]) -> Element {
    rsx! {
        if revisions.is_empty() {
            div { class: "drawer-tab-empty", {helm_view::NO_HISTORY} }
        }
        for revision in revisions {
            {
                let entry = &revision.entry;
                rsx! {
                    div { key: "{entry.revision}", class: "sum-card",
                        div { class: "sum-card-head helm-revision",
                            span { class: "status-dot {helm::status_dot(&entry.status)}" }
                            span { class: "sum-card-title",
                                {revision.title()}
                                if revision.current { span { class: "dim", {helm_view::IS_CURRENT} } }
                            }
                            span { class: "dim", title: "{entry.updated}", {helm::when(&entry.updated)} }
                        }
                        {fields(helm_view::revision_fields(entry))}
                    }
                }
            }
        }
    }
}
