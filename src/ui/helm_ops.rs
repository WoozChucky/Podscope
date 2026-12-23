//! Helm write-operation dialogs (Phase 12): install, upgrade, rollback,
//! uninstall and repository management.
//! Install and upgrade are forms (repository + chart + version pickers, release
//! name, namespace, values YAML, Wait / Roll back checkboxes, dry-run
//! preview), rollback picks a history revision, uninstall is a confirmation.
//!
//! Every operation shells out to the helm CLI ([`crate::helm_cli`]); the
//! read-only release list works without it, these do not.

use std::sync::Arc;

use dioxus::prelude::*;

use crate::helm::{self, Release};
use crate::helm_cli::{self, ChartVersion, HistoryEntry, OpOptions, Repo};
use crate::k8s::{ClusterConn, ContextInfo};
use crate::rows;
use crate::ui::notice::{outcome, run_to_end};
use crate::ui::yaml::{YamlEditor, YamlView};

/// The repository part of a `helm search repo` chart name (`repo/chart`).
fn chart_repo(c: &ChartVersion) -> &str {
    c.name.rsplit_once('/').map(|(r, _)| r).unwrap_or("")
}

/// The chart part of a `helm search repo` chart name (`repo/chart`).
fn chart_name(c: &ChartVersion) -> &str {
    c.name.rsplit_once('/').map(|(_, ch)| ch).unwrap_or(&c.name)
}

/// Clean `helm get values` output for the values editor:
/// - `{}` / `null` / empty → an empty editor (no user-supplied values).
/// - the `USER-SUPPLIED VALUES:` header helm prints above the payload is
///   stripped, so a re-submit round-trips only the YAML itself (keeping the
///   header would merge a junk null-valued key into the release).
pub(crate) fn normalize_user_values(txt: &str) -> String {
    let t = txt.trim();
    if t.is_empty() || t == "{}" || t == "null" {
        return String::new();
    }
    let mut lines = txt.lines();
    if lines.next().map(|l| l.trim()) == Some("USER-SUPPLIED VALUES:") {
        let body: String = lines.collect::<Vec<_>>().join("\n");
        let bt = body.trim();
        if bt.is_empty() || bt == "{}" || bt == "null" {
            return String::new();
        }
        return format!("{body}\n");
    }
    txt.to_string()
}

/// The revision to suggest for a rollback: the one before the current one that
/// was in use.
fn previous_revision(history: &[HistoryEntry]) -> Option<i64> {
    let current = history.iter().map(|e| e.revision).max()?;
    history
        .iter()
        .filter(|e| e.revision < current)
        .filter(|e| matches!(e.status.as_str(), "deployed" | "superseded"))
        .map(|e| e.revision)
        .max()
}

/// Repository, chart and version to offer for an upgrade. The version is left
/// open when the one in use is not in any repository, and everything is when
/// the chart is not: an upgrade must not be to something nobody chose.
fn current_chart(charts: &[ChartVersion], chart: &str, version: &str) -> (String, String, String) {
    let mut same_chart = charts.iter().filter(|c| chart_name(c) == chart);
    if let Some(c) = same_chart.clone().find(|c| c.version == version) {
        return (chart_repo(c).into(), chart.into(), version.into());
    }
    same_chart
        .next()
        .map(|c| (chart_repo(c).into(), chart.into(), String::new()))
        .unwrap_or_default()
}

