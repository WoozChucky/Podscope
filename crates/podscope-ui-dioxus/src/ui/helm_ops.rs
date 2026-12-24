//! The dialogs that install, upgrade, roll back and uninstall a Helm release,
//! and the one for the chart repositories, drawn from
//! [`podscope_core::helm_forms`].

use dioxus::prelude::*;

use podscope_core::helm_forms::{
    ChartForm, ChartMessage as C, FormRequest, ReposChanged, ReposMessage, Repositories,
    RollbackForm, RollbackMessage, UninstallForm, UninstallMessage,
};
use podscope_core::helm_releases::{HelmMessage, HelmReleases};
use podscope_core::helm_view;
use podscope_core::k8s::ClusterConn;
use podscope_integrations::helm::Release;

use crate::part::{use_part, Part};
use crate::ui::yaml::{YamlEditor, YamlView};

/// Does what a dialog asks of the page.
fn ask(page: Part<HelmReleases>, request: FormRequest) {
    page.send(match request {
        FormRequest::Close => HelmMessage::CloseDialog,
        FormRequest::Done => HelmMessage::Changed,
    });
}

/// What is certain, above the fields of a dialog.
fn facts(facts: impl IntoIterator<Item = (&'static str, String)>) -> Element {
    rsx! {
        for (label, value) in facts {
            div { class: "kv",
                span { class: "k", "{label}" }
                span { class: "v", "{value}" }
            }
        }
    }
}

/// A list to choose from. `nothing` is shown while nothing is chosen.
fn choice(
    options: Vec<(String, String)>,
    chosen: &str,
    nothing: Option<&str>,
    disabled: bool,
    on_pick: impl Fn(String) + 'static,
) -> Element {
    let nothing = nothing.filter(|_| chosen.is_empty());
    rsx! {
        select {
            class: "ctx-select",
            onchange: move |ev: FormEvent| on_pick(ev.value()),
            disabled,
            if let Some(nothing) = nothing {
                option { value: "", selected: true, "{nothing}" }
            }
            for (value, label) in options {
                option {
                    key: "{value}",
                    value: "{value}",
                    selected: value == chosen,
                    "{label}"
                }
            }
        }
    }
}

fn checkbox(
    label: &str,
    checked: bool,
    disabled: bool,
    on_change: impl Fn(bool) + 'static,
) -> Element {
    rsx! {
        div { class: "checkbox-row",
            input {
                r#type: "checkbox",
                checked,
                onchange: move |ev: FormEvent| on_change(ev.checked()),
                disabled,
            }
            span { class: "checkbox-label", "{label}" }
        }
    }
}

fn field(label: &str, input: Element) -> Element {
    rsx! {
        div { class: "helm-field",
            span { class: "settings-label", "{label}" }
            {input}
        }
    }
}

// ------------------------------------------------------- repositories ---

/// "Helm Repositories": list the configured helm repositories, add new ones
/// (name + URL) and refresh their indexes.
#[component]
fn HelmReposDialog(form: Part<ChartForm>) -> Element {
    use ReposMessage as R;
    let dialog = use_part(Repositories::default, move |_, ReposChanged| {
        form.send(C::ReposChanged);
    });
    let close = move |_| form.send(C::ManageRepos(false));
    let state = dialog.read();
    let busy = state.busy;

    rsx! {
        div { class: "modal-backdrop top", onclick: close }
        div { class: "modal top",
            div { class: "modal-title", {helm_view::REPOSITORIES} }
            if state.repos.is_empty() {
                p { class: "modal-text dim", {helm_view::NO_REPOSITORIES} }
            } else {
                div { class: "helm-repo-list",
                    for repo in state.repos.iter().cloned() {
                        div { key: "{repo.name}", class: "helm-repo-row",
                            span { class: "helm-repo-name mono", "{repo.name}" }
                            span { class: "helm-repo-url dim", "{repo.url}" }
                            button {
                                class: "btn small danger",
                                title: helm_view::REMOVE_REPOSITORY,
                                disabled: busy,
                                onclick: move |_| dialog.send(R::Remove(repo.name.clone())),
                                "Remove"
                            }
                        }
                    }
                }
            }
            div { class: "settings-section",
                span { class: "settings-label", {helm_view::ADD_REPOSITORY} }
                div { class: "helm-repo-add",
                    input {
                        class: "text-input",
                        placeholder: helm_view::REPOSITORY_NAME,
                        value: "{state.name}",
                        oninput: move |ev: FormEvent| dialog.send(R::TypeName(ev.value())),
                        disabled: busy,
                    }
                    input {
                        class: "text-input",
                        placeholder: helm_view::REPOSITORY_URL_EXAMPLE,
                        value: "{state.url}",
                        oninput: move |ev: FormEvent| dialog.send(R::TypeUrl(ev.value())),
                        disabled: busy,
                    }
                    button {
                        class: "btn",
                        disabled: busy,
                        onclick: move |_| dialog.send(R::Add),
                        "Add"
                    }
                }
            }
            if let Some(e) = &state.error {
                div { class: "dialog-error", "{e}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    disabled: busy,
                    onclick: move |_| dialog.send(R::UpdateIndexes),
                    {helm_view::UPDATE_INDEXES}
                }
                div { class: "toolbar-spacer" }
                button { class: "btn primary", onclick: close, "Done" }
            }
        }
    }
}

// ------------------------------------------------ install and upgrade ---

#[component]
pub fn HelmInstallDialog(
    conn: ClusterConn,
    namespace: String,
    page: Part<HelmReleases>,
) -> Element {
    let form = use_part(
        || ChartForm::install(conn, namespace),
        move |_, request| ask(page, request),
    );
    rsx! { ChartDialog { form } }
}

#[component]
pub fn HelmUpgradeDialog(conn: ClusterConn, release: Release, page: Part<HelmReleases>) -> Element {
    let form = use_part(
        || ChartForm::upgrade(conn, release),
        move |_, request| ask(page, request),
    );
    rsx! { ChartDialog { form } }
}

/// The form for the chart, its version and its values.
#[component]
fn ChartDialog(form: Part<ChartForm>) -> Element {
    // The editor needs a signal. What is typed goes to the form at once, and
    // values that the form loads come back here.
    let mut values = use_signal(String::new);
    use_effect(move || {
        let form = form.read();
        if *values.peek() != form.request.values {
            values.set(form.request.values.clone());
        }
    });
    let state = form.read();
    let (request, busy) = (&state.request, state.busy);

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| form.send(C::Close) }
        div { class: "modal modal-wide helm-op",
            div { class: "modal-title", {state.title()} }
            {facts(state.facts())}
            if state.needs_repo() {
                p { class: "modal-text",
                    {helm_view::ADD_FIRST_REPOSITORY[0]}
                    button {
                        class: "btn-link",
                        onclick: move |_| form.send(C::ManageRepos(true)),
                        {helm_view::ADD_FIRST_REPOSITORY[1]}
                    }
                    {helm_view::ADD_FIRST_REPOSITORY[2]}
                }
            }
            div { class: "helm-form",
                {pickers(&state, form)}
                if !state.is_upgrade() {
                    {field(helm_view::RELEASE_NAME, rsx! {
                        input {
                            class: "text-input",
                            placeholder: helm_view::RELEASE_NAME_EXAMPLE,
                            value: "{request.release}",
                            oninput: move |ev: FormEvent| form.send(C::TypeRelease(ev.value())),
                            disabled: busy,
                        }
                    })}
                    {field(helm_view::NAMESPACE, namespace_input(&state, form))}
                }
            }
            div { class: "settings-section",
                div { class: "helm-values-head",
                    span { class: "settings-label", {helm_view::VALUES} }
                    button {
                        class: "btn-link",
                        disabled: !state.can_load_chart_values(),
                        onclick: move |_| form.send(C::LoadChartValues),
                        {helm_view::LOAD_CHART_VALUES}
                    }
                }
                YamlEditor {
                    class: "helm-values",
                    placeholder: state.values_placeholder(),
                    text: values,
                    disabled: !state.can_edit_values(),
                    on_input: move |text| form.send(C::TypeValues(text)),
                }
                div { class: "settings-hint", {state.values_hint()} }
            }
            {checkbox(helm_view::WAIT_LABEL, request.wait, busy, move |on| form.send(C::Wait(on)))}
            {checkbox(helm_view::ROLL_BACK_LABEL, request.rollback_on_failure, busy, move |on| {
                form.send(C::RollBackOnFailure(on));
            })}
            if let Some(text) = &state.preview {
                div { class: "settings-section",
                    span { class: "settings-label", {helm_view::PREVIEW_TITLE} }
                    YamlView { class: "helm-preview", text: text.clone() }
                }
            }
            if let Some(e) = &state.error {
                div { class: "dialog-error", "{e}" }
            }
            div { class: "modal-buttons",
                if !state.is_upgrade() {
                    button {
                        class: "btn-link",
                        disabled: busy,
                        onclick: move |_| form.send(C::ManageRepos(true)),
                        {helm_view::MANAGE_REPOSITORIES}
                    }
                }
                div { class: "toolbar-spacer" }
                button {
                    class: "btn",
                    disabled: state.applying,
                    onclick: move |_| form.send(C::Close),
                    "Cancel"
                }
                button {
                    class: "btn",
                    disabled: !state.can_preview(),
                    onclick: move |_| form.send(C::Preview),
                    {state.preview_label()}
                }
                button {
                    class: "btn primary",
                    disabled: !state.can_apply(),
                    onclick: move |_| form.send(C::Apply),
                    {state.apply_label()}
                }
            }
        }
        if state.managing_repos {
            HelmReposDialog { form }
        }
    }
}

