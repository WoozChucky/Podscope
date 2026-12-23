//! Cluster-management dialogs (Phase 11): add kubeconfigs by pasting,
//! remove a cluster's context from its kubeconfig file, per-cluster settings
//! (display name) and the icon color picker.

use dioxus::prelude::*;

use crate::ui::yaml::YamlEditor;

/// Default swatch shown by the color inputs when no color is set.
pub const DEFAULT_COLOR: &str = "#7aa2f7";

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

/// Everything the remove dialog needs about one context (plain data, so the
/// component stays PartialEq-friendly).
#[derive(Clone, PartialEq)]
pub struct RemoveTarget {
    pub context: String,
    /// Human-readable kubeconfig file path shown in the question.
    pub source_label: String,
    /// True when the context lives in the app's own kubeconfigs folder
    /// (pasted kubeconfigs).
    pub internal: bool,
    /// True when this context is the `current-context` of its file.
    pub is_current: bool,
    /// All other context names (the "new current context" dropdown options).
    pub other_contexts: Vec<String>,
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
    let choose_current = target.is_current && !target.other_contexts.is_empty();
    let consequence = if target.internal {
        "This context came from a kubeconfig pasted into Podscope. To use it again, paste it again."
    } else {
        "Other tools that read this file, such as kubectl, will no longer have this context."
    };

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
    let color_val = use_signal(|| {
        color
            .clone()
            .filter(|c| is_hex_color(c))
            .unwrap_or_else(|| DEFAULT_COLOR.to_string())
    });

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
    let color_val = use_signal(|| {
        color
            .filter(|c| is_hex_color(c))
            .unwrap_or_else(|| DEFAULT_COLOR.to_string())
    });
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

/// True when the string is a `#rrggbb` hex color (what `<input type=color>`
/// produces and what we persist).
fn is_hex_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_color_validation() {
        assert!(is_hex_color("#7aa2f7"));
        assert!(is_hex_color("#000000"));
        assert!(!is_hex_color("7aa2f7"));
        assert!(!is_hex_color("#7aa2f"));
        assert!(!is_hex_color("#7aa2f77"));
        assert!(!is_hex_color("#ggaaff"));
        assert!(!is_hex_color(""));
    }
}
