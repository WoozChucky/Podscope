//! The commands of the palette and their shortcuts.

use keyboard_types::{Code, Key, Modifiers};

use crate::discovery::NavEntry;
use crate::eso::EsoView;
use crate::flux::FluxView;
use crate::interface::{self, Interface};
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
    /// Chooses what draws the window.
    Interface(Interface),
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
        ItemKind::Interface(interface) => format!("interface-{}", interface.name()),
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
pub(crate) const PAGES: &[(Page, &str, &str)] = &[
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
/// then the theme toggle. The interfaces are there if there is a choice.
pub fn all_items(
    contexts: &[String],
    discovery: &[NavEntry],
    theme: Theme,
    can_choose_interface: bool,
) -> Vec<Item> {
    let mut items: Vec<Item> = PAGES
        .iter()
        .map(|(p, icon, label)| Item {
            kind: ItemKind::Page(p.clone()),
            label: format!("Go to {label}"),
            icon,
        })
        .collect();
    // Discovery-driven kinds (CRDs and other generic pages), with the names
    // that they have in the navigator. The ESO kinds are owned by the External
    // Secrets subgroup, so they stay out.
    let eso_present = has_external_secrets(discovery);
    items.extend(
        discovery
            .iter()
            .filter(|e| !(eso_present && crate::eso::has_page(&e.group, &e.kind)))
            .map(|e| Item {
                kind: ItemKind::Page(Page::Generic(e.id.clone())),
                label: format!("Go to {}", kind_label(e)),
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
    let interfaces = Interface::ALL.into_iter().map(|which| Item {
        kind: ItemKind::Interface(which),
        label: interface::full_label(which),
        icon: "◧",
    });
    items.extend(interfaces.filter(|_| can_choose_interface));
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

/// How a kind is called in the navigator. The definitions of custom resources
/// are only "Definitions" there, which says too little without its group.
fn kind_label(entry: &NavEntry) -> String {
    use crate::discovery::{humanize_kind, plural, section};
    if section(&entry.group, &entry.kind).is_some() || entry.group == "apiextensions.k8s.io" {
        plural(&entry.kind)
    } else if entry.crd {
        humanize_kind(&entry.kind)
    } else {
        entry.kind.clone()
    }
}

/// Keeps the items that contain the text, whatever its case and spaces, so
/// "external secrets" and "ExternalSecrets" find the same.
pub fn filter_items(items: &[Item], query: &str) -> Vec<Item> {
    fn plain(text: &str) -> String {
        text.split_whitespace().collect::<String>().to_lowercase()
    }
    let q = plain(query);
    if q.is_empty() {
        return items.to_vec();
    }
    items
        .iter()
        .filter(|i| plain(&i.label).contains(&q))
        .cloned()
        .collect()
}

/// What the field in the title bar that opens the palette says.
pub const SEARCH: &str = "Search resources…";
pub const SEARCH_TIP: &str = "Open command palette (Ctrl+`)";
pub const SEARCH_KEY: &str = "Ctrl+`";

/// The placeholder of the palette.
pub const PLACEHOLDER: &str = "Search pages and clusters…";
pub const NO_MATCHES: &str = "No matches";
/// The keys of the palette and what they do.
pub const KEYS: [(&str, &str); 3] = [("↑↓", "navigate"), ("Enter", "run"), ("Esc", "close")];

pub const SHORTCUT_HELP: &str = "Press a shortcut using Ctrl, Alt, or Meta. It will run this command while Podscope is focused. Ctrl+` and Ctrl+Shift+P are reserved.";
pub const SHORTCUT_PLACEHOLDER: &str = "Press shortcut…";

/// The palette while it is open.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Palette {
    pub query: String,
    /// The place of the selected command among those found.
    selected: usize,
    /// The command whose shortcut is being changed.
    pub editing: Option<ShortcutEdit>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShortcutEdit {
    /// The [`item_key`] of the command.
    pub command: String,
    pub label: String,
    /// The keys that were pressed last, or else the shortcut it has.
    pub shortcut: String,
}

impl ShortcutEdit {
    pub fn title(&self) -> String {
        format!("Keyboard shortcut — {}", self.label)
    }
}

/// What happens in the open palette.
#[derive(Clone, Debug)]
pub enum PaletteMessage {
    Search(String),
    /// Selects the command at this place.
    Select(usize),
    SelectNext,
    SelectPrevious,
    RunSelected,
    /// Asks for the shortcut of the command at this place.
    EditShortcut(usize),
    /// A shortcut was pressed, as [`shortcut_from_key`] writes it.
    PressShortcut(String),
    SaveShortcut,
    RemoveShortcut,
    CancelShortcut,
}

/// One command in the palette, as it is seen.
#[derive(Clone, PartialEq)]
pub struct PaletteRow {
    pub item: Item,
    pub is_selected: bool,
    /// The page, which can be pinned and dragged to the hotbar.
    pub page: Option<Page>,
    pub is_pinned: bool,
    pub shortcut: Option<String>,
}

impl PaletteRow {
    pub fn pin_tip(&self) -> &'static str {
        if self.is_pinned {
            "Remove from hotbar"
        } else {
            "Add to hotbar"
        }
    }

    pub fn shortcut_tip(&self) -> String {
        match &self.shortcut {
            Some(shortcut) => format!("Change shortcut ({shortcut})"),
            None => "Add keyboard shortcut".to_string(),
        }
    }
}

impl Palette {
    /// The place of the selected command among `count` of them.
    pub fn selected(&self, count: usize) -> usize {
        self.selected.min(count.saturating_sub(1))
    }

    pub fn search(&mut self, query: String) {
        self.query = query;
        self.selected = 0;
    }

    pub fn select(&mut self, place: usize) {
        self.selected = place;
    }

    /// Moves the selection down or up, as far as there are commands.
    pub fn select_next(&mut self, count: usize) {
        self.selected = self.selected(count) + 1;
        self.selected = self.selected(count);
    }

    pub fn select_previous(&mut self, count: usize) {
        self.selected = self.selected(count).saturating_sub(1);
    }

    /// The rows to see. `is_pinned` and `shortcut` are asked for the key of a
    /// command.
    pub fn rows(
        &self,
        items: &[Item],
        is_pinned: impl Fn(&str) -> bool,
        shortcut: impl Fn(&str) -> Option<String>,
    ) -> Vec<PaletteRow> {
        let items = filter_items(items, &self.query);
        let selected = self.selected(items.len());
        let row = |(place, item): (usize, Item)| {
            let key = item_key(&item.kind);
            let page = if let ItemKind::Page(page) = &item.kind {
                Some(page.clone())
            } else {
                None
            };
            PaletteRow {
                is_selected: place == selected,
                is_pinned: page.is_some() && is_pinned(&key),
                shortcut: shortcut(&key),
                page,
                item,
            }
        };
        items.into_iter().enumerate().map(row).collect()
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

    #[test]
    fn kinds_are_found_by_the_name_they_have_in_the_navigator() {
        let kind = |group: &str, kind: &str, crd| NavEntry {
            id: format!("{group}/v1/{kind}"),
            kind: kind.into(),
            group: group.into(),
            version: "v1".into(),
            plural: String::new(),
            namespaced: true,
            columns: Vec::new(),
            crd,
        };
        let discovery = [
            kind("", "Namespace", false),
            kind("rbac.authorization.k8s.io", "ClusterRole", false),
            kind("apiextensions.k8s.io", "CustomResourceDefinition", false),
            kind("networking.istio.io", "VirtualService", true),
        ];
        let items = all_items(&[], &discovery, Theme::Dark, false);
        for (query, label) in [
            ("Namespaces", "Go to Namespaces"),
            ("clusterroles", "Go to ClusterRoles"),
            ("Cluster Roles", "Go to ClusterRoles"),
            ("definitions", "Go to CustomResourceDefinitions"),
            ("virtualservice", "Go to Virtual Service"),
            ("externalsecrets", "Go to External Secrets"),
        ] {
            let found = filter_items(&items, query);
            assert!(found.iter().any(|item| item.label == label), "{query}");
        }
    }

    // Saved shortcuts refer to items by this key.
    #[test]
    fn every_item_has_its_own_key() {
        let items = all_items(&["dev".to_string()], &[], Theme::Dark, true);
        let mut seen = HashSet::new();
        for item in &items {
            let key = item_key(&item.kind);
            assert!(seen.insert(key.clone()), "{key} is used twice");
        }
    }

    #[test]
    fn the_interfaces_are_there_only_with_a_choice() {
        let labels = |can_choose| {
            let items = all_items(&[], &[], Theme::Dark, can_choose);
            let labels = items.into_iter().map(|item| item.label);
            labels
                .filter(|label| label.starts_with("Interface"))
                .collect::<Vec<_>>()
        };
        assert!(labels(false).is_empty());
        assert_eq!(
            labels(true),
            ["Interface: native", "Interface: web view (Deprecated)"]
        );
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

    #[test]
    fn the_palette_filters_and_moves_its_selection_within_the_results() {
        let items = all_items(&["dev".to_string()], &[], Theme::Dark, false);
        let mut palette = Palette::default();
        let selected = |palette: &Palette| {
            let rows = palette.rows(&items, |_| false, |_| None);
            let row = rows.iter().find(|row| row.is_selected);
            row.map(|row| row.item.label.clone())
        };
        assert_eq!(selected(&palette).as_deref(), Some("Go to Overview"));
        palette.select_previous(items.len());
        assert_eq!(selected(&palette).as_deref(), Some("Go to Overview"));
        palette.select(items.len() - 1);
        palette.select_next(items.len());
        assert_eq!(selected(&palette).as_deref(), Some("Suggest a feature"));
        palette.search("cluster D".into());
        assert_eq!(selected(&palette).as_deref(), Some("Open cluster dev"));
        palette.select_next(1);
        assert_eq!(selected(&palette).as_deref(), Some("Open cluster dev"));
        palette.search("nothing like this".into());
        assert_eq!(selected(&palette), None);
    }

    #[test]
    fn only_pages_can_be_pinned() {
        let items = all_items(&["dev".to_string()], &[], Theme::Dark, false);
        let rows = Palette::default().rows(&items, |_| true, |key| Some(key.to_string()));
        let row = |label: &str| rows.iter().find(|row| row.item.label == label).unwrap();
        let pods = row("Go to Pods");
        assert_eq!((&pods.page, pods.is_pinned), (&Some(Page::Pods), true));
        assert_eq!(pods.shortcut_tip(), "Change shortcut (page:pods)");
        let cluster = row("Open cluster dev");
        assert_eq!((&cluster.page, cluster.is_pinned), (&None, false));
    }
}