/// The repository, the chart in it and its version.
fn pickers(state: &ChartForm, form: Part<ChartForm>) -> Element {
    // An install always has something chosen, if there is something.
    let nothing = state.is_upgrade().then_some(helm_view::SELECT);
    let picker = |label, names: Vec<String>, chosen: &str, message: fn(String) -> C| {
        let is_disabled = state.busy || names.is_empty();
        let options = names.into_iter().map(|name| (name.clone(), name));
        let pick = move |name| form.send(message(name));
        let list = choice(options.collect(), chosen, nothing, is_disabled, pick);
        field(label, list)
    };
    let request = &state.request;
    rsx! {
        {picker(helm_view::REPOSITORY, state.repo_names(), &request.repo, C::PickRepo)}
        {picker(helm_view::CHART, state.chart_names(), &request.chart, C::PickChart)}
        {picker(helm_view::VERSION, state.versions(), &request.version, C::PickVersion)}
    }
}

/// A list if the namespaces are known, or else a field to type one.
fn namespace_input(state: &ChartForm, form: Part<ChartForm>) -> Element {
    let (chosen, busy) = (&state.request.namespace, state.busy);
    if state.namespaces.is_empty() {
        return rsx! {
            input {
                class: "text-input",
                value: "{chosen}",
                oninput: move |ev: FormEvent| form.send(C::PickNamespace(ev.value())),
                disabled: busy,
            }
        };
    }
    let options = state.namespaces.iter();
    let options = options.map(|name| (name.clone(), name.clone())).collect();
    choice(options, chosen, None, busy, move |name| {
        form.send(C::PickNamespace(name));
    })
}

