//! Command palette / hotbar (Ctrl+`): fuzzy-ish search over navigation
//! pages and cluster tabs, with keyboard navigation.

use std::collections::HashMap;

use dioxus::prelude::*;
use keyboard_types::{Key, Modifiers};

use crate::app::Page;
use crate::discovery::NavEntry;
use crate::eso::EsoView;
use crate::flux::FluxView;
use crate::settings::Theme;

/// One palette entry. `run` is decided by the caller from `kind`+`label`,
/// so this stays PartialEq/Clone.
#[derive(Clone, PartialEq)]
pub struct Item {
    pub kind: ItemKind,
    pub label: String,
    pub icon: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Page(Page),
    Cluster(String),
    ToggleTheme,
    ToggleSplit,
    AskAi,
    RunPromptInBackground,
    ReportProblem,
    SuggestFeature,
}

/// Stable settings key for a navigable page.
pub fn page_key(page: &Page) -> String {
    fn slug(text: &str) -> String {
        let mut out = String::new();
        let mut dash = false;
        for ch in text.chars() {
            if ch.is_ascii_alphanumeric() {
                if dash && !out.is_empty() {
                    out.push('-');
                }
                out.push(ch.to_ascii_lowercase());
                dash = false;
            } else {
                dash = true;
            }
        }
        out
    }

    match page {
        Page::Generic(id) => format!("generic:{id}"),
        Page::Flux(view) => format!("flux:{}", slug(view.title())),
        Page::ExternalSecrets(view) => format!("eso:{}", slug(view.title())),
        _ => format!("page:{}", slug(&page.title())),
    }
}

/// What to call a [`page_key`] whose page is not there.
pub fn missing_label(key: &str) -> String {
    let name = key.split_once(':').map_or(key, |(_, name)| name);
    let name = name.rsplit('/').next().unwrap_or(name);
    name.replace('-', " ")
}

pub fn item_key(kind: &ItemKind) -> String {
    match kind {
        ItemKind::Page(page) => page_key(page),
        ItemKind::Cluster(context) => format!("cluster:{context}"),
        ItemKind::ToggleTheme => "toggle-theme".to_string(),
        ItemKind::ToggleSplit => "toggle-split-view".to_string(),
        ItemKind::AskAi => "open-ask-ai".to_string(),
        ItemKind::RunPromptInBackground => "run-prompt-in-background".to_string(),
        ItemKind::ReportProblem => "report-a-problem".to_string(),
        ItemKind::SuggestFeature => "suggest-a-feature".to_string(),
    }
}

/// The shortcuts that cannot be assigned to something else.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BuiltInShortcut {
    /// Ctrl+`
    Palette,
    /// Ctrl+Shift+P
    Prompts,
}

/// Goes by the position of the key, because on many layouts the backquote
/// needs more than one key press.
pub fn built_in_shortcut(code: Code, modifiers: Modifiers) -> Option<BuiltInShortcut> {
    if code == Code::Backquote && modifiers == Modifiers::CONTROL {
        Some(BuiltInShortcut::Palette)
    } else if code == Code::KeyP && modifiers == Modifiers::CONTROL | Modifiers::SHIFT {
        Some(BuiltInShortcut::Prompts)
    } else {
        None
    }
}

/// Convert a keyboard event into the normalized persisted shortcut notation.
/// Shortcuts require Ctrl/Alt/Meta so ordinary text entry is not captured.
pub fn shortcut_from_event(ev: &KeyboardEvent) -> Option<String> {
    let modifiers = ev.modifiers();
    let has_control = modifiers.contains(Modifiers::CONTROL);
    let has_alt = modifiers.contains(Modifiers::ALT);
    let has_meta = modifiers.contains(Modifiers::META);
    if !(has_control || has_alt || has_meta) {
        return None;
    }
    let key = match ev.key() {
        Key::Character(value) if value.chars().count() == 1 => value.to_uppercase(),
        Key::ArrowUp => "Up".to_string(),
        Key::ArrowDown => "Down".to_string(),
        Key::ArrowLeft => "Left".to_string(),
        Key::ArrowRight => "Right".to_string(),
        Key::Enter => "Enter".to_string(),
        Key::Escape => "Escape".to_string(),
        Key::Tab => "Tab".to_string(),
        _ => return None,
    };
    let mut parts = Vec::new();
    if has_control {
        parts.push("Ctrl");
    }
    if has_alt {
        parts.push("Alt");
    }
    if modifiers.contains(Modifiers::SHIFT) {
        parts.push("Shift");
    }
    if has_meta {
        parts.push("Meta");
    }
    parts.push(&key);
    let shortcut = parts.join("+");
    if matches!(shortcut.as_str(), "Ctrl+`" | "Ctrl+Shift+P") {
        None
    } else {
        Some(shortcut)
    }
}

