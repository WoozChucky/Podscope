//! The commands of the palette and their shortcuts.

use keyboard_types::{Code, Key, Modifiers};

use crate::discovery::NavEntry;
use crate::eso::EsoView;
use crate::flux::FluxView;
use crate::navigation::has_external_secrets;
use crate::page::Page;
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

/// The page with this [`page_key`], if there is one in any cluster.
pub fn page_from_key(key: &str) -> Option<Page> {
    match key.strip_prefix("generic:") {
        Some(id) => Some(Page::Generic(id.to_string())),
        None => {
            let mut pages = PAGES.iter().map(|(page, ..)| page);
            pages.find(|page| page_key(page) == key).cloned()
        }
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

/// Convert a pressed key into the normalized persisted shortcut notation.
/// Shortcuts require Ctrl/Alt/Meta so ordinary text entry is not captured.
pub fn shortcut_from_key(key: Key, modifiers: Modifiers) -> Option<String> {
    let has_control = modifiers.contains(Modifiers::CONTROL);
    let has_alt = modifiers.contains(Modifiers::ALT);
    let has_meta = modifiers.contains(Modifiers::META);
    if !(has_control || has_alt || has_meta) {
        return None;
    }
    let key = match key {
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

/// What changing the theme does while `theme` is on.
pub fn toggle_theme_label(theme: Theme) -> &'static str {
    match theme {
        Theme::Dark => "Switch to light theme",
        Theme::Light => "Switch to dark theme",
    }
}

/// The pages of every cluster, with their icons and names.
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

/// Build the full (unfiltered) item list: every navigator page, then the
/// discovery-driven kinds (CRDs included), then every known cluster context,
/// then the theme toggle.
pub fn all_items(contexts: &[String], discovery: &[NavEntry], theme: Theme) -> Vec<Item> {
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
    let eso_present = has_external_secrets(discovery);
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
        label: toggle_theme_label(theme).to_string(),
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

    #[test]
    fn shortcuts_are_written_the_same_way_every_time() {
        let press = |key: &str, modifiers| shortcut_from_key(Key::Character(key.into()), modifiers);
        let control = Modifiers::CONTROL;
        assert_eq!(press("k", control).as_deref(), Some("Ctrl+K"));
        assert_eq!(
            shortcut_from_key(Key::ArrowUp, control | Modifiers::ALT | Modifiers::SHIFT).as_deref(),
            Some("Ctrl+Alt+Shift+Up")
        );
        assert_eq!(press("k", Modifiers::SHIFT), None);
        assert_eq!(press("`", control), None);
        assert_eq!(press("p", control | Modifiers::SHIFT), None);
    }
}
