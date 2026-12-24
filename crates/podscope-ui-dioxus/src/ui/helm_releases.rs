//! Helm Releases page: the releases stored in the cluster (as `owner=helm`
//! secrets), drawn from [`podscope_core::helm_releases`], with a details drawer
//! and the dialogs that install, upgrade, roll back and uninstall.

use dioxus::prelude::*;

use podscope_core::helm_releases::{HelmDialog, HelmMessage as M, HelmReleases, HelmRequest};
use podscope_core::helm_view::{self, ReleaseCommand, ReleaseMenuEntry};
use podscope_core::k8s::ClusterConn;
use podscope_integrations::helm::{self, Release};

use crate::app::Page;
use crate::part::{use_part, Part};
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuItem, MenuState};
use crate::ui::helm_details::{copy_items, HelmDetails};
use crate::ui::helm_ops::{
    HelmInstallDialog, HelmRollbackDialog, HelmUninstallDialog, HelmUpgradeDialog,
};
use crate::ui::object_menu::{self, Jump};

#[component]
pub fn HelmReleasesPage(
    conn: ClusterConn,
    ns_filter: Vec<String>,
    on_jump: EventHandler<Jump>,
) -> Element {
    let page = use_part(
        || HelmReleases::new(conn.clone(), ns_filter.clone()),
        move |page, request| match request {
            HelmRequest::Jump(jump) => on_jump.call(jump),
            HelmRequest::Copy(text) => {
                if let Err(e) = object_menu::copy(text, false) {
                    page.send(M::Failed(e));
                }
            }
        },
    );
    use_effect(use_reactive((&ns_filter,), move |(namespaces,)| {
        page.send(M::Namespaces(namespaces));
    }));
    let menu = use_menu_ctx();
    let state = page.read();

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { {Page::HelmReleases.title()} }
                div { class: "toolbar-spacer" }
                if state.has_helm() {
                    button {
                        class: "btn primary",
                        onclick: move |_| page.send(M::Install),
                        {helm_view::CREATE}
                    }
                } else {
                    span {
                        class: "toolbar-meta helm-cli-missing",
                        title: helm_view::HELM_MISSING_HINT,
                        "{helm_view::HELM_MISSING}"
                    }
                }
                span { class: "toolbar-meta dim", {helm_view::VERSIONS_HINT} }
            }
            if let Some(e) = &state.error {
                div { class: "page-error", "{e}" }
            }
            div { class: "page-body",
                if !state.loaded {
                    div { class: "page-placeholder",
                        div { class: "spinner" }
                        div { {helm_view::LOADING_RELEASES} }
                    }
                } else {
                    table { class: "res-table",
                        thead {
                            tr {
                                for column in helm_view::COLUMNS {
                                    th { {column} }
                                }
                            }
                        }
                        tbody {
                            for release in state.shown() {
                                {release_row(release, state.is_selected(release), page, menu)}
                            }
                        }
                    }
                    if let Some(text) = state.empty_text() {
                        div { class: "page-placeholder",
                            div { class: "placeholder-icon", {helm_view::ICON} }
                            div { {text} }
                        }
                    }
                }
            }
            // A keyed list, so that another release or revision loads its own data.
            for release in state.selected.clone() {
                HelmDetails {
                    key: "{helm_view::revision_key(&release)}",
                    conn: conn.clone(),
                    release,
                    page,
                }
            }
        }
        match state.dialog.clone() {
            None => rsx! {},
            Some(HelmDialog::Install(namespace)) => rsx! {
                HelmInstallDialog { conn, namespace, page }
            },
            Some(HelmDialog::Upgrade(release)) => rsx! {
                HelmUpgradeDialog { conn, release, page }
            },
            Some(HelmDialog::RollBack(release)) => rsx! {
                HelmRollbackDialog { conn, release, page }
            },
            Some(HelmDialog::Uninstall(release)) => rsx! {
                HelmUninstallDialog { conn, release, page }
            },
        }
    }
}

fn release_row(
    release: &Release,
    is_selected: bool,
    page: Part<HelmReleases>,
    menu: MenuState,
) -> Element {
    let dot = helm::status_dot(&release.status);
    let (opened, target) = (release.clone(), release.clone());
    rsx! {
        tr {
            key: "{helm_view::release_key(release)}",
            class: if is_selected { "selected" } else { "" },
            onclick: move |_| page.send(M::Open(opened.clone())),
            oncontextmenu: move |ev: MouseEvent| {
                ctx_menu_event(ev, menu, row_menu(&target, page));
            },
            td { span { class: "dim", "{release.namespace}" } }
            td { "{release.name}" }
            td { "{release.revision}" }
            td {
                div { class: "cell-status",
                    span { class: "status-dot {dot}" }
                    span { "{release.status}" }
                }
            }
            td { {helm_view::chart_text(release)} }
            td { "{release.app_version}" }
            td { span { class: "dim", title: "{release.updated}", {helm::when(&release.updated)} } }
        }
    }
}

fn row_menu(release: &Release, page: Part<HelmReleases>) -> Vec<MenuItem> {
    let item = |entry| match entry {
        ReleaseMenuEntry::OpenDetails => {
            let release = release.clone();
            let open = move |()| page.send(M::Open(release.clone()));
            MenuItem::action(helm_view::OPEN_DETAILS, Callback::new(open))
        }
        ReleaseMenuEntry::Separator => MenuItem::separator(),
        ReleaseMenuEntry::Command(ReleaseCommand::Copy) => {
            let label = ReleaseCommand::Copy.menu_label();
            MenuItem::submenu(label, copy_items(release, page))
        }
        ReleaseMenuEntry::Command(command) => {
            let release = release.clone();
            let run = move |()| page.send(M::Run(release.clone(), command));
            MenuItem::action(command.menu_label(), Callback::new(run))
        }
    };
    let entries = helm_view::release_menu(helm_view::can_change(release));
    entries.into_iter().map(item).collect()
}