/// Build the full (unfiltered) item list: every navigator page, then the
/// discovery-driven kinds (CRDs included), then every known cluster context,
/// then the theme toggle.
pub fn all_items(contexts: &[String], discovery: &[NavEntry], theme: Theme) -> Vec<Item> {
    const PAGES: &[(Page, &str, &str)] = &[
        (Page::Overview, "◎", "Overview"),
        (Page::Pods, "⬢", "Pods"),
        (Page::Deployments, "⬢", "Deployments"),
        (Page::StatefulSets, "⬢", "StatefulSets"),
        (Page::DaemonSets, "⬢", "DaemonSets"),
        (Page::ReplicaSets, "⬢", "ReplicaSets"),
        (Page::Jobs, "⬢", "Jobs"),
        (Page::CronJobs, "⬢", "CronJobs"),
        (Page::HPAs, "↕", "HPAs"),
        (Page::ConfigMaps, "⚙", "ConfigMaps"),
        (Page::Secrets, "⚙", "Secrets"),
        (Page::Services, "⛯", "Services"),
        (Page::Ingresses, "⛯", "Ingresses"),
        (Page::PersistentVolumes, "⬒", "PersistentVolumes"),
        (Page::PersistentVolumeClaims, "⬒", "PersistentVolumeClaims"),
        (Page::Nodes, "⌧", "Nodes"),
        (Page::Events, "≔", "Events"),
        (Page::Metrics, "∿", "Metrics"),
        (Page::CostMonitoring, "$", "Cost Monitoring"),
        (Page::HelmReleases, "⎈", "Helm Releases"),
        (Page::PortForwards, "⇆", "Port Forwards"),
        (Page::Flux(FluxView::Dashboard), "⧉", "Flux Dashboard"),
        (
            Page::Flux(FluxView::Kustomizations),
            "⧉",
            "Flux Kustomizations",
        ),
        (
            Page::Flux(FluxView::HelmReleases),
            "⧉",
            "Flux Helm Releases",
        ),
        (
            Page::Flux(FluxView::GitRepositories),
            "⧉",
            "Flux Git Repositories",
        ),
        (
            Page::Flux(FluxView::OciRepositories),
            "⧉",
            "Flux OCI Repositories",
        ),
        (
            Page::Flux(FluxView::HelmRepositories),
            "⧉",
            "Flux Helm Repositories",
        ),
        (Page::Flux(FluxView::Buckets), "⧉", "Flux Buckets"),
        (
            Page::Flux(FluxView::ExternalArtifacts),
            "⧉",
            "Flux External Artifacts",
        ),
        (
            Page::Flux(FluxView::ImageRepositories),
            "⧉",
            "Flux Image Repositories",
        ),
        (
            Page::Flux(FluxView::ImagePolicies),
            "⧉",
            "Flux Image Policies",
        ),
        (
            Page::Flux(FluxView::ImageUpdateAutomations),
            "⧉",
            "Flux Image Update Automations",
        ),
        (Page::Flux(FluxView::Alerts), "⧉", "Flux Alerts"),
        (Page::Flux(FluxView::Providers), "⧉", "Flux Providers"),
        (Page::Flux(FluxView::Receivers), "⧉", "Flux Receivers"),
        // External Secrets subgroup (only reachable when the CRDs exist;
        // the pages themselves show the not-installed state otherwise).
        (
            Page::ExternalSecrets(EsoView::Dashboard),
            "☁",
            "External Secrets Dashboard",
        ),
        (
            Page::ExternalSecrets(EsoView::ExternalSecrets),
            "☁",
            "External Secrets",
        ),
        (
            Page::ExternalSecrets(EsoView::SecretStores),
            "☁",
            "Secret Stores",
        ),
        (
            Page::ExternalSecrets(EsoView::ClusterExternalSecrets),
            "☁",
            "Cluster External Secrets",
        ),
        (
            Page::ExternalSecrets(EsoView::PushSecrets),
            "☁",
            "Push Secrets",
        ),
        (
            Page::ExternalSecrets(EsoView::Generators),
            "☁",
            "Generators",
        ),
    ];
    let mut items: Vec<Item> = PAGES
        .iter()
        .map(|(p, icon, label)| Item {
            kind: ItemKind::Page(p.clone()),
            label: format!("Go to {label}"),
            icon,
        })
        .collect();
    // Discovery-driven kinds (CRDs and other generic pages). CRD kinds get
    // humanized names ("Virtual Service"), like the navigator. The ESO kinds
    // are owned by the External Secrets subgroup, so they stay out.
    let eso_present = discovery
        .iter()
        .any(|e| e.group == "external-secrets.io" && e.kind == "ExternalSecret");
    items.extend(
        discovery
            .iter()
            .filter(|e| !(eso_present && crate::eso::has_page(&e.group, &e.kind)))
            .map(|e| Item {
                kind: ItemKind::Page(Page::Generic(e.id.clone())),
                label: format!(
                    "Go to {}",
                    if e.crd {
                        crate::discovery::humanize_kind(&e.kind)
                    } else {
                        e.kind.clone()
                    }
                ),
                icon: if e.crd { "⬡" } else { "◇" },
            }),
    );
    items.extend(contexts.iter().map(|c| Item {
        kind: ItemKind::Cluster(c.clone()),
        label: format!("Open cluster {c}"),
        icon: "⌾",
    }));
    items.push(Item {
        kind: ItemKind::ToggleTheme,
        label: match theme {
            Theme::Dark => "Switch to light theme",
            Theme::Light => "Switch to dark theme",
        }
        .to_string(),
        icon: "◐",
    });
    items.push(Item {
        kind: ItemKind::ToggleSplit,
        label: "View: Split".to_string(),
        icon: "◫",
    });
    items.push(Item {
        kind: ItemKind::AskAi,
        label: "Open Ask AI".to_string(),
        icon: "✦",
    });
    items.push(Item {
        kind: ItemKind::RunPromptInBackground,
        label: "Ask AI: Run Prompt in Background".to_string(),
        icon: "↗",
    });
    items.push(Item {
        kind: ItemKind::ReportProblem,
        label: "Report a problem".to_string(),
        icon: "?",
    });
    items.push(Item {
        kind: ItemKind::SuggestFeature,
        label: "Suggest a feature".to_string(),
        icon: "?",
    });
    items
}