// ----------------------------------------------------------- rollback ---

/// "Helm Rollback": pick a revision from the release's history and roll the
/// release back to it, optionally waiting for readiness.
#[component]
pub fn HelmRollbackDialog(
    conn: ClusterConn,
    release: Release,
    page: Part<HelmReleases>,
) -> Element {
    use RollbackMessage as R;
    let form = use_part(
        || RollbackForm::new(conn, release),
        move |_, request| ask(page, request),
    );
    let state = form.read();
    let busy = state.busy;

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| form.send(R::Close) }
        div { class: "modal helm-op",
            div { class: "modal-title", {state.title()} }
            {facts(state.facts())}
            if state.is_loading() {
                div { class: "modal-text",
                    div { class: "spinner" }
                }
            }
            match state.revisions() {
                None => rsx! {},
                Some(revisions) if revisions.is_empty() => rsx! {
                    p { class: "modal-text dim", {helm_view::NOTHING_TO_ROLL_BACK} }
                },
                Some(revisions) => rsx! {
                    div { class: "settings-section",
                        span { class: "settings-label", {helm_view::REVISION} }
                        {choice(
                            revisions,
                            &state.revision,
                            Some(helm_view::NO_PREVIOUS_REVISION),
                            busy,
                            move |revision| form.send(R::Pick(revision)),
                        )}
                    }
                    {checkbox(helm_view::WAIT_LABEL, state.wait, busy, move |on| form.send(R::Wait(on)))}
                },
            }
            if let Some(e) = &state.error {
                div { class: "dialog-error", "{e}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    disabled: busy,
                    onclick: move |_| form.send(R::Close),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    disabled: !state.can_apply(),
                    onclick: move |_| form.send(R::Apply),
                    {state.apply_label()}
                }
            }
        }
    }
}

// ---------------------------------------------------------- uninstall ---

/// Uninstall confirmation.
#[component]
pub fn HelmUninstallDialog(
    conn: ClusterConn,
    release: Release,
    page: Part<HelmReleases>,
) -> Element {
    use UninstallMessage as U;
    let form = use_part(
        || UninstallForm::new(conn, release),
        move |_, request| ask(page, request),
    );
    let state = form.read();
    let busy = state.busy;
    let [uninstall, from, of, end] = helm_view::UNINSTALL_QUESTION;
    let [name, namespace, cluster] = state.subject();

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| form.send(U::Close) }
        div { class: "modal",
            div { class: "modal-title", {helm_view::UNINSTALL_TITLE} }
            p { class: "modal-text",
                {uninstall}
                b { "{name}" }
                {from}
                b { "{namespace}" }
                {of}
                b { "{cluster}" }
                {end}
            }
            p { class: "modal-text dialog-warning",
                "{helm_view::UNINSTALL_WARNING}"
            }
            if let Some(e) = &state.error {
                div { class: "dialog-error", "{e}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    disabled: busy,
                    onclick: move |_| form.send(U::Close),
                    "Cancel"
                }
                button {
                    class: "btn danger",
                    disabled: busy,
                    onclick: move |_| form.send(U::Apply),
                    {state.apply_label()}
                }
            }
        }
    }
}
