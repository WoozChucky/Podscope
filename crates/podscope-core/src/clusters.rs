//! The cluster manager: how clusters are shown, and removing them.

use std::path::{Path, PathBuf};

use crate::k8s::{self, ContextInfo};
use crate::read_only;
use crate::settings::locks::Lock;
use crate::settings::{self, ClusterPref};
use crate::workspace::ViewCloseAction;

/// The icon color to start from when none is set.
pub const DEFAULT_COLOR: &str = "#7aa2f7";

/// The name a cluster is shown with: its own, or else that of its context.
pub fn display_name(context: &str, pref: Option<&ClusterPref>) -> String {
    pref.and_then(|p| p.display_name.clone())
        .unwrap_or_else(|| context.to_string())
}

/// The color a color picker starts with.
pub fn initial_color(color: Option<String>) -> String {
    color
        .filter(|c| is_hex_color(c))
        .unwrap_or_else(|| DEFAULT_COLOR.to_string())
}

/// Everything the remove dialog needs about one context.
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

impl RemoveTarget {
    /// Whether to ask which context takes over as the current one.
    pub fn can_choose_current(&self) -> bool {
        self.is_current && !self.other_contexts.is_empty()
    }

    /// What removing the context means for the user.
    pub fn consequence(&self) -> &'static str {
        if self.internal {
            "This context came from a kubeconfig pasted into Podscope. To use it again, paste it again."
        } else {
            "Other tools that read this file, such as kubectl, will no longer have this context."
        }
    }
}

/// What the remove dialog shows for `context`. Reads its kubeconfig.
pub fn remove_target(context: &ContextInfo, all: &[ContextInfo]) -> RemoveTarget {
    let is_own = |dir: PathBuf| context.file.starts_with(dir);
    let current = k8s::file_current_context(&context.file);
    let others = all.iter().filter(|other| other.name != context.name);
    let others = others.filter(|other| other.file == context.file);
    RemoveTarget {
        context: context.name.clone(),
        source_label: context.file.to_string_lossy().to_string(),
        internal: settings::kubeconfigs_dir().is_some_and(is_own),
        is_current: current.as_deref() == Some(context.name.as_str()),
        other_contexts: others.map(|other| other.name.clone()).collect(),
    }
}

/// Takes a context out of its kubeconfig. Returns the added file it came from
/// if that has no contexts any more, so that it need not be read again.
pub fn remove_context(
    context: &ContextInfo,
    new_current: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    k8s::remove_context_from_kubeconfig(&context.file, &context.name, new_current)
        .map_err(|e| format!("{e:#}"))?;
    let is_empty = |file: &PathBuf| {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let config = kube::config::Kubeconfig::from_yaml(&text);
        config.map_or(true, |config| config.contexts.is_empty())
    };
    Ok(context.source.clone().filter(is_empty))
}

/// Says what is wrong with a pasted kubeconfig, if anything.
pub fn check_pasted(text: &str, known: &[ContextInfo]) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("Paste a kubeconfig YAML first.".into());
    }
    let config = kube::config::Kubeconfig::from_yaml(text)
        .map_err(|e| format!("Invalid kubeconfig: {e}"))?;
    if config.contexts.is_empty() {
        return Err("The pasted kubeconfig contains no contexts.".into());
    }
    let is_known = |name: &str| known.iter().any(|context| context.name == name);
    match config.contexts.iter().find(|new| is_known(&new.name)) {
        Some(taken) => Err(format!(
            "There already is a context named \"{}\". Rename it in the text and add it again.",
            taken.name
        )),
        None => Ok(()),
    }
}

/// Writes a pasted kubeconfig to the folder of the app, so that the user's own
/// file is left alone.
pub fn store_pasted(text: &str) -> Result<PathBuf, String> {
    let dir = settings::kubeconfigs_dir().ok_or("Cannot determine the kubeconfigs folder.")?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let nanos = now.map(|now| now.as_nanos()).unwrap_or(0);
    let process = std::process::id();
    let path = dir.join(format!("{process}-{nanos}-pasted-kubeconfig.yaml"));
    std::fs::write(&path, text.trim())
        .map_err(|e| format!("Failed to write the kubeconfig file: {e}"))?;
    Ok(path)
}