/// Case-insensitive substring filter; empty query keeps everything.
pub fn filter_items(items: &[Item], query: &str) -> Vec<Item> {
    if query.is_empty() {
        return items.to_vec();
    }
    let q = query.to_lowercase();
    items
        .iter()
        .filter(|i| i.label.to_lowercase().contains(&q))
        .cloned()
        .collect()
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

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn a_missing_page_is_named_after_its_key() {
        assert_eq!(missing_label("generic:example.io/v1/Widget"), "Widget");
        assert_eq!(missing_label("page:helm-releases"), "helm releases");
        assert_eq!(missing_label("odd"), "odd");
    }

    // Saved shortcuts refer to items by this key.
    #[test]
    fn every_item_has_its_own_key() {
        let items = all_items(&["dev".to_string()], &[], Theme::Dark);
        let mut seen = HashSet::new();
        for item in &items {
            let key = item_key(&item.kind);
            assert!(seen.insert(key.clone()), "{key} is used twice");
        }
    }

    #[test]
    fn built_in_shortcuts_need_exactly_their_modifiers() {
        let control = Modifiers::CONTROL;
        assert_eq!(
            built_in_shortcut(Code::Backquote, control),
            Some(BuiltInShortcut::Palette)
        );
        assert_eq!(
            built_in_shortcut(Code::KeyP, control | Modifiers::SHIFT),
            Some(BuiltInShortcut::Prompts)
        );
        assert_eq!(built_in_shortcut(Code::KeyP, control), None);
        assert_eq!(
            built_in_shortcut(Code::Backquote, control | Modifiers::ALT),
            None
        );
    }
}
