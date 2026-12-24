//! Cluster-management dialogs (Phase 11): add kubeconfigs by pasting,
//! remove a cluster's context from its kubeconfig file, per-cluster settings
//! (display name) and the icon color picker.

use dioxus::prelude::*;
pub use podscope_core::clusters::RemoveTarget;
use podscope_core::clusters::{initial_color, DEFAULT_COLOR};

use crate::ui::yaml::YamlEditor;

/// Paste a kubeconfig YAML; the app writes it
/// to its own kubeconfigs folder (never merged into the system file) and
/// registers it. `error` shows parse/validation failures inline.
#[component]
pub fn PasteKubeconfigDialog(
    sync_folder: String,
    error: Option<String>,
    on_close: EventHandler<()>,
    on_add: EventHandler<String>,
) -> Element {
    let text = use_signal(String::new);
    let on_add_click = move |_| on_add.call(text.read().clone());

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        div { class: "modal modal-wide",
            div { class: "modal-title", "Paste a kubeconfig" }
            p { class: "modal-text",
                "Podscope saves it as a new file in "
                span { class: "mono", "{sync_folder}" }
                " and does not change your own kubeconfig."
            }
            YamlEditor {
                class: "kubeconfig-paste",
                placeholder: "apiVersion: v1\nkind: Config\n…",
                text,
            }
            if let Some(err) = error {
                div { class: "dialog-error", "{err}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    onclick: move |_| on_close.call(()),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    onclick: on_add_click,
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
    target: RemoveTarget,
    error: Option<String>,
    on_close: EventHandler<()>,
    /// Submit, with the new current context if one was chosen.
    on_remove: EventHandler<Option<String>>,
) -> Element {
    let mut new_current = use_signal(String::new);
    let choose_current = target.can_choose_current();
    let consequence = target.consequence();

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        div { class: "modal",
            div { class: "modal-title", "Remove cluster" }
            p { class: "modal-text",
                "Remove "
                b { "{target.context}" }
                " from "
                span { class: "mono", "{target.source_label}" }
                "? The cluster itself is not changed."
            }
            p { class: "modal-text dialog-warning", "{consequence}" }
            if choose_current {
                label { class: "settings-section",
                    div { class: "settings-label",
                        "It is the file's current context. Use this one instead:"
                    }
                    select {
                        class: "ctx-select",
                        value: "{new_current}",
                        onchange: move |ev: FormEvent| new_current.set(ev.value()),
                        option { value: "", "None" }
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
                    onclick: move |_| on_close.call(()),
                    "Cancel"
                }
                button {
                    class: "btn danger",
                    onclick: move |_| {
                        let chosen = new_current.read().clone();
                        on_remove.call(Some(chosen).filter(|name| !name.is_empty()));
                    },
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
    context: String,
    display_name: Option<String>,
    color: Option<String>,
    on_close: EventHandler<()>,
    on_rename: EventHandler<String>,
    on_color: EventHandler<Option<String>>,
) -> Element {
    let mut name = use_signal(|| display_name.clone().unwrap_or_default());
    let color_val = use_signal(|| initial_color(color.clone()));

    let commit_name = {
        let name = name;
        let on_rename = on_rename;
        move || {
            let v = name.read().trim().to_string();
            on_rename.call(v)
        }
    };
    let on_name_input = move |ev: FormEvent| name.set(ev.value());
    let on_name_blur = move |_| commit_name();
    let on_name_key = {
        move |ev: KeyboardEvent| {
            if ev.key() == Key::Enter {
                commit_name();
            }
        }
    };
    let on_color_change = move |ev: FormEvent| {
        let v = ev.value();
        on_color.call(Some(v))
    };
    let on_color_reset = {
        let mut color_val = color_val;
        move |_| {
            color_val.set(DEFAULT_COLOR.to_string());
            on_color.call(None)
        }
    };

    let title = display_name.clone().unwrap_or_else(|| context.clone());
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        div { class: "modal",
            div { class: "modal-title", "Settings for {title}" }
            div { class: "settings-section",
                div { class: "settings-label", "Display name" }
                input {
                    class: "text-input",
                    placeholder: "{context}",
                    value: "{name}",
                    oninput: on_name_input,
                    onblur: on_name_blur,
                    onkeydown: on_name_key,
                }
                div { class: "settings-hint",
                    "Leave empty to show the context name."
                }
            }
            div { class: "settings-section",
                div { class: "settings-label", "Icon color" }
                div { class: "color-row",
                    input {
                        r#type: "color",
                        value: "{color_val}",
                        onchange: on_color_change,
                    }
                    button {
                        class: "btn",
                        title: "Remove the custom color",
                        onclick: on_color_reset,
                        "Reset"
                    }
                }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn primary",
                    onclick: move |_| on_close.call(()),
                    "Close"
                }
            }
        }
    }
}

/// A small dialog around the native color input.
/// Picks commit immediately; Reset clears the custom color.
#[component]
pub fn IconColorDialog(
    color: Option<String>,
    on_close: EventHandler<()>,
    on_pick: EventHandler<String>,
    on_reset: EventHandler<()>,
) -> Element {
    let color_val = use_signal(|| initial_color(color));
    // Keep the local readout in sync as well — the input's `value` binds to
    // `color_val`, and picking commits without re-initialising the signal.
    let on_change = {
        let mut color_val = color_val;
        move |ev: FormEvent| {
            let v = ev.value();
            color_val.set(v.clone());
            on_pick.call(v);
        }
    };
    let on_reset_click = {
        let mut color_val = color_val;
        move |_| {
            color_val.set(DEFAULT_COLOR.to_string());
            on_reset.call(())
        }
    };

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        div { class: "modal modal-narrow",
            div { class: "modal-title", "Icon color" }
            div { class: "color-row",
                input {
                    r#type: "color",
                    value: "{color_val}",
                    onchange: on_change,
                }
                span { class: "mono", "{color_val}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    onclick: on_reset_click,
                    "Reset"
                }
                button {
                    class: "btn primary",
                    onclick: move |_| on_close.call(()),
                    "Close"
                }
            }
        }
    }
}
