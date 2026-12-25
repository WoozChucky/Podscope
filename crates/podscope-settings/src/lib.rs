//! User settings persisted across launches (%APPDATA%\podscope\settings.json).
//! The file is a flat JSON object, so adding keys later stays compatible with
//! existing installs. Every writer loads the current file first and modifies
//! it, so saving one section never wipes another.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

mod key_store;
pub mod locks;

use key_store::{CredentialManager, KeyStore};

/// Chat mode for the configured AI provider.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatMode {
    #[default]
    Ask,
    Agent,
}

impl ChatMode {
    pub fn agent_tooltip() -> &'static str {
        "Works through a problem in several steps, using read-only lookups"
    }
}

/// The configured provider family.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    #[default]
    OpenAiCompatible,
    Anthropic,
}

/// OpenAI-compatible provider configuration.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct OpenAiConfig {
    pub base_url: String,
    /// Kept in Windows Credential Manager, see [`load_ai`]. Only in the file
    /// when an earlier version saved it there.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    pub model_ids: String,
    pub temperature: Option<f64>,
    pub max_output_tokens: Option<u32>,
    pub context_window: Option<u32>,
    pub system_prompt: String,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model_ids: String::new(),
            temperature: None,
            max_output_tokens: None,
            context_window: None,
            system_prompt: String::new(),
        }
    }
}

/// The model offered first. Models are retired after a while, see
/// <https://platform.claude.com/docs/en/about-claude/model-deprecations>.
pub const ANTHROPIC_MODEL: &str = "claude-sonnet-5-6";
/// Includes what the model thinks before it answers.
pub const ANTHROPIC_MAX_OUTPUT: u32 = 16_000;

/// Anthropic provider configuration.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct AnthropicConfig {
    /// Kept in Windows Credential Manager, see [`load_ai`]. Only in the file
    /// when an earlier version saved it there.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    pub model: String,
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f64>,
    pub system_prompt: String,
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: ANTHROPIC_MODEL.to_string(),
            max_output_tokens: Some(ANTHROPIC_MAX_OUTPUT),
            temperature: None,
            system_prompt: String::new(),
        }
    }
}

/// UI theme.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

/// What draws the window of Podscope.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Interface {
    Web,
    #[default]
    Native,
}

impl Interface {
    pub const ALL: [Self; 2] = [Self::Native, Self::Web];

    /// Its name in the settings file and on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Native => "native",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|interface| interface.name() == name)
    }

    pub fn other(self) -> Self {
        match self {
            Self::Web => Self::Native,
            Self::Native => Self::Web,
        }
    }
}

/// Anything unknown is the default. An error would discard all settings.
impl<'de> Deserialize<'de> for Interface {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let known = value.as_str().and_then(Self::from_name);
        Ok(known.unwrap_or_default())
    }
}

/// Cost source preference: "kubecost", "opencost", "estimated", "auto" (the
/// first source found) or "off".
pub const PROVIDER_AUTO: &str = "auto";
pub const PROVIDER_OFF: &str = "off";

/// List-price overrides for the estimated cost source. `None` = default rate.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct RateOverrides {
    pub cpu_per_core_hour: Option<f64>,
    pub ram_per_gib_hour: Option<f64>,
    pub gpu_per_hour: Option<f64>,
    pub spot_discount: Option<f64>,
}

/// Hourly USD price per node type, keyed
/// `<cloud>/<region>/<instance type>/<spot|on-demand>`. Node types without an
/// entry use the list prices.
pub type NodePrices = HashMap<String, f64>;

/// The `cost` section of the settings file.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CostSettings {
    /// "auto" | "off" | a provider id ("kubecost", "opencost", "estimated").
    pub provider: String,
    #[serde(default)]
    pub rates: RateOverrides,
    #[serde(default)]
    pub node_prices: NodePrices,
}

impl CostSettings {
    pub fn new() -> Self {
        Self {
            provider: PROVIDER_AUTO.to_string(),
            rates: RateOverrides::default(),
            node_prices: NodePrices::new(),
        }
    }
}

/// A saved prompt shortcut available from the Ask AI composer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromptShortcut {
    pub label: String,
    pub prompt: String,
}

/// A named, editable Ask AI command that can be run in the background or pinned
/// directly to the Hotbar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackgroundPrompt {
    pub id: String,
    pub label: String,
    pub prompt: String,
}

