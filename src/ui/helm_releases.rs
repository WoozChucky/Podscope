//! Helm Releases page: lists the Helm releases stored in the cluster (as
//! `owner=helm` secrets) with a details drawer and, when the helm CLI is
//! available, the write operations — create (install), upgrade,
//! rollback and uninstall dialogs plus row context menus.

use std::sync::Arc;
use std::time::Duration;

use dioxus::prelude::*;

use crate::helm::{self, Release};
use crate::helm_cli;
use crate::k8s::ClusterConn;
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuItem};
use crate::ui::helm_details::{HelmDetails, HelmTab, HelmTargets};
use crate::ui::helm_ops::{
    HelmInstallDialog, HelmRollbackDialog, HelmUninstallDialog, HelmUpgradeDialog,
};
use crate::ui::object_menu::Jump;

#[component]
pub fn HelmReleasesPage(
    conn: ClusterConn,
    ns_filter: Vec<String>,
    on_jump: EventHandler<Jump>,
) -> Element {
    let mut releases = use_signal(Vec::<Release>::new);
    let mut error = use_signal(|| None::<String>);
    // True once the first fetch finished. The list payload carries every
    // revision's gzipped history (tens of MB on busy clusters), so the first
    // fetch takes seconds; without this flag the page shows a misleading
    // "no releases" empty state while that request is still in flight.
    let mut loaded = use_signal(|| false);
    // Selected release for the details drawer.
    let mut selected = use_signal(|| None::<Release>);
    // Write-operation dialogs (Phase 12), targeted at one release each.
    let mut show_install = use_signal(|| false);
    let mut upgrade_target = use_signal(|| None::<Release>);
    let mut rollback_target = use_signal(|| None::<Release>);
    let mut uninstall_target = use_signal(|| None::<Release>);
    let mut tab = use_signal(HelmTab::default);
    let targets = HelmTargets {
        upgrade: upgrade_target,
        rollback: rollback_target,
        uninstall: uninstall_target,
        error,
    };

    // Hold the client in a signal so the polling closure captures only a
    // Copy handle (use_future closures must be FnMut).
    let client = use_signal(|| conn.client.clone());

    // Write operations finish out-of-band (helm CLI); nudge the poll loop to
    // re-fetch immediately instead of waiting out the 30s tick.
    //
    // `use_hook` so every render shares ONE Notify: a fresh `Arc::new` per
    // render would leave the poll task waiting on the first Notify while the
    // dialogs (recreated each render) notify the newest one.
    let refresh = use_hook(|| Arc::new(tokio::sync::Notify::new()));
    let refresh_loop = refresh.clone();

    use_future(move || {
        // Clone the notify handle inside the (FnMut) closure body: moving it
        // into the async block would require ownership of the capture.
        let refresh_loop = refresh_loop.clone();
        async move {
            let client = client.read().clone();
            loop {
                match helm::fetch_releases(&client).await {
                    Ok(rs) => {
                        // Keep the drawer in sync; close it if the release went
                        // away (e.g. uninstalled with the helm CLI).
                        let sel = selected.read().clone();
                        if let Some(sel) = sel {
                            match rs.iter().find(|r| {
                                r.name == sel.name && r.storage_namespace == sel.storage_namespace
                            }) {
                                Some(fresh) => selected.set(Some(fresh.clone())),
                                None => selected.set(None),
                            }
                        }
                        releases.set(rs);
                        error.set(None);
                        loaded.set(true);
                    }
                    Err(e) => {
                        error.set(Some(format!("{e:#}")));
                        loaded.set(true);
                    }
                }
                // Releases change rarely and each list carries every revision's
                // stored history, so poll slowly instead of like the resource
                // lists (10s) — unless a write operation asked for a refresh.
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                    _ = refresh_loop.notified() => {}
                }
            }
        }
    });

    let menu = use_menu_ctx();
    let err = error.read().clone();
    let has_err = err.is_some();
    // Namespace scoping is client-side, like the resource lists.
    let visible: Vec<Release> = releases
        .read()
        .iter()
        .filter(|r| ns_filter.is_empty() || ns_filter.iter().any(|n| n == &r.namespace))
        .cloned()
        .collect();
    // The install dialog pre-fills a single selected namespace.
    let install_default_ns = if ns_filter.len() == 1 {
        Some(ns_filter[0].clone())
    } else {
        None
    };
    let selected_value = selected.read().clone();
    let is_loaded = *loaded.read();
    let helm_available = helm_cli::available();
    let show_install_v = *show_install.read();
    let upgrade_v = upgrade_target.read().clone();
    let rollback_v = rollback_target.read().clone();
    let uninstall_v = uninstall_target.read().clone();
    let row_click = Callback::new(move |r: Release| {
        tab.set(HelmTab::Summary);
        selected.set(Some(r));
    });

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "Helm Releases" }
                div { class: "toolbar-spacer" }
                if helm_available {
                    button {
                        class: "btn primary",
                        onclick: move |_| show_install.set(true),
                        "+ Create"
                    }
                } else {
                    span {
                        class: "toolbar-meta helm-cli-missing",
                        title: "Install Helm 3+ or place helm.exe next to the app to enable install, upgrade, rollback and uninstall",
                        "helm CLI not found — write operations disabled"
                    }
                }
                span { class: "toolbar-meta dim", "Releases of Helm 3 and later" }
            }
            if let Some(e) = err {
                div { class: "page-error", "{e}" }
            }
            div { class: "page-body",
                if !is_loaded {
                    // The first fetch pulls every stored revision history and
                    // can take a while on busy clusters; show a spinner rather
                    // than an empty list that looks like "no releases".
                    div { class: "page-placeholder",
                        div { class: "spinner" }
                        div { "Loading Helm releases…" }
                    }
                } else {
                    table { class: "res-table",
                        thead {
                            tr {
                                th { "Namespace" }
                                th { "Name" }
                                th { "Revision" }
                                th { "Status" }
                                th { "Chart" }
                                th { "App Version" }
                                th { "Updated" }
                            }
                        }
                        tbody {
                            {visible.iter().map(|r| {
                                let key = format!("{}/{}", r.storage_namespace, r.name);
                                let is_sel = selected_value
                                    .as_ref()
                                    .map(|s| s.storage_namespace == r.storage_namespace && s.name == r.name)
                                    .unwrap_or(false);
                                let dot = helm::status_dot(&r.status);
                                let status = r.status.clone();
                                let ns = r.namespace.clone();
                                let name = r.name.clone();
                                let chart = format!("{} {}", r.chart, r.chart_version);
                                let app = r.app_version.clone();
                                let updated = helm::when(&r.updated);
                                let updated_at = r.updated.clone();
                                let revision = r.revision;
                                let onclick = {
                                    let r = r.clone();
                                    move |_| row_click.call(r.clone())
                                };
                                let oncontextmenu = {
                                    let r = r.clone();
                                    move |ev: MouseEvent| {
                                        let on_details = {
                                            let r = r.clone();
                                            move |()| row_click.call(r.clone())
                                        };
                                        let mut items =
                                            vec![MenuItem::action("Open Details", Callback::new(on_details))];
                                        // Write ops need the helm CLI.
                                        if helm_cli::available() && r.can_change() {
                                            items.extend([
                                                MenuItem::separator(),
                                                MenuItem::action("Upgrade…", HelmTargets::open(upgrade_target, &r)),
                                                MenuItem::action("Rollback…", HelmTargets::open(rollback_target, &r)),
                                            ]);
                                        }
                                        items.extend([
                                            MenuItem::separator(),
                                            MenuItem::submenu("Copy", targets.copy_items(&r)),
                                        ]);
                                        if helm_cli::available() && r.can_change() {
                                            items.extend([
                                                MenuItem::separator(),
                                                MenuItem::action("Uninstall…", HelmTargets::open(uninstall_target, &r)),
                                            ]);
                                        }
                                        ctx_menu_event(ev, menu, items);
                                    }
                                };
                                rsx! {
                                    tr {
                                        key: "{key}",
                                        class: if is_sel { "selected" } else { "" },
                                        onclick,
                                        oncontextmenu,
                                        td { span { class: "dim", "{ns}" } }
                                        td { "{name}" }
                                        td { "{revision}" }
                                        td {
                                            div { class: "cell-status",
                                                span { class: "status-dot {dot}" }
                                                span { "{status}" }
                                            }
                                        }
                                        td { "{chart}" }
                                        td { "{app}" }
                                        td { span { class: "dim", title: "{updated_at}", "{updated}" } }
                                    }
                                }
                            })}
                        }
                    }
                    if visible.is_empty() && !has_err {
                        div { class: "page-placeholder",
                            div { class: "placeholder-icon", "⎈" }
                            div {
                                {if ns_filter.len() == 1 {
                                    "No Helm releases in this namespace"
                                } else if !ns_filter.is_empty() {
                                    "No Helm releases in the selected namespaces"
                                } else {
                                    "No Helm releases found"
                                }}
                            }
                        }
                    }
                }
            }
            // A keyed list, so that another release or revision loads its own data.
            for r in selected_value {
                HelmDetails {
                    key: "{r.storage_namespace}/{r.name}/{r.revision}/{r.status}",
                    conn: conn.clone(),
                    release: r,
                    tab,
                    targets,
                    on_jump,
                    on_close: move |()| selected.set(None),
                }
            }
        }
        // Write-operation dialogs (Phase 12). Each success nudges the poll
        // loop for an immediate re-fetch.
        if show_install_v {
            HelmInstallDialog {
                conn: conn.clone(),
                default_namespace: install_default_ns,
                on_close: move |_| show_install.set(false),
                on_done: {
                    let refresh = refresh.clone();
                    move |_| {
                        refresh.notify_one();
                    }
                },
            }
        }
        if let Some(r) = upgrade_v {
            HelmUpgradeDialog {
                context: conn.context.clone(),
                release: r,
                on_close: move |_| upgrade_target.set(None),
                on_done: {
                    let refresh = refresh.clone();
                    move |_| {
                        refresh.notify_one();
                    }
                },
            }
        }
        if let Some(r) = rollback_v {
            HelmRollbackDialog {
                context: conn.context.clone(),
                release: r,
                on_close: move |_| rollback_target.set(None),
                on_done: {
                    let refresh = refresh.clone();
                    move |_| {
                        refresh.notify_one();
                    }
                },
            }
        }
        if let Some(r) = uninstall_v {
            HelmUninstallDialog {
                context: conn.context.clone(),
                release: r,
                on_close: move |_| uninstall_target.set(None),
                on_done: {
                    let refresh = refresh.clone();
                    move |_| {
                        refresh.notify_one();
                    }
                },
            }
        }
    }
}
