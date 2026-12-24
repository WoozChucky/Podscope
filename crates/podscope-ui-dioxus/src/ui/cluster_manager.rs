//! Cluster-management dialogs (Phase 11): add kubeconfigs by pasting,
//! remove a cluster's context from its kubeconfig file, per-cluster settings
//! (display name) and the icon color picker.

use dioxus::prelude::*;
use podscope_core::clusters::{
    paste_folder, settings_title, RemoveTarget, CHOOSE_CURRENT, COLOR_LABEL, NAME_HELP, NAME_LABEL,
    NO_CURRENT, PASTE_HELP, PASTE_PLACEHOLDER, PASTE_TITLE, REMOVE_QUESTION, REMOVE_TITLE,
    RESET_COLOR_TIP,
};
use podscope_core::main_window::{MainWindow, WindowMessage as M};

use crate::part::Part;
use crate::ui::yaml::YamlEditor;

/// Paste a kubeconfig YAML; the app writes it
/// to its own kubeconfigs folder (never merged into the system file) and
/// registers it. `error` shows parse/validation failures inline.
#[component]
pub fn PasteKubeconfigDialog(window: Part<MainWindow>, error: Option<String>) -> Element {
    let text = use_signal(String::new);
    let sync_folder = use_hook(paste_folder);
    let (before, after) = PASTE_HELP;

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| window.send(M::CloseDialog) }
        div { class: "modal modal-wide",
            div { class: "modal-title", {PASTE_TITLE} }
            p { class: "modal-text",
                {before}
                span { class: "mono", "{sync_folder}" }
                {after}
            }
            YamlEditor {
                class: "kubeconfig-paste",
                placeholder: PASTE_PLACEHOLDER,
                text,
            }
            if let Some(err) = error {
                div { class: "dialog-error", "{err}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    onclick: move |_| window.send(M::CloseDialog),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    onclick: move |_| window.send(M::PasteKubeconfig(text.read().clone())),
                    "Add"
                }
            }
        }
    }
}

/// Confirms removing a context, and the cluster and user entries only it
/// uses, from its kubeconfig file. When it is the file's current context, the
/// user can choose which one takes over.
#[component]
pub fn RemoveClusterDialog(
    window: Part<MainWindow>,
    target: RemoveTarget,
    new_current: Option<String>,
    error: Option<String>,
) -> Element {
    let choose_current = target.can_choose_current();
    let consequence = target.consequence();
    let new_current = new_current.unwrap_or_default();
    let (remove, from, unchanged) = REMOVE_QUESTION;

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| window.send(M::CloseDialog) }
        div { class: "modal",
            div { class: "modal-title", {REMOVE_TITLE} }
            p { class: "modal-text",
                {remove}
                b { "{target.context}" }
                {from}
                span { class: "mono", "{target.source_label}" }
                {unchanged}
            }
            p { class: "modal-text dialog-warning", "{consequence}" }
            if choose_current {
                label { class: "settings-section",
                    div { class: "settings-label", {CHOOSE_CURRENT} }
                    select {
                        class: "ctx-select",
                        value: "{new_current}",
                        onchange: move |ev: FormEvent| {
                            let chosen = Some(ev.value()).filter(|name| !name.is_empty());
                            window.send(M::ChooseCurrent(chosen));
                        },
                        option { value: "", {NO_CURRENT} }
                        for name in target.other_contexts.clone() {
                            option { key: "{name}", value: "{name}", "{name}" }
                        }
                    }
                }
            }
            if let Some(err) = error {
                div { class: "dialog-error", "{err}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    onclick: move |_| window.send(M::CloseDialog),
                    "Cancel"
                }
                button {
                    class: "btn danger",
                    onclick: move |_| window.send(M::Remove),
                    "Remove"
                }
            }
        }
    }
}

/// Per-cluster settings: the display name and the icon color. Name commits on
/// blur / Enter (empty resets to the context name); the color commits when
/// the native picker changes.
#[component]
pub fn ClusterSettingsDialog(
    window: Part<MainWindow>,
    context: String,
    /// The name as it is typed.
    name: String,
    /// The name that is saved, or else that of the context.
    shown_name: String,
    color: String,
) -> Element {
    let title = settings_title(&shown_name);
    let (picked, reset) = (context.clone(), context.clone());
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| window.send(M::CloseDialog) }
        div { class: "modal",
            div { class: "modal-title", "{title}" }
            div { class: "settings-section",
                div { class: "settings-label", {NAME_LABEL} }
                input {
                    class: "text-input",
                    placeholder: "{context}",
                    value: "{name}",
                    oninput: move |ev: FormEvent| window.send(M::TypeName(ev.value())),
                    onblur: move |_| window.send(M::SaveName),
                    onkeydown: move |ev: KeyboardEvent| {
                        if ev.key() == Key::Enter {
                            window.send(M::SaveName);
                        }
                    },
                }
                div { class: "settings-hint", {NAME_HELP} }
            }
            div { class: "settings-section",
                div { class: "settings-label", {COLOR_LABEL} }
                div { class: "color-row",
                    input {
                        r#type: "color",
                        value: "{color}",
                        onchange: move |ev: FormEvent| {
                            window.send(M::Color(picked.clone(), Some(ev.value())));
                        },
                    }
                    button {
                        class: "btn",
                        title: RESET_COLOR_TIP,
                        onclick: move |_| window.send(M::Color(reset.clone(), None)),
                        "Reset"
                    }
                }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn primary",
                    onclick: move |_| window.send(M::CloseDialog),
                    "Close"
                }
            }
        }
    }
}

/// A small dialog around the native color input.
/// Picks commit immediately; Reset clears the custom color.
#[component]
pub fn IconColorDialog(window: Part<MainWindow>, context: String, color: String) -> Element {
    let reset = context.clone();
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| window.send(M::CloseDialog) }
        div { class: "modal modal-narrow",
            div { class: "modal-title", {COLOR_LABEL} }
            div { class: "color-row",
                input {
                    r#type: "color",
                    value: "{color}",
                    onchange: move |ev: FormEvent| {
                        window.send(M::Color(context.clone(), Some(ev.value())));
                    },
                }
                span { class: "mono", "{color}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    onclick: move |_| window.send(M::Color(reset.clone(), None)),
                    "Reset"
                }
                button {
                    class: "btn primary",
                    onclick: move |_| window.send(M::CloseDialog),
                    "Close"
                }
            }
        }
    }
}
