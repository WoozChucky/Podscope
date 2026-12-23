//! Tells about a new version of Podscope and installs it.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dioxus::prelude::*;

use super::links;
use super::markdown::Markdown;
use super::notice;
use crate::settings;
use crate::updates::{self, Available, Progress};

#[derive(Clone, Default)]
enum State {
    #[default]
    Unknown,
    Checking,
    UpToDate,
    Available(Available),
    Downloading(Available, Option<u64>),
    /// What went wrong, and the update to try again with.
    Failed(String, Option<Available>),
}

static STATE: GlobalSignal<State> = Signal::global(State::default);
/// Whether the card in the corner is there.
static CARD: GlobalSignal<bool> = Signal::global(|| false);

const BUSY: &str = "A change to a cluster is still running. Try again when it is done.";

async fn check() {
    if matches!(*STATE.peek(), State::Checking | State::Downloading(..)) {
        return;
    }
    *STATE.write() = State::Checking;
    let state = match updates::check().await {
        Ok(Some(update)) => State::Available(update),
        Ok(None) => State::UpToDate,
        Err(e) => State::Failed(format!("{e:#}"), None),
    };
    *STATE.write() = state;
}

/// Downloads and installs. Ends the process unless something goes wrong.
async fn install(update: Available) {
    let failed = |text: String| {
        *STATE.write() = State::Failed(text, Some(update.clone()));
        *CARD.write() = true;
    };
    if notice::is_running() {
        return failed(BUSY.into());
    }
    *STATE.write() = State::Downloading(update.clone(), None);
    let progress = Arc::new(Progress::default());
    let download = update.download(progress.clone());
    tokio::pin!(download);
    let mut ticker = tokio::time::interval(Duration::from_millis(200));
    let installer = loop {
        tokio::select! {
            result = &mut download => break result,
            _ = ticker.tick() => {
                *STATE.write() = State::Downloading(update.clone(), progress.percent());
            }
        }
    };
    // Something can have been started during the download.
    let result = match installer {
        Ok(_) if notice::is_running() => return failed(BUSY.into()),
        Ok(installer) => update.install(installer),
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        failed(format!("{e:#}"));
    }
}

/// Looks for a new version at the start, and shows a card if there is one.
#[component]
pub fn UpdateCard() -> Element {
    use_future(|| async {
        if updates::unsupported().is_some() || !settings::load_updates().check_on_start {
            return;
        }
        check().await;
        if let State::Available(update) = &*STATE.peek() {
            let settings = settings::load_updates();
            if updates::is_wanted(&update.version, &settings, &updates::today()) {
                *CARD.write() = true;
            }
        }
    });
    if !CARD() {
        return rsx! {};
    }
    let title = match &*STATE.read() {
        State::Available(update)
        | State::Downloading(update, _)
        | State::Failed(_, Some(update)) => format!("Podscope {} is available", update.version),
        _ => return rsx! {},
    };
    rsx! {
        div { class: "update-card", role: "status",
            div { class: "update-head",
                span { class: "update-title", "{title}" }
                button {
                    class: "btn-link",
                    "aria-label": "Close until the next start",
                    title: "Close until the next start",
                    onclick: move |_| *CARD.write() = false,
                    "✕"
                }
            }
            UpdateActions {}
        }
    }
}

/// What there is to say and do about the update that was found.
#[component]
fn UpdateActions() -> Element {
    let state = STATE.read().clone();
    let (update, error) = match state {
        State::Available(update) => (update, None),
        State::Failed(error, Some(update)) => (update, Some(error)),
        State::Downloading(_, percent) => {
            let text = match percent {
                Some(100) => "Starting the installer…".to_string(),
                Some(percent) => format!("Downloading… {percent}%"),
                None => "Downloading…".to_string(),
            };
            return rsx! { div { class: "update-text", "{text}" } };
        }
        _ => return rsx! {},
    };
    let version = update.version.clone();
    rsx! {
        div { class: "update-text",
            "You have {updates::VERSION}. Podscope closes to install the update and starts again. Terminals and port forwards end."
        }
        if let Some(notes) = update.notes.clone() {
            details { class: "update-notes",
                summary { "What's new" }
                Markdown { text: notes }
            }
        }
        if let Some(error) = error {
            div { class: "page-status err", role: "alert", "{error}" }
        }
        div { class: "update-buttons",
            button {
                class: "btn primary",
                onclick: move |_| {
                    // Goes on when the dialog is closed.
                    dioxus::core::spawn_forever(install(update.clone()));
                },
                "Update and restart"
            }
            button {
                class: "btn",
                title: "Say nothing about updates until tomorrow",
                onclick: move |_| {
                    settings::snooze_updates(&updates::today());
                    *CARD.write() = false;
                },
                "Not today"
            }
            button {
                class: "btn",
                title: "Say nothing until there is a newer version than {version}",
                onclick: move |_| {
                    settings::skip_update(&version);
                    *CARD.write() = false;
                },
                "Skip this version"
            }
        }
    }
}