/// The `ai` section of the settings file: the Ask AI assistant's provider
/// profile, chat mode, and saved prompts.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    /// Which provider family the chat talks to.
    pub provider: ProviderKind,
    pub openai: OpenAiConfig,
    pub anthropic: AnthropicConfig,
    /// Ask (conversational) or Agent (autonomous tool loop).
    pub chat_mode: ChatMode,
    /// User-authored prompt shortcuts, shared across cluster conversations.
    #[serde(default)]
    pub prompt_shortcuts: Vec<PromptShortcut>,
    /// Editable background commands, independently pinnable to the Hotbar.
    #[serde(default)]
    pub background_prompts: Vec<BackgroundPrompt>,
    /// User-selected AI CLI executable; launched only after explicit confirmation.
    #[serde(default)]
    pub ai_cli_executable: String,
}

/// Per-cluster display preferences, keyed by kubeconfig context name.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClusterPref {
    /// Name shown instead of the context name, if set.
    pub display_name: Option<String>,
    /// Icon color as `#rrggbb`; `None` = default color.
    pub color: Option<String>,
}

/// Widths in logical CSS pixels, saved independently for each panel type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelWidths {
    pub sidebar: u16,
    pub details: u16,
    pub ai: u16,
}

impl Default for PanelWidths {
    fn default() -> Self {
        Self {
            sidebar: 236,
            details: 520,
            ai: 400,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind {
    Sidebar,
    Details,
    Ai,
}

impl PanelKind {
    pub fn bounds(self) -> (u16, u16) {
        match self {
            Self::Sidebar => (160, 600),
            Self::Details => (280, 1200),
            Self::Ai => (280, 1000),
        }
    }

    fn width(self, widths: &PanelWidths) -> u16 {
        let width = match self {
            Self::Sidebar => widths.sidebar,
            Self::Details => widths.details,
            Self::Ai => widths.ai,
        };
        let (min, max) = self.bounds();
        width.clamp(min, max)
    }

    fn set_width(self, widths: &mut PanelWidths, width: u16) {
        let (min, max) = self.bounds();
        let width = width.clamp(min, max);
        match self {
            Self::Sidebar => widths.sidebar = width,
            Self::Details => widths.details = width,
            Self::Ai => widths.ai = width,
        }
    }
}

/// When to tell about new versions of Podscope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    pub check_on_start: bool,
    pub skipped_version: Option<String>,
    /// A day such as `2026-12-23`, on which the user wants to hear nothing.
    pub snoozed_on: Option<String>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check_on_start: true,
            skipped_version: None,
            snoozed_on: None,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    updates: UpdateSettings,
    /// See [`Settings::interface`] for what it means.
    interface: Interface,
    /// Whether the user has decided about the interface. Version 0.2 saved the
    /// web view also for those who never did.
    native_offer_answered: bool,
    /// Whether the user knows that the web view is deprecated.
    web_notice_answered: bool,
    theme: Theme,
    cost: CostSettings,
    ai: AiSettings,
    #[serde(default)]
    cluster_prefs: HashMap<String, ClusterPref>,
    /// Last selected context in Podscope; does not modify kubeconfig.
    active_cluster: Option<String>,
    /// Expanded navigator groups, keyed independently by context.
    expanded_navigator: HashMap<String, Vec<String>>,
    /// Visible columns per resource page (user preference).
    #[serde(default)]
    table_columns: HashMap<String, Vec<String>>,
    /// User-resized columns per resource page and stable column id.
    #[serde(default)]
    table_column_widths: HashMap<String, HashMap<String, u16>>,
    /// User-resized navigator, resource-details and AI panels.
    panel_widths: PanelWidths,
    /// Legacy flat list of pinned commands, migrated to hotbar_slots on load.
    #[serde(default)]
    hotbar_pages: Vec<String>,
    /// Paged Hotbar slots, each containing a stable command/page id.
    #[serde(default)]
    hotbar_slots: Vec<Option<String>>,
    /// Selected Hotbar bank/page.
    #[serde(default)]
    hotbar_bank: usize,
    /// User-assigned command-palette keyboard shortcuts, keyed by command id.
    #[serde(default)]
    keyboard_shortcuts: HashMap<String, String>,
    /// Extra kubeconfig files registered through "Add kubeconfig" (pasted
    /// files live in [`kubeconfigs_dir`]; filesystem picks stay in place).
    #[serde(default)]
    additional_kubeconfigs: Vec<String>,
    /// The image of the last debug container.
    debug_image: Option<String>,
}

fn settings_path() -> Option<PathBuf> {
    app_dir().map(|d| d.join("settings.json"))
}

/// `%APPDATA%\podscope`, created on demand.
fn app_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join("podscope"))
}

/// Directory holding kubeconfigs pasted through the Add-Clusters dialog, kept
/// apart from the user's own kubeconfig.
pub fn kubeconfigs_dir() -> Option<PathBuf> {
    app_dir().map(|d| d.join("kubeconfigs"))
}

