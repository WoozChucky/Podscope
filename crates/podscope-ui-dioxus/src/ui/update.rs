//! Tells about a new version of Podscope and installs it.

use std::rc::Rc;

use dioxus::prelude::*;
use podscope_core::interface::{self, Interface};
use podscope_core::update_view::{
    self, Interfaces, NativeOffer, Offer, State, UpdateMessage as U, Updates,
};

use super::links;
use super::markdown::Markdown;
use crate::part::Part;

/// The card about a new version, if there is something to tell.
#[component]
pub fn UpdateCard(updates: Part<Updates>) -> Element {
    let Some(title) = updates.read().card_title() else {
        return rsx! { NativeCard { updates } };
    };
    rsx! {
        div { class: "update-card", role: "status",
            div { class: "update-head",
                span { class: "update-title", "{title}" }
                button {
                    class: "btn-link",
                    "aria-label": update_view::CLOSE_CARD,
                    title: update_view::CLOSE_CARD,
                    onclick: move |_| updates.send(U::CloseCard),
                    "✕"
                }
            }
            UpdateActions { updates }
        }
    }
}

/// Offers the native interface to those who never used it.
#[component]
fn NativeCard(updates: Part<Updates>) -> Element {
    let Some(NativeOffer { error }) = updates.read().native_offer() else {
        return rsx! {};
    };
    rsx! {
        div { class: "update-card", role: "status",
            div { class: "update-head",
                span { class: "update-title", {interface::OFFER_TITLE} }
                span { class: "preview-tag", {interface::PREVIEW} }
            }
            div { class: "update-text", {interface::OFFER_TEXT} }
            div { class: "update-text", {interface::OFFER_BACK} }
            if let Some(error) = error {
                div { class: "page-status err", role: "alert", "{error}" }
            }
            div { class: "update-buttons",
                button {
                    class: "btn primary",
                    onclick: move |_| updates.send(U::TryNative),
                    {interface::TRY}
                }
                button {
                    class: "btn",
                    title: interface::DECLINE_TIP,
                    onclick: move |_| updates.send(U::DeclineNative),
                    {interface::DECLINE}
                }
            }
        }
    }
}

/// What there is to say and do about the update that was found.
#[component]
fn UpdateActions(updates: Part<Updates>) -> Element {
    let offer = updates.read().offer();
    let (version, notes, error) = match offer {
        Some(Offer::Ready {
            version,
            notes,
            error,
        }) => (version, notes, error),
        Some(Offer::Downloading(text)) => {
            return rsx! { div { class: "update-text", "{text}" } };
        }
        None => return rsx! {},
    };
    rsx! {
        div { class: "update-text",
            {update_view::install_text()}
        }
        if let Some(notes) = notes {
            details { class: "update-notes",
                summary { {update_view::NOTES} }
                Markdown { text: notes }
            }
        }
        if let Some(error) = error {
            div { class: "page-status err", role: "alert", "{error}" }
        }
        div { class: "update-buttons",
            button {
                class: "btn primary",
                onclick: move |_| updates.send(U::Install),
                {update_view::INSTALL}
            }
            button {
                class: "btn",
                title: update_view::SNOOZE_TIP,
                onclick: move |_| updates.send(U::Snooze),
                {update_view::SNOOZE}
            }
            button {
                class: "btn",
                title: update_view::skip_tip(&version),
                onclick: move |_| updates.send(U::Skip),
                {update_view::SKIP}
            }
        }
    }
}

/// The version in the status bar. Opens [`AboutDialog`].
#[component]
pub fn VersionButton(updates: Part<Updates>) -> Element {
    let model = updates.read();
    let (label, is_open) = (model.status_label(), model.is_about_open);
    rsx! {
        button {
            class: "status-process-button",
            title: update_view::ABOUT_TIP,
            onclick: move |_| updates.send(U::About(true)),
            "{label}"
        }
        if is_open {
            AboutDialog { updates }
        }
    }
}

/// The interfaces to choose from, and the restart that this takes.
#[component]
fn InterfaceChoice(updates: Part<Updates>, interfaces: Interfaces) -> Element {
    rsx! {
        div {
            class: "about-interface",
            role: "radiogroup",
            aria_label: interface::TITLE,
            for which in Interface::ALL {
                label { key: "{which:?}", class: "checkbox-row",
                    input {
                        r#type: "radio",
                        name: "interface",
                        checked: interfaces.chosen == which,
                        onchange: move |_| updates.send(U::ChooseInterface(which)),
                    }
                    span { class: "checkbox-label", {interface::label(which)} }
                    if interface::is_preview(which) {
                        span { class: "preview-tag", {interface::PREVIEW} }
                    }
                }
            }
            if let Some(text) = interfaces.restart_text() {
                div { class: "update-text", role: "status", "{text}" }
                if let Some(error) = interfaces.error {
                    div { class: "page-status err", role: "alert", "{error}" }
                }
                div { class: "update-buttons",
                    button {
                        class: "btn primary",
                        onclick: move |_| updates.send(U::Restart),
                        {interface::RESTART}
                    }
                }
            }
        }
    }
}

#[component]
fn AboutDialog(updates: Part<Updates>) -> Element {
    let close = move || updates.send(U::About(false));
    let mut dialog = use_signal(|| None::<Rc<MountedData>>);
    let focus_dialog = move || {
        if let Some(dialog) = dialog.peek().clone() {
            spawn(async move {
                let _ = dialog.set_focus(true).await;
            });
        }
    };
    let model = updates.read();
    let unsupported = model.unsupported;
    let checking = matches!(model.state, State::Checking);
    let text = model.state.about_text();
    let check_on_start = model.check_on_start;
    let title = update_view::about_title();
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| close() }
        // Focus that leaves the dialog comes back, so Escape always works.
        div { tabindex: "0", onfocus: move |_| focus_dialog() }
        div {
            class: "modal about",
            role: "dialog",
            aria_modal: "true",
            aria_label: update_view::ABOUT,
            tabindex: "-1",
            onmounted: move |ev| {
                dialog.set(Some(ev.data()));
                focus_dialog();
            },
            onkeydown: move |ev| {
                if ev.key() == Key::Escape {
                    ev.prevent_default();
                    ev.stop_propagation();
                    close();
                }
            },
            div { class: "modal-title", "{title}" }
            if let Some(reason) = unsupported {
                div { class: "modal-text", "{reason}" }
            } else {
                if let Some(text) = text {
                    div { class: "modal-text", role: "status", "{text}" }
                }
                UpdateActions { updates }
                label { class: "checkbox-row",
                    input {
                        r#type: "checkbox",
                        checked: check_on_start,
                        onchange: move |ev| updates.send(U::CheckOnStart(ev.checked())),
                    }
                    span { class: "checkbox-label", {update_view::CHECK_ON_START} }
                }
            }
            if let Some(interfaces) = model.interfaces.clone() {
                InterfaceChoice { updates, interfaces }
            }
            div { class: "about-links",
                for (label, url) in links::ABOUT {
                    button {
                        class: "btn-link",
                        title: "{url}",
                        onclick: move |_| updates.send(U::OpenLink(url)),
                        "{label}"
                    }
                }
            }
            div { class: "modal-buttons",
                if model.can_check() {
                    button {
                        class: "btn",
                        disabled: checking,
                        onclick: move |_| updates.send(U::Check),
                        {update_view::CHECK_NOW}
                    }
                }
                button { class: "btn", onclick: move |_| close(), "Close" }
            }
        }
        div { tabindex: "0", onfocus: move |_| focus_dialog() }
    }
}