/// Adds kubeconfig files to those that are read.
pub fn register_files(files: &[PathBuf]) {
    let mut paths = settings::load_additional_kubeconfigs();
    let known = paths.len();
    for file in files {
        let file = file.to_string_lossy().to_string();
        if !paths.contains(&file) {
            paths.push(file);
        }
    }
    if paths.len() != known {
        settings::save_additional_kubeconfigs(&paths);
    }
}

/// Stops reading an added kubeconfig. The file is not touched.
pub fn forget_file(file: &Path) {
    let mut paths = settings::load_additional_kubeconfigs();
    paths.retain(|path| Path::new(path) != file);
    settings::save_additional_kubeconfigs(&paths);
}

/// True when the string is a `#rrggbb` hex color (what color pickers
/// produce and the settings keep).
fn is_hex_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit())
}

pub const ADD_KUBECONFIG: &str = "Add kubeconfig";

/// The ways to add a kubeconfig.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AddKubeconfig {
    Paste,
    /// Choose files that stay where they are.
    Files,
}

impl AddKubeconfig {
    pub const ALL: [Self; 2] = [Self::Paste, Self::Files];

    pub fn label(self) -> &'static str {
        match self {
            Self::Paste => "Add kubeconfig by pasting",
            Self::Files => "Add kubeconfig from filesystem",
        }
    }
}

/// The title of the window to choose files in.
pub const PICK_FILES: &str = "Sync file(s)";
/// What takes an added file that cannot be used away.
pub const FORGET_FILE: &str = "Remove from Podscope";
pub const FORGET_FILE_TIP: &str = "Stop using this kubeconfig file. It stays on disk.";

/// A command in the menu of a cluster.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClusterCommand {
    /// Its name and color.
    Settings,
    /// Make it read-only, or allow changes again.
    Lock,
    Remove,
    PickColor,
    ResetColor,
    CloseTab(u64),
    CloseTabs(u64, ViewCloseAction),
}

/// One line in the menu of a cluster.
#[derive(Clone, Debug, PartialEq)]
pub enum ClusterEntry {
    Item(&'static str, ClusterCommand),
    Separator,
    Submenu(&'static str, Vec<(&'static str, ClusterCommand)>),
}

/// The menu of a cluster. With `tab`, the id of its tab, it is the menu of that
/// tab and can close it. Without a `lock`, that cannot be changed.
pub fn cluster_menu(tab: Option<u64>, lock: Option<Lock>) -> Vec<ClusterEntry> {
    use ClusterCommand::*;
    use ClusterEntry::*;
    let mut menu = vec![
        Item("Cluster settings…", Settings),
        Item("Remove cluster…", Remove),
        Separator,
        Submenu(
            "Appearance",
            vec![
                ("Change icon color…", PickColor),
                ("Reset icon color", ResetColor),
            ],
        ),
    ];
    if let Some(lock) = lock {
        let label = match lock.is_read_only() {
            true => read_only::ALLOW_LABEL,
            false => read_only::LOCK_LABEL,
        };
        menu.insert(1, Item(label, ClusterCommand::Lock));
    }
    if let Some(id) = tab {
        menu.extend([
            Separator,
            Item("Close tab", CloseTab(id)),
            Item("Close other tabs", CloseTabs(id, ViewCloseAction::Others)),
            Item(
                "Close tabs to the left",
                CloseTabs(id, ViewCloseAction::Left),
            ),
            Item(
                "Close tabs to the right",
                CloseTabs(id, ViewCloseAction::Right),
            ),
            Item("Close all tabs", CloseTabs(id, ViewCloseAction::All)),
        ]);
    }
    menu
}