/// The first chart of a repository and its newest version.
fn first_chart(charts: &[ChartVersion], repo: &str) -> (String, String) {
    charts
        .iter()
        .find(|c| chart_repo(c) == repo)
        .map(|c| (chart_name(c).into(), c.version.clone()))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Repository management
// ---------------------------------------------------------------------------

/// "Helm Repositories": list the configured helm repositories, add new ones
/// (name + URL) and refresh their indexes. `on_changed` lets the parent
/// reload its repository/chart pickers after any mutation.
#[component]
pub fn HelmReposDialog(on_close: EventHandler<()>, on_changed: EventHandler<()>) -> Element {
    let mut repos = use_signal(Vec::<Repo>::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut new_name = use_signal(String::new);
    let mut new_url = use_signal(String::new);

    let on_input_name = move |ev: FormEvent| new_name.set(ev.value());
    let on_input_url = move |ev: FormEvent| new_url.set(ev.value());

    // Initial load.
    use_future(move || async move {
        if let Ok(rs) = helm_cli::repo_list().await {
            repos.set(rs);
        }
    });

    // Re-list after a mutation (deterministic; no reliance on effect timing).
    // These are `Callback`s (Copy) so the row Remove buttons and the Add /
    // Update buttons can each hold their own handle without ownership games.
    let relist = Callback::new(move |()| {
        spawn(async move {
            if let Ok(rs) = helm_cli::repo_list().await {
                repos.set(rs);
            }
        });
    });

    let on_remove = Callback::new(move |name: String| {
        busy.set(true);
        error.set(None);
        spawn(async move {
            let res = helm_cli::repo_remove(&name).await;
            busy.set(false);
            match res {
                Ok(()) => {
                    relist.call(());
                    on_changed.call(());
                }
                Err(e) => error.set(Some(format!("{e:#}"))),
            }
        });
    });

    let on_add = Callback::new(move |()| {
        let name = new_name.read().trim().to_string();
        let url = new_url.read().trim().to_string();
        if name.is_empty() || url.is_empty() {
            error.set(Some("Repository name and URL are both required.".into()));
            return;
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            let res = helm_cli::repo_add(&name, &url).await;
            busy.set(false);
            match res {
                Ok(()) => {
                    new_name.set(String::new());
                    new_url.set(String::new());
                    relist.call(());
                    on_changed.call(());
                }
                Err(e) => error.set(Some(format!("{e:#}"))),
            }
        });
    });

    let on_update = Callback::new(move |()| {
        busy.set(true);
        error.set(None);
        spawn(async move {
            let res = helm_cli::repo_update().await;
            busy.set(false);
            match res {
                Ok(()) => {
                    relist.call(());
                    on_changed.call(());
                }
                Err(e) => error.set(Some(format!("{e:#}"))),
            }
        });
    });

    let repos_v = repos.read().clone();
    let busy_v = *busy.read();
    let err = error.read().clone();

    rsx! {
        div { class: "modal-backdrop top", onclick: move |_| on_close.call(()) }
        div { class: "modal top",
            div { class: "modal-title", "Helm Repositories" }
            if repos_v.is_empty() {
                p { class: "modal-text dim", "No repositories configured yet." }
            } else {
                div { class: "helm-repo-list",
                    {repos_v.iter().map(|r| rsx! {
                        div { key: "{r.name}", class: "helm-repo-row",
                            span { class: "helm-repo-name mono", "{r.name}" }
                            span { class: "helm-repo-url dim", "{r.url}" }
                            button {
                                class: "btn small danger",
                                title: "Remove repository",
                                disabled: busy_v,
                                onclick: {
                                    let name = r.name.clone();
                                    move |_| on_remove.call(name.clone())
                                },
                                "Remove"
                            }
                        }
                    })}
                }
            }
            div { class: "settings-section",
                span { class: "settings-label", "Add repository" }
                div { class: "helm-repo-add",
                    input {
                        class: "text-input",
                        placeholder: "Name",
                        value: "{new_name}",
                        oninput: on_input_name,
                        disabled: busy_v,
                    }
                    input {
                        class: "text-input",
                        placeholder: "https://charts.example.com/stable",
                        value: "{new_url}",
                        oninput: on_input_url,
                        disabled: busy_v,
                    }
                    button {
                        class: "btn",
                        disabled: busy_v,
                        onclick: move |_| on_add.call(()),
                        "Add"
                    }
                }
            }
            if let Some(e) = err {
                div { class: "dialog-error", "{e}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    disabled: busy_v,
                    onclick: move |_| on_update.call(()),
                    "Update indexes"
                }
                div { class: "toolbar-spacer" }
                button {
                    class: "btn primary",
                    onclick: move |_| on_close.call(()),
                    "Done"
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Install
// ---------------------------------------------------------------------------

/// The install form. Repository/chart/version
/// pickers fed by `helm repo list` + `helm search repo`, a values YAML editor
/// (optionally seeded from the chart defaults), Wait / Roll back checkboxes
/// and a dry-run preview. Install runs `helm install` through the CLI.
#[component]
pub fn HelmInstallDialog(
    conn: ClusterConn,
    default_namespace: Option<String>,
    on_close: EventHandler<()>,
    on_done: EventHandler<()>,
) -> Element {
    let mut repos = use_signal(Vec::<Repo>::new);
    let mut charts = use_signal(Vec::<ChartVersion>::new);
    let mut namespaces = use_signal(Vec::<String>::new);
    let mut sel_repo = use_signal(String::new);
    let mut sel_chart = use_signal(String::new);
    let mut sel_version = use_signal(String::new);
    let mut rel = use_signal(String::new);
    let mut ns = use_signal(|| {
        default_namespace
            .clone()
            .unwrap_or_else(|| "default".into())
    });
    let mut values = use_signal(String::new);
    let mut wait = use_signal(|| false);
    let mut rollback = use_signal(|| false);
    let mut busy = use_signal(|| false);
    // True while helm changes the cluster. The outcome is shown here, so the
    // dialog stays open.
    let mut applying = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut preview = use_signal(|| None::<String>);
    let mut show_repos = use_signal(|| false);

    let on_input_rel = move |ev: FormEvent| rel.set(ev.value());

    // Repositories + charts (install needs an index to browse) and the
    // namespace list for the namespace picker.
    let context = use_hook(|| conn.context.clone());
    let cluster = context.name.clone();
    use_future(move || {
        // Clone the client inside the (FnMut) closure body — the async
        // block needs to own it, and moving a capture out is not allowed.
        let client = conn.client.clone();
        async move {
            // No repositories yet is not an error — the dialog offers to add one.
            if let Ok(rs) = helm_cli::repo_list().await {
                let first = rs.first().map(|r| r.name.clone()).unwrap_or_default();
                sel_repo.set(first);
                repos.set(rs);
            }
            if let Ok(cs) = helm_cli::search_charts("").await {
                let (chart, version) = first_chart(&cs, &sel_repo.peek());
                sel_chart.set(chart);
                sel_version.set(version);
                charts.set(cs);
            }
            if let Ok(list) = rows::list_namespaces(&client).await {
                namespaces.set(list);
            }
        }
    });

    // Re-pull repos/charts after the repos dialog mutates anything.
    let reload_charts = Callback::new(move |()| {
        spawn(async move {
            if let Ok(rs) = helm_cli::repo_list().await {
                repos.set(rs);
            }
            if let Ok(cs) = helm_cli::search_charts("").await {
                let first = cs.first().map(|c| {
                    let repo = chart_repo(c).to_string();
                    let (chart, version) = first_chart(&cs, &repo);
                    (repo, chart, version)
                });
                // Keep the selection valid across the reload (check before
                // the list is moved into the signal).
                let cur_repo = sel_repo.read().clone();
                let cur_chart = sel_chart.read().clone();
                let still_there = cs
                    .iter()
                    .any(|c| chart_repo(c) == cur_repo && chart_name(c) == cur_chart);
                charts.set(cs);
                if !still_there {
                    if let Some((r, ch, v)) = first {
                        sel_repo.set(r);
                        sel_chart.set(ch);
                        sel_version.set(v);
                    }
                }
            }
        });
    });

    // Selections, derived for rendering.
    let repos_v = repos.read().clone();
    let charts_v = charts.read().clone();
    let ns_v = namespaces.read().clone();
    let sel_repo_v = sel_repo.read().clone();
    let sel_chart_v = sel_chart.read().clone();
    let sel_version_v = sel_version.read().clone();
    let rel_v = rel.read().clone();
    let ns_sel = ns.read().clone();
    let wait_v = *wait.read();
    let rb_v = *rollback.read();
    let busy_v = *busy.read();
    let err = error.read().clone();
    let preview_v = preview.read().clone();
    let repos_open = *show_repos.read();

    let charts_in_repo: Vec<&ChartVersion> = charts_v
        .iter()
        .filter(|c| chart_repo(c) == sel_repo_v)
        .collect();
    let repo_names: Vec<String> = repos_v.iter().map(|r| r.name.clone()).collect();
    let chart_names: Vec<String> = {
        let mut seen: Vec<String> = Vec::new();
        for c in &charts_in_repo {
            let n = chart_name(c).to_string();
            if !seen.contains(&n) {
                seen.push(n);
            }
        }
        seen
    };
    let versions_of_chart: Vec<String> = charts_in_repo
        .iter()
        .filter(|c| chart_name(c) == sel_chart_v)
        .map(|c| c.version.clone())
        .collect();

    let title = if sel_repo_v.is_empty() || sel_chart_v.is_empty() {
        "Helm Install".to_string()
    } else {
        format!("Helm Install: {}/{}", sel_repo_v, sel_chart_v)
    };

    // Repo picker: keep chart/version consistent when the repo changes.
    let on_repo_change = move |ev: FormEvent| {
        let r = ev.value();
        sel_repo.set(r.clone());
        let (chart, version) = first_chart(&charts.read(), &r);
        sel_chart.set(chart);
        sel_version.set(version);
    };

    // Chart picker: default the version to the first listed one.
    let on_chart_change = move |ev: FormEvent| {
        let ch = ev.value();
        sel_chart.set(ch.clone());
        let repo = sel_repo();
        let v = charts
            .read()
            .iter()
            .find(|c| chart_name(c) == ch && chart_repo(c) == repo)
            .map(|c| c.version.clone())
            .unwrap_or_default();
        sel_version.set(v);
    };

    let on_version_change = move |ev: FormEvent| sel_version.set(ev.value());
    let on_ns_change = move |ev: FormEvent| ns.set(ev.value());
    let on_wait = move |ev: FormEvent| wait.set(ev.checked());
    let on_rollback = move |ev: FormEvent| rollback.set(ev.checked());

    // Seed the values editor with the chart's defaults.
    let on_load_values = Callback::new(move |()| {
        let repo = sel_repo.read().clone();
        let chart = sel_chart.read().clone();
        let version = sel_version.read().clone();
        if repo.is_empty() || chart.is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            let chart_ref = format!("{repo}/{chart}");
            let ver = if version.is_empty() {
                None
            } else {
                Some(version.as_str())
            };
            let res = helm_cli::chart_values(&chart_ref, ver).await;
            busy.set(false);
            match res {
                Ok(v) => values.set(v),
                Err(e) => error.set(Some(format!("{e:#}"))),
            }
        });
    });

    // Shared submit path for Install and Preview (dry run). A `Callback`
    // because both the Install and Preview buttons capture it.
    let submit = Callback::new(move |dry_run: bool| {
        let repo = sel_repo.read().clone();
        let chart = sel_chart.read().clone();
        let version = sel_version.read().clone();
        let release = rel.read().trim().to_string();
        let namespace = ns.read().clone();
        let vals = values.read().clone();
        let wait = *wait.read();
        let rb = *rollback.read();
        if release.is_empty() {
            error.set(Some("A release name is required.".into()));
            return;
        }
        if repo.is_empty() || chart.is_empty() {
            error.set(Some("Pick a chart to install.".into()));
            return;
        }
        busy.set(true);
        applying.set(!dry_run);
        error.set(None);
        preview.set(None);
        let context = context.clone();
        let cluster = context.name.clone();
        let done = format!("Installed {release}");
        let work = async move {
            let chart_ref = format!("{repo}/{chart}");
            let o = OpOptions {
                namespace,
                values: vals,
                wait,
                rollback_on_failure: rb,
            };
            let version = Some(version.as_str()).filter(|v| !v.is_empty());
            helm_cli::install(&context, &release, &chart_ref, version, &o, dry_run).await
        };
        run_to_end(
            &cluster,
            busy,
            work,
            move |result| (!dry_run).then(|| outcome(result, |_| done)),
            move |result| {
                applying.set(false);
                busy.set(false);
                match result {
                    Ok(out) if dry_run => preview.set(Some(out)),
                    Ok(_) => {
                        on_done.call(());
                        on_close.call(());
                    }
                    Err(e) => error.set(Some(format!("{e:#}"))),
                }
            },
        );
    });

    let on_install = move |_| submit.call(false);
    let on_preview = move |_| {
        // Toggle: hide an already-shown preview without re-running.
        if preview.read().is_some() && !*busy.read() {
            preview.set(None);
        } else {
            submit.call(true);
        }
    };

    let can_install = !busy_v && !rel_v.trim().is_empty() && !sel_chart_v.is_empty();
    let preview_btn_label = if preview_v.is_some() {
        "Hide preview"
    } else {
        "Preview"
    };

    rsx! {
        div {
            class: "modal-backdrop",
            onclick: move |_| {
                if !applying() {
                    on_close.call(())
                }
            },
        }
        div { class: "modal modal-wide helm-op",
            div { class: "modal-title", "{title}" }
            div { class: "kv",
                span { class: "k", "Cluster" }
                span { class: "v", "{cluster}" }
            }
            if repos_v.is_empty() {
                p { class: "modal-text",
                    "No helm repositories are configured yet. "
                    button {
                        class: "btn-link",
                        onclick: move |_| show_repos.set(true),
                        "Add a repository"
                    }
                    " to browse charts."
                }
            }
            div { class: "helm-form",
                div { class: "helm-field",
                    span { class: "settings-label", "Repository" }
                    select {
                        class: "ctx-select",
                        onchange: on_repo_change,
                        disabled: busy_v || repos_v.is_empty(),
                        for rn in repo_names.iter() {
                            option {
                                key: "{rn}",
                                value: "{rn}",
                                selected: *rn == sel_repo_v,
                                "{rn}"
                            }
                        }
                    }
                }
                div { class: "helm-field",
                    span { class: "settings-label", "Chart" }
                    select {
                        class: "ctx-select",
                        onchange: on_chart_change,
                        disabled: busy_v || chart_names.is_empty(),
                        for cn in chart_names.iter() {
                            option {
                                key: "{cn}",
                                value: "{cn}",
                                selected: *cn == sel_chart_v,
                                "{cn}"
                            }
                        }
                    }
                }
                div { class: "helm-field",
                    span { class: "settings-label", "Version" }
                    select {
                        class: "ctx-select",
                        onchange: on_version_change,
                        disabled: busy_v || versions_of_chart.is_empty(),
                        for v in versions_of_chart.iter() {
                            option {
                                key: "{v}",
                                value: "{v}",
                                selected: *v == sel_version_v,
                                "{v}"
                            }
                        }
                    }
                }
                div { class: "helm-field",
                    span { class: "settings-label", "Release name" }
                    input {
                        class: "text-input",
                        placeholder: "my-release",
                        value: "{rel_v}",
                        oninput: on_input_rel,
                        disabled: busy_v,
                    }
                }
                div { class: "helm-field",
                    span { class: "settings-label", "Namespace" }
                    if ns_v.is_empty() {
                        input {
                            class: "text-input",
                            value: "{ns_sel}",
                            oninput: move |ev: FormEvent| ns.set(ev.value()),
                            disabled: busy_v,
                        }
                    } else {
                        select {
                            class: "ctx-select",
                            onchange: on_ns_change,
                            disabled: busy_v,
                            for n in ns_v.iter() {
                                option {
                                    key: "{n}",
                                    value: "{n}",
                                    selected: *n == ns_sel,
                                    "{n}"
                                }
                            }
                        }
                    }
                }
            }
            div { class: "settings-section",
                div { class: "helm-values-head",
                    span { class: "settings-label", "Values" }
                    button {
                        class: "btn-link",
                        disabled: busy_v || sel_chart_v.is_empty(),
                        onclick: move |_| on_load_values.call(()),
                        "Load chart values"
                    }
                }
                YamlEditor {
                    class: "helm-values",
                    placeholder: "Chart values as YAML (merged over the chart defaults)…",
                    text: values,
                    disabled: busy_v,
                }
                div { class: "settings-hint", "These override the chart's default values." }
            }
            div { class: "checkbox-row",
                input {
                    r#type: "checkbox",
                    checked: wait_v,
                    onchange: on_wait,
                    disabled: busy_v,
                }
                span { class: "checkbox-label", "Wait for resources to be ready (up to 5 minutes)" }
            }
            div { class: "checkbox-row",
                input {
                    r#type: "checkbox",
                    checked: rb_v,
                    onchange: on_rollback,
                    disabled: busy_v,
                }
                span { class: "checkbox-label", "Roll back if the operation fails" }
            }
            if let Some(pv) = preview_v {
                div { class: "settings-section",
                    span { class: "settings-label", "Preview (dry run)" }
                    YamlView { class: "helm-preview", text: pv }
                }
            }
            if let Some(e) = err {
                div { class: "dialog-error", "{e}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn-link",
                    disabled: busy_v,
                    onclick: move |_| show_repos.set(true),
                    "Manage repositories…"
                }
                div { class: "toolbar-spacer" }
                button {
                    class: "btn",
                    disabled: applying(),
                    onclick: move |_| on_close.call(()),
                    "Cancel"
                }
                button {
                    class: "btn",
                    disabled: busy_v,
                    onclick: on_preview,
                    "{preview_btn_label}"
                }
                button {
                    class: "btn primary",
                    disabled: !can_install,
                    onclick: on_install,
                    if busy_v { "Installing…" } else { "Install" }
                }
            }
        }
        if repos_open {
            HelmReposDialog {
                on_close: move |_| show_repos.set(false),
                on_changed: move |_| reload_charts.call(()),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Upgrade
// ---------------------------------------------------------------------------

/// "Helm Upgrade": same form as install but the release name and namespace
/// are fixed, the chart/version default to the release's current ones and
/// the values editor starts from `helm get values` (user-supplied values).
#[component]
pub fn HelmUpgradeDialog(
    context: Arc<ContextInfo>,
    release: Release,
    on_close: EventHandler<()>,
    on_done: EventHandler<()>,
) -> Element {
    let mut charts = use_signal(Vec::<ChartVersion>::new);
    let mut repos = use_signal(Vec::<Repo>::new);
    let mut sel_repo = use_signal(String::new);
    let mut sel_chart = use_signal(String::new);
    let mut sel_version = use_signal(String::new);
    let mut values = use_signal(String::new);
    // The text replaces the values of the release, so upgrading has to wait
    // until it starts out with them.
    let mut values_known = use_signal(|| false);
    let mut wait = use_signal(|| false);
    let mut rollback = use_signal(|| false);
    let mut busy = use_signal(|| false);
    // True while helm changes the cluster. The outcome is shown here, so the
    // dialog stays open.
    let mut applying = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut preview = use_signal(|| None::<String>);
    let mut show_repos = use_signal(|| false);

    // Current chart/version of the release (for defaulting the pickers).
    let cur_chart = release.chart.clone();
    let cur_version = release.chart_version.clone();

    // Repos + charts, then default the selection to the release's chart.
    {
        // Dedicated clone for the future's closure; `cur_chart` itself is
        // still needed by the title row in the rsx below.
        let cur_chart_vf = cur_chart.clone();
        let cur_version_vf = cur_version.clone();
        use_future(move || {
            // Clone again inside the (FnMut) closure body — the async block
            // needs to own its captures.
            let cur_chart = cur_chart_vf.clone();
            let cur_version = cur_version_vf.clone();
            async move {
                if let Ok(rs) = helm_cli::repo_list().await {
                    repos.set(rs);
                }
                if let Ok(cs) = helm_cli::search_charts("").await {
                    let (repo, chart, version) = current_chart(&cs, &cur_chart, &cur_version);
                    sel_repo.set(repo);
                    sel_chart.set(chart);
                    sel_version.set(version);
                    charts.set(cs);
                }
            }
        });
    }

    // Seed the values editor with the release's user-supplied values.
    {
        let context = context.clone();
        let name = release.name.clone();
        let namespace = release.namespace.clone();
        use_future(move || {
            let context = context.clone();
            let name = name.clone();
            let namespace = namespace.clone();
            async move {
                match helm_cli::release_values(&context, &name, &namespace).await {
                    Ok(v) => {
                        values.set(normalize_user_values(&v));
                        values_known.set(true);
                    }
                    Err(e) => error.set(Some(format!(
                        "The current values could not be read, and an upgrade would lose them: {e:#}"
                    ))),
                }
            }
        });
    }

    let reload_charts = Callback::new(move |()| {
        spawn(async move {
            if let Ok(rs) = helm_cli::repo_list().await {
                repos.set(rs);
            }
            if let Ok(cs) = helm_cli::search_charts("").await {
                charts.set(cs);
            }
        });
    });

    let repos_v = repos.read().clone();
    let charts_v = charts.read().clone();
    let sel_repo_v = sel_repo.read().clone();
    let sel_chart_v = sel_chart.read().clone();
    let sel_version_v = sel_version.read().clone();
    let wait_v = *wait.read();
    let rb_v = *rollback.read();
    let busy_v = *busy.read();
    let err = error.read().clone();
    let preview_v = preview.read().clone();
    let repos_open = *show_repos.read();

    let charts_in_repo: Vec<&ChartVersion> = charts_v
        .iter()
        .filter(|c| chart_repo(c) == sel_repo_v)
        .collect();
    let repo_names: Vec<String> = repos_v.iter().map(|r| r.name.clone()).collect();
    let chart_names: Vec<String> = {
        let mut seen: Vec<String> = Vec::new();
        for c in &charts_in_repo {
            let n = chart_name(c).to_string();
            if !seen.contains(&n) {
                seen.push(n);
            }
        }
        seen
    };
    let versions_of_chart: Vec<String> = charts_in_repo
        .iter()
        .filter(|c| chart_name(c) == sel_chart_v)
        .map(|c| c.version.clone())
        .collect();

    let chart_in_use = cur_chart.clone();
    let version_in_use = cur_version.clone();
    let on_repo_change = move |ev: FormEvent| {
        let r = ev.value();
        sel_repo.set(r.clone());
        // Stay with the chart of the release if this repository has it.
        let charts = charts.read();
        let here: Vec<_> = charts
            .iter()
            .filter(|c| chart_repo(c) == r)
            .cloned()
            .collect();
        let (_, chart, version) = current_chart(&here, &chart_in_use, &version_in_use);
        sel_chart.set(chart);
        sel_version.set(version);
    };

    let on_chart_change = move |ev: FormEvent| {
        let ch = ev.value();
        sel_chart.set(ch.clone());
        let repo = sel_repo();
        let v = charts
            .read()
            .iter()
            .find(|c| chart_name(c) == ch && chart_repo(c) == repo)
            .map(|c| c.version.clone())
            .unwrap_or_default();
        sel_version.set(v);
    };

    let on_version_change = move |ev: FormEvent| sel_version.set(ev.value());
    let on_wait = move |ev: FormEvent| wait.set(ev.checked());
    let on_rollback = move |ev: FormEvent| rollback.set(ev.checked());

    let on_load_values = Callback::new(move |()| {
        let repo = sel_repo.read().clone();
        let chart = sel_chart.read().clone();
        let version = sel_version.read().clone();
        if repo.is_empty() || chart.is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn(async move {
            let chart_ref = format!("{repo}/{chart}");
            let ver = if version.is_empty() {
                None
            } else {
                Some(version.as_str())
            };
            let res = helm_cli::chart_values(&chart_ref, ver).await;
            busy.set(false);
            match res {
                Ok(v) => {
                    values.set(v);
                    values_known.set(true);
                }
                Err(e) => error.set(Some(format!("{e:#}"))),
            }
        });
    });

    let cluster = context.name.clone();
    // Clones of the release identity for the callback; `release` itself is
    // still needed by the rsx title rows.
    let name = release.name.clone();
    let namespace = release.namespace.clone();
    let submit = Callback::new(move |dry_run: bool| {
        let name = name.clone();
        let namespace = namespace.clone();
        let repo = sel_repo.read().clone();
        let chart = sel_chart.read().clone();
        let version = sel_version.read().clone();
        let vals = values.read().clone();
        let wait = *wait.read();
        let rb = *rollback.read();
        if repo.is_empty() || chart.is_empty() || version.is_empty() {
            error.set(Some("Pick a chart and a version to upgrade to.".into()));
            return;
        }
        busy.set(true);
        applying.set(!dry_run);
        error.set(None);
        preview.set(None);
        let context = context.clone();
        let cluster = context.name.clone();
        let done = format!("Upgraded {name}");
        let work = async move {
            let chart_ref = format!("{repo}/{chart}");
            let o = OpOptions {
                namespace,
                values: vals,
                wait,
                rollback_on_failure: rb,
            };
            let version = Some(version.as_str()).filter(|v| !v.is_empty());
            helm_cli::upgrade(&context, &name, &chart_ref, version, &o, dry_run).await
        };
        run_to_end(
            &cluster,
            busy,
            work,
            move |result| (!dry_run).then(|| outcome(result, |_| done)),
            move |result| {
                applying.set(false);
                busy.set(false);
                match result {
                    Ok(out) if dry_run => preview.set(Some(out)),
                    Ok(_) => {
                        on_done.call(());
                        on_close.call(());
                    }
                    Err(e) => error.set(Some(format!("{e:#}"))),
                }
            },
        );
    });

    let on_upgrade = move |_| submit.call(false);
    let on_preview = move |_| {
        // Toggle: hide an already-shown preview without re-running.
        if preview.read().is_some() && !*busy.read() {
            preview.set(None);
        } else {
            submit.call(true);
        }
    };

    let can_upgrade =
        !busy_v && values_known() && !sel_chart_v.is_empty() && !sel_version_v.is_empty();
    let preview_btn_label = if preview_v.is_some() {
        "Hide preview"
    } else {
        "Preview"
    };

    rsx! {
        div {
            class: "modal-backdrop",
            onclick: move |_| {
                if !applying() {
                    on_close.call(())
                }
            },
        }
        div { class: "modal modal-wide helm-op",
            div { class: "modal-title", "Helm Upgrade: {release.name}" }
            div { class: "kv",
                span { class: "k", "Cluster" }
                span { class: "v", "{cluster}" }
            }
            div { class: "kv",
                span { class: "k", "Namespace" }
                span { class: "v", "{release.namespace}" }
            }
            div { class: "kv",
                span { class: "k", "Current chart" }
                span { class: "v", "{cur_chart} {cur_version}" }
            }
            div { class: "helm-form",
                div { class: "helm-field",
                    span { class: "settings-label", "Repository" }
                    select {
                        class: "ctx-select",
                        onchange: on_repo_change,
                        disabled: busy_v || repos_v.is_empty(),
                        if sel_repo_v.is_empty() {
                            option { value: "", selected: true, "Select…" }
                        }
                        for rn in repo_names.iter() {
                            option {
                                key: "{rn}",
                                value: "{rn}",
                                selected: *rn == sel_repo_v,
                                "{rn}"
                            }
                        }
                    }
                }
                div { class: "helm-field",
                    span { class: "settings-label", "Chart" }
                    select {
                        class: "ctx-select",
                        onchange: on_chart_change,
                        disabled: busy_v || chart_names.is_empty(),
                        if sel_chart_v.is_empty() {
                            option { value: "", selected: true, "Select…" }
                        }
                        for cn in chart_names.iter() {
                            option {
                                key: "{cn}",
                                value: "{cn}",
                                selected: *cn == sel_chart_v,
                                "{cn}"
                            }
                        }
                    }
                }
                div { class: "helm-field",
                    span { class: "settings-label", "Version" }
                    select {
                        class: "ctx-select",
                        onchange: on_version_change,
                        disabled: busy_v || versions_of_chart.is_empty(),
                        if sel_version_v.is_empty() {
                            option { value: "", selected: true, "Select…" }
                        }
                        for v in versions_of_chart.iter() {
                            option {
                                key: "{v}",
                                value: "{v}",
                                selected: *v == sel_version_v,
                                "{v}"
                            }
                        }
                    }
                }
            }
            div { class: "settings-section",
                div { class: "helm-values-head",
                    span { class: "settings-label", "Values" }
                    button {
                        class: "btn-link",
                        disabled: busy_v || sel_chart_v.is_empty(),
                        onclick: move |_| on_load_values.call(()),
                        "Load chart values"
                    }
                }
                YamlEditor {
                    class: "helm-values",
                    placeholder: "User-supplied values as YAML…",
                    text: values,
                    disabled: busy_v || !values_known(),
                }
                div { class: "settings-hint", "Replaces the release's user-supplied values." }
            }
            div { class: "checkbox-row",
                input {
                    r#type: "checkbox",
                    checked: wait_v,
                    onchange: on_wait,
                    disabled: busy_v,
                }
                span { class: "checkbox-label", "Wait for resources to be ready (up to 5 minutes)" }
            }
            div { class: "checkbox-row",
                input {
                    r#type: "checkbox",
                    checked: rb_v,
                    onchange: on_rollback,
                    disabled: busy_v,
                }
                span { class: "checkbox-label", "Roll back if the operation fails" }
            }
            if let Some(pv) = preview_v {
                div { class: "settings-section",
                    span { class: "settings-label", "Preview (dry run)" }
                    YamlView { class: "helm-preview", text: pv }
                }
            }
            if let Some(e) = err {
                div { class: "dialog-error", "{e}" }
            }
            div { class: "modal-buttons",
                div { class: "toolbar-spacer" }
                button {
                    class: "btn",
                    disabled: applying(),
                    onclick: move |_| on_close.call(()),
                    "Cancel"
                }
                button {
                    class: "btn",
                    disabled: busy_v || (preview_btn_label == "Preview" && !can_upgrade),
                    onclick: on_preview,
                    "{preview_btn_label}"
                }
                button {
                    class: "btn primary",
                    disabled: !can_upgrade,
                    onclick: on_upgrade,
                    if busy_v { "Upgrading…" } else { "Upgrade" }
                }
            }
        }
        if repos_open {
            HelmReposDialog {
                on_close: move |_| show_repos.set(false),
                on_changed: move |_| reload_charts.call(()),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Rollback
// ---------------------------------------------------------------------------

/// "Helm Rollback": pick a revision from the release's history and roll the
/// release back to it (`helm rollback`), optionally waiting for readiness.
#[component]
pub fn HelmRollbackDialog(
    context: Arc<ContextInfo>,
    release: Release,
    on_close: EventHandler<()>,
    on_done: EventHandler<()>,
) -> Element {
    let mut history = use_signal(|| None::<Vec<HistoryEntry>>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut sel_rev = use_signal(String::new);
    let mut wait = use_signal(|| false);

    let name = release.name.clone();
    let namespace = release.namespace.clone();

    // Load the history and default the picker to the previous revision.
    let mut load = {
        // Dedicated clones for the future; `name`/`namespace` themselves are
        // captured by the rollback callback below.
        let context_vf = context.clone();
        let name_vf = name.clone();
        let namespace_vf = namespace.clone();
        use_future(move || {
            // Clone inside the (FnMut) closure body — the async block owns it.
            let context = context_vf.clone();
            let name = name_vf.clone();
            let namespace = namespace_vf.clone();
            async move {
                match helm_cli::history(&context, &name, &namespace).await {
                    Ok(h) => {
                        if let Some(r) = previous_revision(&h) {
                            if sel_rev.peek().is_empty() {
                                sel_rev.set(r.to_string());
                            }
                        }
                        history.set(Some(h));
                    }
                    Err(e) => error.set(Some(format!("{e:#}"))),
                }
            }
        })
    };

    let on_rev_change = move |ev: FormEvent| sel_rev.set(ev.value());
    let on_wait = move |ev: FormEvent| wait.set(ev.checked());

    let cluster = context.name.clone();
    let on_rollback = Callback::new(move |()| {
        let context = context.clone();
        let rev = sel_rev.read().parse::<i64>().ok();
        let Some(rev) = rev else {
            error.set(Some("Pick a revision to roll back to.".into()));
            return;
        };
        let wait = *wait.read();
        let name = name.clone();
        let namespace = namespace.clone();
        busy.set(true);
        error.set(None);
        let cluster = context.name.clone();
        let done = format!("Rolled {name} back to revision {rev}");
        run_to_end(
            &cluster,
            busy,
            async move { helm_cli::rollback(&context, &name, &namespace, rev, wait).await },
            move |result| Some(outcome(result, |()| done)),
            move |result| {
                busy.set(false);
                match result {
                    Ok(()) => {
                        on_done.call(());
                        on_close.call(());
                    }
                    Err(e) => {
                        error.set(Some(format!("{e:#}")));
                        // Refresh the list so a half-done rollback is visible.
                        load.restart();
                    }
                }
            },
        );
    });

    let hist_v = history.read().clone();
    let current_rev = hist_v.iter().flatten().map(|e| e.revision).max();
    let busy_v = *busy.read();
    let err = error.read().clone();
    let wait_v = *wait.read();
    let sel_rev_v = sel_rev.read().clone();

    rsx! {
        div {
            class: "modal-backdrop",
            onclick: move |_| {
                if !busy_v {
                    on_close.call(())
                }
            },
        }
        div { class: "modal helm-op",
            div { class: "modal-title", "Helm Rollback: {release.name}" }
            div { class: "kv",
                span { class: "k", "Cluster" }
                span { class: "v", "{cluster}" }
            }
            div { class: "kv",
                span { class: "k", "Namespace" }
                span { class: "v", "{release.namespace}" }
            }
            if hist_v.is_none() && err.is_none() {
                div { class: "modal-text",
                    div { class: "spinner" }
                }
            }
            if let Some(h) = &hist_v {
                if h.is_empty() {
                    p { class: "modal-text dim", "The release has no history." }
                } else {
                    div { class: "settings-section",
                        span { class: "settings-label", "Revision" }
                        select {
                            class: "ctx-select",
                            onchange: on_rev_change,
                            disabled: busy_v,
                            if sel_rev_v.is_empty() {
                                option { value: "", selected: true, "No earlier working revision. Choose one…" }
                            }
                            for e in h.iter().rev() {
                                option {
                                    key: "{e.revision}",
                                    value: "{e.revision}",
                                    selected: e.revision.to_string() == sel_rev_v,
                                    if Some(e.revision) == current_rev { "Current: " }
                                    "#{e.revision} · {e.status} · {e.chart} · {helm::when(&e.updated)}"
                                }
                            }
                        }
                    }
                    div { class: "checkbox-row",
                        input {
                            r#type: "checkbox",
                            checked: wait_v,
                            onchange: on_wait,
                            disabled: busy_v,
                        }
                        span { class: "checkbox-label", "Wait for resources to be ready (up to 5 minutes)" }
                    }
                }
            }
            if let Some(e) = err {
                div { class: "dialog-error", "{e}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    disabled: busy_v,
                    onclick: move |_| on_close.call(()),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    disabled: busy_v || sel_rev_v.is_empty(),
                    onclick: move |_| on_rollback.call(()),
                    if busy_v { "Rolling back…" } else { "Rollback" }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Uninstall
// ---------------------------------------------------------------------------

/// Uninstall confirmation.
#[component]
pub fn HelmUninstallDialog(
    context: Arc<ContextInfo>,
    release: Release,
    on_close: EventHandler<()>,
    on_done: EventHandler<()>,
) -> Element {
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);

    // Clones for the callback; `release` itself is still used by the rsx.
    let name = release.name.clone();
    let namespace = release.namespace.clone();

    let cluster = context.name.clone();
    let on_uninstall = Callback::new(move |()| {
        let context = context.clone();
        let name = name.clone();
        let namespace = namespace.clone();
        busy.set(true);
        error.set(None);
        let cluster = context.name.clone();
        let done = format!("Uninstalled {name}");
        run_to_end(
            &cluster,
            busy,
            async move { helm_cli::uninstall(&context, &name, &namespace).await },
            move |result| Some(outcome(result, |()| done)),
            move |result| {
                busy.set(false);
                match result {
                    Ok(()) => {
                        on_done.call(());
                        on_close.call(());
                    }
                    Err(e) => error.set(Some(format!("{e:#}"))),
                }
            },
        );
    });

    let busy_v = *busy.read();
    let err = error.read().clone();

    rsx! {
        div {
            class: "modal-backdrop",
            onclick: move |_| {
                if !busy_v {
                    on_close.call(())
                }
            },
        }
        div { class: "modal",
            div { class: "modal-title", "Uninstall release" }
            p { class: "modal-text",
                "Uninstall "
                b { "{release.name}" }
                " from namespace "
                b { "{release.namespace}" }
                " of cluster "
                b { "{cluster}" }
                "?"
            }
            p { class: "modal-text dialog-warning",
                "Helm deletes the resources this release created, along with its history, so it cannot be rolled back afterwards."
            }
            if let Some(e) = err {
                div { class: "dialog-error", "{e}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    disabled: busy_v,
                    onclick: move |_| on_close.call(()),
                    "Cancel"
                }
                button {
                    class: "btn danger",
                    disabled: busy_v,
                    onclick: move |_| on_uninstall.call(()),
                    if busy_v { "Uninstalling…" } else { "Uninstall" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_offers_only_what_is_installed() {
        let charts = helm_cli::parse_charts(
            r#"[{"name":"a/other","version":"9.0.0"},
                {"name":"a/web","version":"2.0.0"},
                {"name":"b/web","version":"2.0.0"},
                {"name":"b/web","version":"1.0.0"}]"#,
        )
        .unwrap();
        let offer = |chart: &str, version: &str| {
            let (repo, chart, version) = current_chart(&charts, chart, version);
            format!("{repo}/{chart} {version}")
        };
        assert_eq!(offer("web", "1.0.0"), "b/web 1.0.0");
        assert_eq!(offer("web", "0.1.0"), "a/web ");
        assert_eq!(offer("missing", "1.0.0"), "/ ");
    }

    #[test]
    fn a_rollback_goes_to_an_earlier_revision_that_worked() {
        let entry = |revision: i64, status: &str| HistoryEntry {
            revision,
            updated: String::new(),
            status: status.to_string(),
            chart: String::new(),
            app_version: String::new(),
            description: String::new(),
        };
        let suggested = |statuses: &[&str]| {
            let entries = statuses.iter().zip(1..).map(|(s, n)| entry(n, s));
            previous_revision(&entries.collect::<Vec<_>>())
        };
        assert_eq!(
            suggested(&["superseded", "superseded", "deployed"]),
            Some(2)
        );
        assert_eq!(suggested(&["superseded", "failed", "deployed"]), Some(1));
        assert_eq!(suggested(&["deployed", "failed"]), Some(1));
        assert_eq!(suggested(&["failed", "deployed"]), None);
        assert_eq!(suggested(&["deployed"]), None);
        assert_eq!(suggested(&[]), None);
    }

    #[test]
    fn user_values_strips_header() {
        let raw = "USER-SUPPLIED VALUES:\nmessage: hello\n";
        assert_eq!(normalize_user_values(raw), "message: hello\n");
    }

    #[test]
    fn user_values_empty_forms() {
        assert_eq!(normalize_user_values(""), "");
        assert_eq!(normalize_user_values("{}"), "");
        assert_eq!(normalize_user_values("null"), "");
        assert_eq!(normalize_user_values("USER-SUPPLIED VALUES:\n{}\n"), "");
    }

    #[test]
    fn user_values_passthrough_without_header() {
        let raw = "replicaCount: 2\n";
        assert_eq!(normalize_user_values(raw), raw);
    }
}