/// Where a front end leaves a note until it has drawn something.
pub fn starts_dir() -> Option<PathBuf> {
    app_dir().map(|d| d.join("starts"))
}

/// Read the whole settings file; missing file or corrupt JSON falls back to
/// defaults (per-section defaults apply for partially-written files).
fn load_settings() -> Settings {
    let Some(path) = settings_path() else {
        return Settings::default();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
        .unwrap_or_default()
}

/// Write the whole settings file; failures are ignored (best-effort).
fn save_settings(s: &Settings) {
    let Some(path) = settings_path() else {
        return;
    };
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let _ = write_settings(&path, s);
}

/// Replace the settings file. A file that cannot be understood, say after a
/// typo in a manual edit, was loaded as defaults, so it is kept next to the
/// new one instead of being lost.
fn write_settings(path: &Path, s: &Settings) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(s)?;
    let unreadable = match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<Settings>(&text).is_err(),
        // Also a file in another encoding, such as UTF-16.
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    };
    if unreadable {
        std::fs::copy(path, path.with_extension("json.invalid"))?;
    }
    // Written aside first, so that a crash cannot leave half a file.
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, json)?;
    std::fs::rename(&partial, path)
}

pub fn load_active_cluster() -> Option<String> {
    load_settings()
        .active_cluster
        .filter(|name| !name.is_empty())
}

pub fn save_active_cluster(context: &str) {
    let mut settings = load_settings();
    settings.active_cluster = Some(context.to_string());
    save_settings(&settings);
}

pub fn load_expanded_navigator(context: &str) -> Vec<String> {
    load_settings()
        .expanded_navigator
        .remove(context)
        .unwrap_or_default()
}

pub fn save_expanded_navigator(context: &str, groups: &[String]) {
    let mut settings = load_settings();
    settings
        .expanded_navigator
        .insert(context.to_string(), groups.to_vec());
    save_settings(&settings);
}

/// Read a panel's width, clamping old or manually edited settings to safe bounds.
pub fn load_panel_width(kind: PanelKind) -> u16 {
    kind.width(&load_settings().panel_widths)
}

/// Save one panel without overwriting widths changed elsewhere.
pub fn save_panel_width(kind: PanelKind, width: u16) {
    let mut settings = load_settings();
    kind.set_width(&mut settings.panel_widths, width);
    save_settings(&settings);
}

impl Settings {
    /// The interface that the user wants. The web view only if the user has
    /// decided for it.
    fn interface(&self) -> Interface {
        match self.native_offer_answered {
            true => self.interface,
            false => Interface::Native,
        }
    }
}

pub fn load_interface() -> Interface {
    load_settings().interface()
}

/// Counts from the next start on.
pub fn save_interface(interface: Interface) {
    let mut settings = load_settings();
    settings.interface = interface;
    settings.native_offer_answered = true;
    // The choice says what is deprecated.
    settings.web_notice_answered = true;
    save_settings(&settings);
}

pub fn is_web_notice_answered() -> bool {
    load_settings().web_notice_answered
}

/// Podscope does not say again that the web view is deprecated.
pub fn answer_web_notice() {
    let mut settings = load_settings();
    settings.web_notice_answered = true;
    save_settings(&settings);
}

/// Read the persisted theme; missing file or corrupt JSON falls back to dark.
pub fn load_theme() -> Theme {
    load_settings().theme
}

/// Persist the theme, keeping every other settings section intact.
pub fn save_theme(theme: Theme) {
    let mut s = load_settings();
    s.theme = theme;
    save_settings(&s);
}

/// Read the persisted cost-monitoring settings (defaults when unset).
pub fn load_cost() -> CostSettings {
    let s = load_settings();
    if s.cost.provider.is_empty() {
        // A file written before the cost section existed, or an empty value.
        CostSettings::new()
    } else {
        s.cost
    }
}

/// Persist the cost-monitoring settings, keeping every other section intact.
pub fn save_cost(cost: &CostSettings) {
    let mut s = load_settings();
    s.cost = cost.clone();
    save_settings(&s);
}

pub fn load_debug_image() -> Option<String> {
    load_settings().debug_image
}

pub fn save_debug_image(image: &str) {
    let mut s = load_settings();
    s.debug_image = Some(image.to_string());
    save_settings(&s);
}

pub fn load_updates() -> UpdateSettings {
    load_settings().updates
}

fn change_updates(change: impl FnOnce(&mut UpdateSettings)) {
    let mut s = load_settings();
    change(&mut s.updates);
    save_settings(&s);
}

pub fn save_check_for_updates(check_on_start: bool) {
    change_updates(|updates| updates.check_on_start = check_on_start);
}