/// The version in the status bar. Opens [`AboutDialog`].
#[component]
pub fn VersionButton() -> Element {
    let mut open = use_signal(|| false);
    let label = match &*STATE.read() {
        State::Available(update) if CARD() => format!("Update to {}", update.version),
        State::Downloading(_, Some(percent)) => format!("Updating… {percent}%"),
        State::Downloading(..) => "Updating…".to_string(),
        _ => format!("Podscope {}", updates::VERSION),
    };
    rsx! {
        button {
            class: "status-process-button",
            title: "About Podscope: updates, help and feedback",
            onclick: move |_| open.set(true),
            "{label}"
        }
        if open() {
            AboutDialog { on_close: move |()| open.set(false) }
        }
    }
}

#[component]
fn AboutDialog(on_close: EventHandler<()>) -> Element {
    let mut check_on_start = use_signal(|| settings::load_updates().check_on_start);
    let mut dialog = use_signal(|| None::<Rc<MountedData>>);
    let focus_dialog = move || {
        if let Some(dialog) = dialog.peek().clone() {
            spawn(async move {
                let _ = dialog.set_focus(true).await;
            });
        }
    };
    let unsupported = updates::unsupported();
    let state = STATE.read().clone();
    let checking = matches!(state, State::Checking);
    let (text, found) = match &state {
        State::Unknown => (None, false),
        State::Checking => (Some("Looking for updates…".to_string()), false),
        State::UpToDate => (Some("This is the newest version.".to_string()), false),
        State::Failed(error, None) => (Some(error.clone()), false),
        State::Available(update)
        | State::Downloading(update, _)
        | State::Failed(_, Some(update)) => (
            Some(format!("Podscope {} is available.", update.version)),
            true,
        ),
    };
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        // Focus that leaves the dialog comes back, so Escape always works.
        div { tabindex: "0", onfocus: move |_| focus_dialog() }
        div {
            class: "modal about",
            role: "dialog",
            aria_modal: "true",
            aria_label: "About Podscope",
            tabindex: "-1",
            onmounted: move |ev| {
                dialog.set(Some(ev.data()));
                focus_dialog();
            },
            onkeydown: move |ev| {
                if ev.key() == Key::Escape {
                    ev.prevent_default();
                    ev.stop_propagation();
                    on_close.call(());
                }
            },
            div { class: "modal-title", "Podscope {updates::VERSION}" }
            if let Some(reason) = unsupported {
                div { class: "modal-text", "{reason}" }
            } else {
                if let Some(text) = text {
                    div { class: "modal-text", role: "status", "{text}" }
                }
                if found {
                    UpdateActions {}
                }
                label { class: "checkbox-row",
                    input {
                        r#type: "checkbox",
                        checked: check_on_start(),
                        onchange: move |ev| {
                            check_on_start.set(ev.checked());
                            settings::save_check_for_updates(ev.checked());
                        },
                    }
                    span { class: "checkbox-label", "Look for updates on GitHub when Podscope starts" }
                }
            }
            div { class: "about-links",
                for (label, url) in [
                    ("Report a problem", links::REPORT_PROBLEM),
                    ("Suggest a feature", links::SUGGEST_FEATURE),
                    ("Website", links::WEBSITE),
                    ("Source code", links::SOURCE),
                ] {
                    button {
                        class: "btn-link",
                        title: "{url}",
                        onclick: move |_| links::open(url),
                        "{label}"
                    }
                }
            }
            div { class: "modal-buttons",
                if unsupported.is_none() && !found {
                    button {
                        class: "btn",
                        disabled: checking,
                        onclick: move |_| {
                            dioxus::core::spawn_forever(check());
                        },
                        "Check now"
                    }
                }
                button { class: "btn", onclick: move |_| on_close.call(()), "Close" }
            }
        }
        div { tabindex: "0", onfocus: move |_| focus_dialog() }
    }
}