pub const PASTE_TITLE: &str = "Paste a kubeconfig";
/// What becomes of the text, before and after the folder it is saved in.
pub const PASTE_HELP: (&str, &str) = (
    "Podscope saves it as a new file in ",
    " and does not change your own kubeconfig.",
);
pub const PASTE_PLACEHOLDER: &str = "apiVersion: v1\nkind: Config\n…";

/// Where pasted kubeconfigs are saved, to show.
pub fn paste_folder() -> String {
    let dir = settings::kubeconfigs_dir();
    dir.map(|dir| dir.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub const REMOVE_TITLE: &str = "Remove cluster";
/// The question around the context and the file it is in.
pub const REMOVE_QUESTION: (&str, &str, &str) =
    ("Remove ", " from ", "? The cluster itself is not changed.");
pub const CHOOSE_CURRENT: &str = "It is the file's current context. Use this one instead:";
pub const NO_CURRENT: &str = "None";

pub const NAME_LABEL: &str = "Display name";
pub const NAME_HELP: &str = "Leave empty to show the context name.";
pub const COLOR_LABEL: &str = "Icon color";
pub const RESET_COLOR_TIP: &str = "Remove the custom color";

/// The title of the dialog for the name and color of a cluster.
pub fn settings_title(name: &str) -> String {
    format!("Settings for {name}")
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

    #[test]
    fn a_pasted_kubeconfig_needs_new_contexts() {
        let text = "contexts:\n- name: dev\n  context: {cluster: a, user: b}\n";
        let known = ContextInfo {
            name: "dev".into(),
            namespace: None,
            server: None,
            source: None,
            file: PathBuf::new(),
        };
        assert_eq!(check_pasted(text, &[]), Ok(()));
        let problem = |text: &str| check_pasted(text, std::slice::from_ref(&known)).unwrap_err();
        assert!(problem(text).contains("already is a context named \"dev\""));
        assert!(problem("  ").starts_with("Paste"));
        assert!(problem("contexts: []").contains("no contexts"));
        assert!(problem("contexts: [").starts_with("Invalid"));
    }

    #[test]
    fn an_unusable_color_starts_from_the_default() {
        assert_eq!(initial_color(Some("#112233".into())), "#112233");
        assert_eq!(initial_color(Some("red".into())), DEFAULT_COLOR);
        assert_eq!(initial_color(None), DEFAULT_COLOR);
    }

    #[test]
    fn a_cluster_without_a_name_is_shown_as_its_context() {
        let mut pref = ClusterPref::default();
        assert_eq!(display_name("dev", None), "dev");
        assert_eq!(display_name("dev", Some(&pref)), "dev");
        pref.display_name = Some("Development".to_string());
        assert_eq!(display_name("dev", Some(&pref)), "Development");
    }

    #[test]
    fn only_the_current_context_needs_a_successor() {
        let mut target = RemoveTarget {
            context: "dev".to_string(),
            source_label: "config".to_string(),
            internal: false,
            is_current: true,
            other_contexts: vec!["test".to_string()],
        };
        assert!(target.can_choose_current());
        assert!(target.consequence().contains("kubectl"));
        target.other_contexts.clear();
        assert!(!target.can_choose_current());
        target.internal = true;
        assert!(target.consequence().contains("paste it again"));
    }

    #[test]
    fn only_the_menu_of_a_tab_closes_tabs() {
        let closes = |entry: &ClusterEntry| {
            use ClusterCommand::{CloseTab, CloseTabs};
            matches!(entry, ClusterEntry::Item(_, CloseTab(7) | CloseTabs(7, _)))
        };
        let count =
            |menu: Vec<ClusterEntry>| (menu.len(), menu.iter().filter(|e| closes(e)).count());
        assert_eq!(count(cluster_menu(None, None)), (4, 0));
        assert_eq!(count(cluster_menu(Some(7), None)), (10, 5));
        assert_eq!(count(cluster_menu(None, Some(Lock::Open))), (5, 0));
    }
}