/// Say nothing about `version`, only about a newer one.
pub fn skip_update(version: &str) {
    change_updates(|updates| updates.skipped_version = Some(version.to_string()));
}

/// Say nothing about updates on the day `today`.
pub fn snooze_updates(today: &str) {
    change_updates(|updates| updates.snoozed_on = Some(today.to_string()));
}

/// The names of the two API keys in Windows Credential Manager.
const OPENAI_KEY: &str = "Podscope: OpenAI-compatible API key";
const ANTHROPIC_KEY: &str = "Podscope: Anthropic API key";

fn api_keys(ai: &mut AiSettings) -> [(&'static str, &mut String); 2] {
    [
        (OPENAI_KEY, &mut ai.openai.api_key),
        (ANTHROPIC_KEY, &mut ai.anthropic.api_key),
    ]
}

/// Move the keys that an earlier version left in the settings file. One that
/// cannot be stored stays, so that it is not lost. True if any was moved.
fn move_keys(store: &dyn KeyStore, ai: &mut AiSettings) -> bool {
    let mut moved = false;
    for (name, key) in api_keys(ai) {
        if !key.is_empty() && store.write(name, key).is_ok() {
            key.clear();
            moved = true;
        }
    }
    moved
}

/// Fill in the stored keys, except where the file still has one.
fn fill_keys(store: &dyn KeyStore, ai: &mut AiSettings) {
    for (name, key) in api_keys(ai) {
        if key.is_empty() {
            *key = store.read(name).ok().flatten().unwrap_or_default();
        }
    }
}

/// Store the keys that differ from `before`. The others are left alone: a key
/// that could not be read looks empty, but must not be removed for that.
fn store_changed_keys(
    store: &dyn KeyStore,
    before: &AiSettings,
    ai: &AiSettings,
) -> Result<(), String> {
    let (mut before, mut ai) = (before.clone(), ai.clone());
    for ((name, key), (_, old)) in api_keys(&mut ai).into_iter().zip(api_keys(&mut before)) {
        if key != old {
            store.write(name, key.trim())?;
        }
    }
    Ok(())
}

/// Read the persisted AI settings (defaults when unset), with the API keys
/// from Windows Credential Manager.
pub fn load_ai() -> AiSettings {
    let mut s = load_settings();
    if move_keys(&CredentialManager, &mut s.ai) {
        save_settings(&s);
    }
    fill_keys(&CredentialManager, &mut s.ai);
    s.ai
}

/// Persist the AI settings except the API keys, keeping every other section
/// intact.
pub fn save_ai(ai: &AiSettings) {
    let mut s = load_settings();
    let in_file = std::mem::replace(&mut s.ai, ai.clone());
    s.ai.openai.api_key = in_file.openai.api_key;
    s.ai.anthropic.api_key = in_file.anthropic.api_key;
    save_settings(&s);
}

/// Persist the API keys that were changed since `before`.
pub fn save_ai_keys(before: &AiSettings, ai: &AiSettings) -> Result<(), String> {
    store_changed_keys(&CredentialManager, before, ai)?;
    // One that could not be moved out of the file earlier is replaced as well.
    let mut s = load_settings();
    let mut left = false;
    if ai.openai.api_key != before.openai.api_key {
        left |= !std::mem::take(&mut s.ai.openai.api_key).is_empty();
    }
    if ai.anthropic.api_key != before.anthropic.api_key {
        left |= !std::mem::take(&mut s.ai.anthropic.api_key).is_empty();
    }
    if left {
        save_settings(&s);
    }
    Ok(())
}

/// Read the per-cluster display preferences (display name + icon color).
pub fn load_cluster_prefs() -> HashMap<String, ClusterPref> {
    load_settings().cluster_prefs
}

/// Set (or replace) the display preference of one context.
pub fn save_cluster_pref(context: &str, pref: ClusterPref) {
    let mut s = load_settings();
    s.cluster_prefs.insert(context.to_string(), pref);
    save_settings(&s);
}

/// Drop the display preference of one context (used by "Reset Icon" and when
/// a cluster is removed).
pub fn remove_cluster_pref(context: &str) {
    let mut s = load_settings();
    s.cluster_prefs.remove(context);
    save_settings(&s);
}

/// Read the selected columns for one resource page, if the user has customized it.
pub fn load_table_columns(page_key: &str) -> Option<Vec<String>> {
    load_settings().table_columns.get(page_key).cloned()
}

/// Persist the selected columns for one resource page.
pub fn save_table_columns(page_key: &str, columns: &[String]) {
    let mut s = load_settings();
    s.table_columns
        .insert(page_key.to_string(), columns.to_vec());
    save_settings(&s);
}

/// Read user-defined widths for one resource page.
pub fn load_table_column_widths(page_key: &str) -> HashMap<String, u16> {
    load_settings()
        .table_column_widths
        .get(page_key)
        .cloned()
        .unwrap_or_default()
}

/// Persist user-defined widths for one resource page.
pub fn save_table_column_widths(page_key: &str, widths: &HashMap<String, u16>) {
    let mut s = load_settings();
    s.table_column_widths
        .insert(page_key.to_string(), widths.clone());
    save_settings(&s);
}

fn hotbar_slots_or_legacy(slots: Vec<Option<String>>, pages: Vec<String>) -> Vec<Option<String>> {
    if slots.is_empty() {
        pages.into_iter().map(Some).collect()
    } else {
        slots
    }
}

/// Pin a command to the first free Hotbar slot, growing the bar to 64 slots.
/// Duplicate pins are ignored.
pub fn pin_hotbar_command(slots: &mut Vec<Option<String>>, command: String) -> bool {
    if slots
        .iter()
        .any(|slot| slot.as_deref() == Some(command.as_str()))
    {
        return false;
    }
    if let Some(slot) = slots.iter_mut().find(|slot| slot.is_none()) {
        *slot = Some(command);
        return true;
    }
    if slots.len() >= 64 {
        return false;
    }
    slots.push(Some(command));
    true
}

/// Place a dragged navigator command in a Hotbar slot. Existing slots swap;
/// new commands only fill an empty slot so a drop cannot silently replace one.
pub fn place_hotbar_page(slots: &mut Vec<Option<String>>, target: usize, page: String) -> bool {
    if target >= 64 {
        return false;
    }
    if let Some(source) = slots
        .iter()
        .position(|slot| slot.as_deref() == Some(page.as_str()))
    {
        if source == target {
            return false;
        }
        if slots.len() <= target {
            slots.resize(target + 1, None);
        }
        slots.swap(source, target);
        while slots.last().is_some_and(Option::is_none) {
            slots.pop();
        }
        return true;
    }
    if target < slots.len() && slots[target].is_some() {
        return false;
    }
    if slots.len() <= target {
        slots.resize(target + 1, None);
    }
    slots[target] = Some(page);
    true
}

/// Read Hotbar slots, migrating the previous flat page list on first load.
pub fn load_hotbar_slots() -> Vec<Option<String>> {
    let s = load_settings();
    hotbar_slots_or_legacy(s.hotbar_slots, s.hotbar_pages)
}

/// Persist Hotbar slots while keeping the legacy flat list synchronized for
/// downgrade/readability compatibility.
pub fn save_hotbar_slots(slots: &[Option<String>]) {
    let mut slots = slots.to_vec();
    while slots.last().is_some_and(Option::is_none) {
        slots.pop();
    }
    let mut s = load_settings();
    s.hotbar_pages = slots.iter().filter_map(Clone::clone).collect();
    s.hotbar_slots = slots;
    save_settings(&s);
}

pub fn load_hotbar_bank() -> usize {
    load_settings().hotbar_bank
}

pub fn save_hotbar_bank(bank: usize) {
    let mut s = load_settings();
    s.hotbar_bank = bank;
    save_settings(&s);
}

pub fn load_keyboard_shortcuts() -> HashMap<String, String> {
    load_settings().keyboard_shortcuts
}

pub fn save_keyboard_shortcuts(shortcuts: &HashMap<String, String>) {
    let mut s = load_settings();
    s.keyboard_shortcuts = shortcuts.clone();
    save_settings(&s);
}

/// Read the kubeconfig files registered through "Add kubeconfig".
pub fn load_additional_kubeconfigs() -> Vec<String> {
    load_settings().additional_kubeconfigs
}

/// Persist the registered kubeconfig file paths.
pub fn save_additional_kubeconfigs(paths: &[String]) {
    let mut s = load_settings();
    s.additional_kubeconfigs = paths.to_vec();
    save_settings(&s);
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{
        hotbar_slots_or_legacy, pin_hotbar_command, place_hotbar_page, BackgroundPrompt, PanelKind,
        PanelWidths, PromptShortcut, Settings,
    };

    #[test]
    fn updates_are_looked_for_unless_turned_off() {
        let read = |json| serde_json::from_str::<Settings>(json).unwrap().updates;
        assert!(read(r#"{"theme":"dark"}"#).check_on_start);
        assert!(read(r#"{"updates":{"skipped_version":"0.2.0"}}"#).check_on_start);
        assert!(!read(r#"{"updates":{"check_on_start":false}}"#).check_on_start);
    }

    #[test]
    fn the_interface_is_native_unless_the_user_decided_for_the_web_view() {
        let read = |json| serde_json::from_str::<Settings>(json).unwrap();
        for json in [
            // As version 0.2 saves it for those who never chose.
            r#"{"theme":"light","interface":"web","native_offer_answered":false}"#,
            r#"{"theme":"light","interface":"native","native_offer_answered":true}"#,
            r#"{"theme":"light"}"#,
            r#"{"theme":"light","interface":"vulkan"}"#,
            r#"{"theme":"light","interface":"Native"}"#,
            r#"{"theme":"light","interface":null}"#,
            r#"{"theme":"light","interface":{"name":"native"}}"#,
        ] {
            let settings = read(json);
            assert_eq!(settings.interface(), super::Interface::Native, "{json}");
            assert_eq!(settings.theme, super::Theme::Light, "the rest is kept");
        }
        // Chosen, or "No thanks" to the native one, which looks the same.
        let settings = read(r#"{"interface":"web","native_offer_answered":true}"#);
        assert_eq!(settings.interface(), super::Interface::Web);
        assert!(!settings.web_notice_answered);
        let saved = serde_json::to_string(&settings).unwrap();
        assert_eq!(read(&saved).interface(), super::Interface::Web);
    }

    #[test]
    fn the_debug_image_is_kept_and_older_files_have_none() {
        let old: Settings = serde_json::from_str(r#"{"theme": "light"}"#).unwrap();
        assert!(old.debug_image.is_none() && old.theme == super::Theme::Light);
        let settings = Settings {
            debug_image: Some("alpine:3".into()),
            ..Default::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        let read: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(read.debug_image.as_deref(), Some("alpine:3"));
    }

    #[test]
    fn settings_without_table_columns_remain_compatible() {
        let settings: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert!(settings.table_columns.is_empty());
        assert!(settings.table_column_widths.is_empty());
        assert!(settings.hotbar_pages.is_empty());
        assert!(settings.hotbar_slots.is_empty());
        assert_eq!(settings.hotbar_bank, 0);
        assert!(settings.keyboard_shortcuts.is_empty());
        assert!(settings.ai.prompt_shortcuts.is_empty());
        assert!(settings.ai.background_prompts.is_empty());
        assert!(settings.ai.ai_cli_executable.is_empty());
    }

    #[test]
    fn existing_ai_profiles_preserve_field_names_values_and_defaults() {
        let input = r#"{
            "ai": {
                "provider": "anthropic",
                "chat_mode": "agent",
                "openai": { "base-url": "https://example.test/v1", "api-key": "test-key", "model-ids": "one,two", "max-output-tokens": 512 },
                "anthropic": { "api-key": "test-anthropic", "model": "model-a", "max-output-tokens": 1024 },
                "ai_cli_executable": "assistant.exe"
            },
            "active_cluster": "home"
        }"#;
        let settings: Settings = serde_json::from_str(input).unwrap();
        assert_eq!(settings.ai.provider, super::ProviderKind::Anthropic);
        assert_eq!(settings.ai.chat_mode, super::ChatMode::Agent);
        assert_eq!(settings.ai.openai.base_url, "https://example.test/v1");
        assert_eq!(settings.ai.openai.max_output_tokens, Some(512));
        assert_eq!(settings.ai.anthropic.model, "model-a");
        assert_eq!(settings.ai.anthropic.temperature, None);
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["ai"]["provider"], "anthropic");
        assert_eq!(json["ai"]["chat_mode"], "agent");
        assert_eq!(json["ai"]["openai"]["api-key"], "test-key");
        assert_eq!(json["ai"]["anthropic"]["max-output-tokens"], 1024);
        assert_eq!(json["ai"]["ai_cli_executable"], "assistant.exe");
        assert_eq!(json["active_cluster"], "home");
    }

    /// Keys by name; writing fails when `locked`.
    #[derive(Default)]
    struct Store {
        keys: std::cell::RefCell<HashMap<String, String>>,
        locked: bool,
    }

    impl super::KeyStore for Store {
        fn read(&self, name: &str) -> Result<Option<String>, String> {
            if self.locked {
                return Err("locked".to_string());
            }
            Ok(self.keys.borrow().get(name).cloned())
        }

        fn write(&self, name: &str, key: &str) -> Result<(), String> {
            if self.locked {
                return Err("locked".to_string());
            }
            if key.is_empty() {
                self.keys.borrow_mut().remove(name);
            } else {
                self.keys.borrow_mut().insert(name.into(), key.into());
            }
            Ok(())
        }
    }

    #[test]
    fn keys_move_out_of_the_settings_file_unless_they_would_be_lost() {
        let old = r#"{"ai": {"openai": {"api-key": "one"}, "anthropic": {"model": "m"}}}"#;
        let store = Store::default();
        let mut settings: Settings = serde_json::from_str(old).unwrap();
        assert!(super::move_keys(&store, &mut settings.ai));
        assert!(!super::move_keys(&store, &mut settings.ai));
        let file = serde_json::to_string(&settings).unwrap();
        assert!(!file.contains("one") && !file.contains("api-key"), "{file}");
        super::fill_keys(&store, &mut settings.ai);
        assert_eq!(settings.ai.openai.api_key, "one");
        assert_eq!(settings.ai.anthropic.api_key, "");

        let locked = Store {
            locked: true,
            ..Default::default()
        };
        let mut settings: Settings = serde_json::from_str(old).unwrap();
        assert!(!super::move_keys(&locked, &mut settings.ai));
        super::fill_keys(&locked, &mut settings.ai);
        assert_eq!(settings.ai.openai.api_key, "one");
        assert!(serde_json::to_string(&settings).unwrap().contains("one"));
    }

    #[test]
    fn only_changed_keys_are_stored() {
        let store = Store::default();
        let before = super::AiSettings::default();
        let mut ai = before.clone();
        ai.anthropic.api_key = " two ".to_string();
        super::store_changed_keys(&store, &before, &ai).unwrap();
        assert_eq!(store.keys.borrow()[super::ANTHROPIC_KEY], "two");

        // Shown as empty because it could not be read, and saved like that.
        super::store_changed_keys(&store, &before, &before).unwrap();
        assert_eq!(store.keys.borrow().len(), 1);
        super::store_changed_keys(&store, &ai, &before).unwrap();
        assert!(store.keys.borrow().is_empty());
    }

    #[test]
    fn navigator_expansion_and_active_cluster_round_trip_per_context() {
        let empty: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(empty.active_cluster, None);
        assert!(empty.expanded_navigator.is_empty());
        let mut settings = Settings {
            active_cluster: Some("home".to_string()),
            ..Default::default()
        };
        settings.expanded_navigator.insert(
            "home".to_string(),
            vec!["Workloads".to_string(), "cr-folder:example.io".to_string()],
        );
        settings
            .expanded_navigator
            .insert("dev".to_string(), vec!["Network".to_string()]);
        let decoded: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(decoded.active_cluster.as_deref(), Some("home"));
        assert_eq!(
            decoded.expanded_navigator["home"],
            vec!["Workloads", "cr-folder:example.io"]
        );
        assert_eq!(decoded.expanded_navigator["dev"], vec!["Network"]);
        assert!(!decoded.expanded_navigator.contains_key("other"));
    }

    #[test]
    fn panel_widths_default_round_trip_and_clamp_independently() {
        let mut settings: Settings =
            serde_json::from_str(r#"{"panel_widths":{"sidebar":300}}"#).unwrap();
        assert_eq!(
            settings.panel_widths,
            PanelWidths {
                sidebar: 300,
                details: 520,
                ai: 400
            }
        );
        PanelKind::Details.set_width(&mut settings.panel_widths, 900);
        PanelKind::Ai.set_width(&mut settings.panel_widths, 10);
        PanelKind::Sidebar.set_width(&mut settings.panel_widths, u16::MAX);
        let decoded: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            decoded.panel_widths,
            PanelWidths {
                sidebar: 600,
                details: 900,
                ai: 280
            }
        );
        let edited: Settings = serde_json::from_str(r#"{"panel_widths":{"details":10}}"#).unwrap();
        assert_eq!(PanelKind::Details.width(&edited.panel_widths), 280);
    }

    #[test]
    fn table_column_preferences_round_trip() {
        let mut settings = Settings::default();
        settings.table_columns.insert(
            "page:Pods".to_string(),
            vec!["Ready".to_string(), "Age".to_string()],
        );
        settings.ai.prompt_shortcuts.push(PromptShortcut {
            label: "Summarize".to_string(),
            prompt: "Summarize the current cluster health".to_string(),
        });
        settings.ai.background_prompts.push(BackgroundPrompt {
            id: "cmd-health".to_string(),
            label: "Check cluster health".to_string(),
            prompt: "Inspect recent events and unhealthy workloads".to_string(),
        });
        settings.ai.ai_cli_executable = "claude.exe".to_string();
        settings.hotbar_pages.push("page:Pods".to_string());
        settings.hotbar_slots = vec![Some("page:Pods".to_string()), None];
        settings.hotbar_bank = 2;
        settings
            .keyboard_shortcuts
            .insert("page:Pods".to_string(), "Ctrl+Alt+P".to_string());
        settings.table_column_widths.insert(
            "page:Pods".to_string(),
            HashMap::from([("name".to_string(), 240)]),
        );
        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: Settings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.table_columns, settings.table_columns);
        assert_eq!(decoded.table_column_widths, settings.table_column_widths);
        assert_eq!(decoded.ai.prompt_shortcuts, settings.ai.prompt_shortcuts);
        assert_eq!(
            decoded.ai.background_prompts,
            settings.ai.background_prompts
        );
        assert_eq!(decoded.ai.ai_cli_executable, settings.ai.ai_cli_executable);
        assert_eq!(decoded.hotbar_pages, settings.hotbar_pages);
        assert_eq!(decoded.hotbar_slots, settings.hotbar_slots);
        assert_eq!(decoded.hotbar_bank, settings.hotbar_bank);
        assert_eq!(decoded.keyboard_shortcuts, settings.keyboard_shortcuts);
    }

    #[test]
    fn legacy_flat_hotbar_settings_migrate_to_slots() {
        let slots = hotbar_slots_or_legacy(
            Vec::new(),
            vec!["page:Pods".to_string(), "page:Nodes".to_string()],
        );
        assert_eq!(
            slots,
            vec![
                Some("page:Pods".to_string()),
                Some("page:Nodes".to_string())
            ]
        );
    }

    #[test]
    fn dragging_hotbar_items_swaps_and_adds_without_overwriting() {
        let mut slots = vec![
            Some("page:Pods".to_string()),
            None,
            Some("page:Nodes".to_string()),
        ];
        assert!(place_hotbar_page(&mut slots, 1, "page:Pods".to_string()));
        assert_eq!(slots[0], None);
        assert_eq!(slots[1].as_deref(), Some("page:Pods"));
        assert_eq!(slots[2].as_deref(), Some("page:Nodes"));
        assert!(!place_hotbar_page(
            &mut slots,
            1,
            "page:Deployments".to_string()
        ));
        assert!(place_hotbar_page(
            &mut slots,
            3,
            "page:Deployments".to_string()
        ));
        assert_eq!(slots[3].as_deref(), Some("page:Deployments"));
    }

    #[test]
    fn placing_into_an_earlier_slot_preserves_later_pins() {
        let mut slots = vec![
            None,
            Some("page:Pods".to_string()),
            None,
            Some("page:Nodes".to_string()),
            Some("background-prompt:health".to_string()),
        ];
        assert!(place_hotbar_page(&mut slots, 0, "page:Nodes".to_string()));
        assert_eq!(slots[0].as_deref(), Some("page:Nodes"));
        assert_eq!(slots[3], None);
        assert_eq!(slots[4].as_deref(), Some("background-prompt:health"));
        assert!(place_hotbar_page(&mut slots, 2, "page:Jobs".to_string()));
        assert_eq!(slots[2].as_deref(), Some("page:Jobs"));
        assert_eq!(slots[4].as_deref(), Some("background-prompt:health"));
    }

    #[test]
    fn background_commands_pin_once_and_respect_hotbar_limit() {
        let mut slots = vec![Some("page:Pods".to_string()), None];
        assert!(pin_hotbar_command(
            &mut slots,
            "background-prompt:health".to_string()
        ));
        assert!(!pin_hotbar_command(
            &mut slots,
            "background-prompt:health".to_string()
        ));
        assert_eq!(slots[1].as_deref(), Some("background-prompt:health"));

        let mut full = (0..64)
            .map(|i| Some(format!("cmd-{i}")))
            .collect::<Vec<_>>();
        assert!(!pin_hotbar_command(
            &mut full,
            "background-prompt:extra".to_string()
        ));
        assert_eq!(full.len(), 64);
    }

    #[test]
    fn saving_keeps_a_copy_of_a_file_that_could_not_be_read() {
        use super::{write_settings, Settings};
        let dir = std::env::temp_dir().join(format!("podscope-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let copy = dir.join("settings.json.invalid");

        let broken = r#"{"theme": "light", "ai": {"key": "secret"},}"#;
        std::fs::write(&path, broken).unwrap();
        write_settings(&path, &Settings::default()).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), broken);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(serde_json::from_str::<Settings>(&saved).is_ok());

        // Windows tools can save a text file as UTF-16.
        let utf16: Vec<u8> = "{}".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let utf16 = [&[0xff, 0xfe], utf16.as_slice()].concat();
        std::fs::write(&path, &utf16).unwrap();
        write_settings(&path, &Settings::default()).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), utf16);

        // A readable file is simply replaced.
        std::fs::remove_file(&copy).unwrap();
        write_settings(&path, &Settings::default()).unwrap();
        assert!(!copy.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
