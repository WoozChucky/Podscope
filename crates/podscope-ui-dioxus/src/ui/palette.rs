//! Command palette / hotbar (Ctrl+`): fuzzy-ish search over navigation
//! pages and cluster tabs, with keyboard navigation.

use std::collections::HashMap;

use dioxus::prelude::*;
use keyboard_types::Key;
pub use podscope_core::palette::{
    all_items, built_in_shortcut, item_key, missing_label, page_key, BuiltInShortcut, Item,
    ItemKind,
};
use podscope_core::palette::{filter_items, shortcut_from_key};

use crate::app::Page;
use crate::discovery::NavEntry;
use crate::settings::Theme;

/// The shortcut a key press stands for, as the settings keep it.
pub fn shortcut_from_event(ev: &KeyboardEvent) -> Option<String> {
    shortcut_from_key(ev.key(), ev.modifiers())
}

/// The modal. Mounted only while open; `on_run` receives the chosen item.
#[component]
pub fn CommandPalette(
    contexts: Vec<String>,
    /// Discovery-driven kinds (CRDs included) to offer as generic pages.
    discovery: Vec<NavEntry>,
    theme: Theme,
    pinned_page_ids: Vec<String>,
    shortcuts: HashMap<String, String>,
    hotbar_dragged: Signal<Option<Page>>,
    on_toggle_pin: EventHandler<String>,
    on_set_shortcut: EventHandler<(String, Option<String>)>,
    on_run: EventHandler<Item>,
    on_close: EventHandler<()>,
) -> Element {
    let mut query = use_signal(String::new);
    let mut sel = use_signal(|| 0usize);
    let mut shortcut_edit = use_signal(|| None::<(String, String)>);
    let mut shortcut_value = use_signal(String::new);

    let q = query.read().clone();
    let items = filter_items(&all_items(&contexts, &discovery, theme), &q);
    let sel_idx = sel.read().clamp(0, items.len().saturating_sub(1));

    let on_input = {
        move |ev: FormEvent| {
            query.set(ev.value());
            sel.set(0);
        }
    };
    let on_key = {
        let items_len = items.len();
        move |ev: KeyboardEvent| {
            use keyboard_types::Key;
            match ev.key() {
                Key::Escape => {
                    ev.prevent_default();
                    on_close.call(());
                }
                Key::ArrowDown => {
                    ev.prevent_default();
                    let cur = *sel.read();
                    sel.set((cur + 1).min(items_len.saturating_sub(1)));
                }
                Key::ArrowUp => {
                    ev.prevent_default();
                    let cur = *sel.read();
                    sel.set(cur.saturating_sub(1));
                }
                Key::Enter => {
                    ev.prevent_default();
                    let cur = *sel.read();
                    if let Some(item) =
                        filter_items(&all_items(&contexts, &discovery, theme), &query.read())
                            .into_iter()
                            .nth(cur)
                    {
                        on_run.call(item);
                    }
                }
                _ => {}
            }
        }
    };
    let backdrop = move |_| on_close.call(());
    let close_shortcut_editor = move |_| shortcut_edit.set(None);
    let save_shortcut = move |_| {
        if let Some((key, _)) = shortcut_edit.read().clone() {
            let value = shortcut_value.read().trim().to_string();
            if !value.is_empty() {
                on_set_shortcut.call((key, Some(value)));
            }
        }
        shortcut_edit.set(None);
    };
    let remove_shortcut = move |_| {
        if let Some((key, _)) = shortcut_edit.read().clone() {
            on_set_shortcut.call((key, None));
        }
        shortcut_edit.set(None);
    };

    rsx! {
        div {
            class: if hotbar_dragged.read().is_some() {
                "modal-backdrop palette-backdrop hotbar-dragging"
            } else {
                "modal-backdrop palette-backdrop"
            },
            onclick: backdrop,
        }
        div { class: "palette",
            input {
                class: "palette-input",
                placeholder: "Search pages and clusters…",
                value: "{q}",
                autofocus: true,
                oninput: on_input,
                onkeydown: on_key,
            }
            div { class: "palette-results",
                if items.is_empty() {
                    div { class: "palette-empty dim", "No matches" }
                }
                for (i, item) in items.iter().enumerate() {
                    {
                        let selected_cls = if i == sel_idx { "selected" } else { "" };
                        let icon = item.icon;
                        let label = item.label.clone();
                        let page_target = match &item.kind {
                            ItemKind::Page(page) => Some(page.clone()),
                            _ => None,
                        };
                        let page_pin = page_target.as_ref().map(page_key);
                        let command_id = item_key(&item.kind);
                        let assigned_shortcut = shortcuts.get(&command_id).cloned();
                        let pinned = page_pin
                            .as_ref()
                            .is_some_and(|key| pinned_page_ids.contains(key));
                        let onclick = {
                            let item = item.clone();
                            move |_| on_run.call(item.clone())
                        };
                        let onmouseenter = {
                            move |_| sel.set(i)
                        };
                        rsx! {
                            div {
                                key: "{item.kind:?}-{label}",
                                class: "palette-item {selected_cls}",
                                draggable: page_target.is_some(),
                                onclick,
                                onmouseenter,
                                ondragstart: {
                                    let target = page_target.clone();
                                    let mut dragged = hotbar_dragged;
                                    move |_: DragEvent| {
                                        if let Some(page) = &target {
                                            dragged.set(Some(page.clone()));
                                        }
                                    }
                                },
                                ondragend: {
                                    let mut dragged = hotbar_dragged;
                                    move |_| dragged.set(None)
                                },
                                span { class: "palette-icon", "{icon}" }
                                span { class: "palette-label", "{label}" }
                                if let Some(page_pin) = page_pin {
                                    button {
                                        class: if pinned { "palette-pin pinned" } else { "palette-pin" },
                                        title: if pinned { "Remove from hotbar" } else { "Add to hotbar" },
                                        onclick: move |ev: MouseEvent| {
                                            ev.stop_propagation();
                                            on_toggle_pin.call(page_pin.clone());
                                        },
                                        if pinned { "★" } else { "☆" }
                                    }
                                }
                                button {
                                    class: if assigned_shortcut.is_some() {
                                        "palette-shortcut assigned"
                                    } else {
                                        "palette-shortcut"
                                    },
                                    title: if let Some(shortcut) = assigned_shortcut.as_ref() {
                                        format!("Change shortcut ({shortcut})")
                                    } else {
                                        "Add keyboard shortcut".to_string()
                                    },
                                    onclick: {
                                        let command_id = command_id.clone();
                                        let label = label.clone();
                                        let shortcut = assigned_shortcut.clone();
                                        move |ev: MouseEvent| {
                                            ev.stop_propagation();
                                            shortcut_value.set(shortcut.clone().unwrap_or_default());
                                            shortcut_edit.set(Some((command_id.clone(), label.clone())));
                                        }
                                    },
                                    if let Some(shortcut) = assigned_shortcut.as_ref() {
                                        kbd { "{shortcut}" }
                                    } else {
                                        "⌨"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "palette-hint dim",
                span { kbd { "↑↓" } " navigate " }
                span { kbd { "Enter" } " run " }
                span { kbd { "Esc" } " close" }
            }
        }
        if let Some((command_id, command_label)) = shortcut_edit() {
            div { class: "modal-backdrop palette-shortcut-backdrop", onclick: close_shortcut_editor }
            div { class: "modal palette-shortcut-modal",
                div { class: "modal-title", "Keyboard shortcut — {command_label}" }
                div { class: "modal-text", "Press a shortcut using Ctrl, Alt, or Meta. It will run this command while Podscope is focused. Ctrl+` and Ctrl+Shift+P are reserved." }
                input {
                    class: "shortcut-capture",
                    value: "{shortcut_value()}",
                    placeholder: "Press shortcut…",
                    readonly: true,
                    autofocus: true,
                    onkeydown: move |ev: KeyboardEvent| {
                        if let Some(shortcut) = shortcut_from_event(&ev) {
                            ev.prevent_default();
                            ev.stop_propagation();
                            shortcut_value.set(shortcut);
                        } else if ev.key() == Key::Escape {
                            ev.prevent_default();
                            shortcut_edit.set(None);
                        }
                    },
                }
                div { class: "modal-buttons",
                    if shortcuts.contains_key(&command_id) {
                        button { class: "btn danger", onclick: remove_shortcut, "Remove" }
                    }
                    button { class: "btn", onclick: close_shortcut_editor, "Cancel" }
                    button {
                        class: "btn primary",
                        disabled: shortcut_value().is_empty(),
                        onclick: save_shortcut,
                        "Save shortcut"
                    }
                }
            }
        }
    }
}
