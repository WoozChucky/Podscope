//! Command palette / hotbar (Ctrl+`): fuzzy-ish search over navigation
//! pages and cluster tabs, with keyboard navigation.

use dioxus::prelude::*;
use keyboard_types::Key;
use podscope_core::main_window::{MainWindow, WindowMessage};
use podscope_core::palette::{
    shortcut_from_key, PaletteMessage as P, ShortcutEdit, KEYS, NO_MATCHES, PLACEHOLDER,
    SHORTCUT_HELP, SHORTCUT_PLACEHOLDER,
};

use crate::app::Page;
use crate::part::Part;
use crate::ui::focus;
use crate::ui::icons::Symbol;

/// The modal. Mounted only while the palette is open.
#[component]
pub fn CommandPalette(window: Part<MainWindow>, hotbar_dragged: Signal<Option<Page>>) -> Element {
    let send = move |message| window.send(WindowMessage::InPalette(message));
    let close = move || window.send(WindowMessage::Palette(false));
    let main = window.read();
    let Some(palette) = main.palette.clone() else {
        return rsx! {};
    };
    let rows = main.palette_rows();

    let on_key = move |ev: KeyboardEvent| {
        let message = match ev.key() {
            Key::Escape => {
                ev.prevent_default();
                close();
                return;
            }
            Key::ArrowDown => P::SelectNext,
            Key::ArrowUp => P::SelectPrevious,
            Key::Enter => P::RunSelected,
            _ => return,
        };
        ev.prevent_default();
        send(message);
    };

    rsx! {
        div {
            class: if hotbar_dragged.read().is_some() {
                "modal-backdrop palette-backdrop hotbar-dragging"
            } else {
                "modal-backdrop palette-backdrop"
            },
            onclick: move |_| close(),
        }
        div { class: "palette",
            input {
                class: "palette-input",
                placeholder: PLACEHOLDER,
                value: "{palette.query}",
                onmounted: focus,
                oninput: move |ev: FormEvent| send(P::Search(ev.value())),
                onkeydown: on_key,
            }
            div { class: "palette-results",
                if rows.is_empty() {
                    div { class: "palette-empty dim", {NO_MATCHES} }
                }
                for (i, row) in rows.into_iter().enumerate() {
                    {
                        let selected_cls = if row.is_selected { "selected" } else { "" };
                        let shortcut_tip = row.shortcut_tip();
                        let pin_tip = row.pin_tip();
                        let item = row.item;
                        let page_pin = row.page.as_ref().map(podscope_core::palette::page_key);
                        let page_target = row.page;
                        let kind = item.kind.clone();
                        rsx! {
                            div {
                                key: "{item.kind:?}-{item.label}",
                                class: "palette-item {selected_cls}",
                                draggable: page_target.is_some(),
                                onclick: move |_| window.send(WindowMessage::Run(kind.clone())),
                                onmouseenter: move |_| send(P::Select(i)),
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
                                span { class: "palette-icon", Symbol { symbol: item.icon } }
                                span { class: "palette-label", "{item.label}" }
                                if let Some(page_pin) = page_pin {
                                    button {
                                        class: if row.is_pinned { "palette-pin pinned" } else { "palette-pin" },
                                        title: pin_tip,
                                        onclick: move |ev: MouseEvent| {
                                            ev.stop_propagation();
                                            window.send(WindowMessage::TogglePin(page_pin.clone()));
                                        },
                                        if row.is_pinned { "★" } else { "☆" }
                                    }
                                }
                                button {
                                    class: if row.shortcut.is_some() {
                                        "palette-shortcut assigned"
                                    } else {
                                        "palette-shortcut"
                                    },
                                    title: shortcut_tip,
                                    onclick: move |ev: MouseEvent| {
                                        ev.stop_propagation();
                                        send(P::EditShortcut(i));
                                    },
                                    if let Some(shortcut) = row.shortcut.as_ref() {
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
                for (i, (keys, what)) in KEYS.into_iter().enumerate() {
                    // A space after each but the last, as between words.
                    span { kbd { "{keys}" } if i + 1 < KEYS.len() { " {what} " } else { " {what}" } }
                }
            }
        }
        if let Some(edit) = palette.editing {
            ShortcutDialog { window, has_shortcut: main.has_shortcut(&edit), edit }
        }
    }
}

/// Asks for the shortcut of a command.
#[component]
fn ShortcutDialog(window: Part<MainWindow>, edit: ShortcutEdit, has_shortcut: bool) -> Element {
    let send = move |message| window.send(WindowMessage::InPalette(message));
    let title = edit.title();
    rsx! {
        div {
            class: "modal-backdrop palette-shortcut-backdrop",
            onclick: move |_| send(P::CancelShortcut),
        }
        div { class: "modal palette-shortcut-modal",
            div { class: "modal-title", "{title}" }
            div { class: "modal-text", {SHORTCUT_HELP} }
            input {
                class: "shortcut-capture",
                value: "{edit.shortcut}",
                placeholder: SHORTCUT_PLACEHOLDER,
                readonly: true,
                onmounted: focus,
                onkeydown: move |ev: KeyboardEvent| {
                    if let Some(shortcut) = shortcut_from_key(ev.key(), ev.modifiers()) {
                        ev.prevent_default();
                        ev.stop_propagation();
                        send(P::PressShortcut(shortcut));
                    } else if ev.key() == Key::Escape {
                        ev.prevent_default();
                        send(P::CancelShortcut);
                    }
                },
            }
            div { class: "modal-buttons",
                if has_shortcut {
                    button {
                        class: "btn danger",
                        onclick: move |_| send(P::RemoveShortcut),
                        "Remove"
                    }
                }
                button { class: "btn", onclick: move |_| send(P::CancelShortcut), "Cancel" }
                button {
                    class: "btn primary",
                    disabled: edit.shortcut.is_empty(),
                    onclick: move |_| send(P::SaveShortcut),
                    "Save shortcut"
                }
            }
        }
    }
}
