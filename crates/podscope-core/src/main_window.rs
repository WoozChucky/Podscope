//! The main window around the pages: open clusters and their tabs, the hotbar,
//! the dock, the palette and the dialogs about clusters.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use keyboard_types::{Code, Key, Modifiers};
use podscope_ai as ai;
use podscope_kube::copy;

use crate::ask_ai::Around;
use crate::background_prompts::{PromptForm, PromptFormMessage};
use crate::clusters::{self, AddKubeconfig, ClusterCommand, RemoveTarget};
use crate::discovery::{self, NavEntry};
use crate::dock::{Dock, DockMenuAction, DockRequest, DockTab, DockTabKind};
use crate::interface::{Interface, Start};
use crate::k8s::{self, ClusterConn, ContextInfo, Contexts, Problem};
use crate::links;
use crate::model::{Context, Model};
use crate::navigation::{self, HotbarCommand, TabView};
use crate::notice;
use crate::page::Page;
use crate::palette::{
    self, BuiltInShortcut, Item, ItemKind, Palette, PaletteMessage, PaletteRow, ShortcutEdit,
};
use crate::read_only::LockDialog;
use crate::rows;
use crate::settings::locks::{is_same_server, locks, Lock};
use crate::settings::{self, AiSettings, BackgroundPrompt, ClusterPref, PromptShortcut, Theme};
use crate::workspace::{
    restore_views, returned_windows, AskAiRequest, AskSeed, ConnState, DetachedViewState,
    SeparateWindow, Tab, ViewCloseAction,
};

/// How many places one page of the hotbar has.
pub const HOTBAR_BANK: usize = 8;

/// The work of changing a lock.
const LOCK: &str = "lock";

/// A dialog of the window. At most one is open.
#[derive(Clone, PartialEq)]
pub enum Dialog {
    PasteKubeconfig {
        error: Option<String>,
        is_busy: bool,
    },
    RemoveCluster {
        target: RemoveTarget,
        /// The context that takes over as the current one of the file.
        new_current: Option<String>,
        error: Option<String>,
        is_busy: bool,
    },
    /// Name and color of the cluster with this context.
    ClusterSettings {
        context: String,
        /// The name as it is typed.
        name: String,
    },
    IconColor(String),
    Lock(LockDialog),
    BackgroundPrompts {
        shortcuts: Vec<PromptShortcut>,
        has_provider: bool,
        form: PromptForm,
    },
}

/// The Ask AI drawer, as the window sees it.
#[derive(Clone, Default, PartialEq)]
pub struct Ask {
    pub is_open: bool,
    /// The drawer stays once it was opened, so that a reply goes on while it is
    /// closed.
    pub was_opened: bool,
    /// The latest question from elsewhere in the window.
    pub seed: Option<AskAiRequest>,
    /// The latest question to answer without opening the drawer.
    pub background: Option<AskAiRequest>,
    /// Goes up each time the saved prompts are to be shown.
    pub show_prompts: u64,
    last_id: u64,
}

impl Ask {
    fn open(&mut self) {
        self.is_open = true;
        self.was_opened = true;
    }

    fn next(&mut self, seed: AskSeed) -> Option<AskAiRequest> {
        self.last_id += 1;
        Some(AskAiRequest {
            id: self.last_id,
            message: seed.message,
            instruction: seed.instruction,
            resource: seed.resource,
        })
    }
}

#[derive(Default)]
pub struct MainWindow {
    pub contexts: Vec<ContextInfo>,
    pub problems: Vec<Problem>,
    pub tabs: Vec<Tab>,
    /// The place of the tab in front.
    pub active: usize,
    pub prefs: HashMap<String, ClusterPref>,
    pub theme: Theme,
    pub dock: Dock,
    pub hotbar: Vec<Option<String>>,
    pub shortcuts: HashMap<String, String>,
    pub prompts: Vec<BackgroundPrompt>,
    /// The palette, if it is open.
    pub palette: Option<Palette>,
    pub dialog: Option<Dialog>,
    pub ask: Ask,
    /// Whether this build has more than one interface.
    pub can_choose_interface: bool,
    /// A window for pages of the main one. It has only their tabs.
    pub is_separate: bool,
    /// The open groups of the navigator, by context.
    expanded: HashMap<String, Vec<String>>,
    hotbar_bank: usize,
    ai_runs: usize,
    /// What the first cluster shows instead of the Overview.
    first_page: Option<Page>,
    /// The cluster to open again at the next start.
    saved_cluster: Option<String>,
    has_read_contexts: bool,
}

pub enum WindowMessage {
    // Clusters
    Contexts(Contexts),
    OpenCluster(String),
    SelectCluster(u64),
    CloseCluster(u64),
    /// Closes several tabs around the one with this id.
    CloseClusters(u64, ViewCloseAction),
    Connection(u64, ConnState),
    Namespaces(u64, Vec<String>),
    /// The kinds the cluster offers, or `None` if it did not tell.
    Discovered(u64, ClusterConn, Option<Vec<NavEntry>>),
    PickNamespaces(Vec<String>),

    // Kubeconfigs and how clusters look
    AddKubeconfig(AddKubeconfig),
    PasteKubeconfig(String),
    Pasted(Result<PathBuf, String>),
    AddFiles(Vec<PathBuf>),
    ForgetFile(PathBuf),
    AskToRemove(String),
    CanRemove(RemoveTarget),
    /// Another context takes over as the current one of the file.
    ChooseCurrent(Option<String>),
    /// Removes the cluster of the dialog.
    Remove,
    /// The added file that has no contexts any more, if any.
    Removed(String, Result<Option<PathBuf>, String>),
    EditCluster(String),
    PickColor(String),
    /// The name in the dialog changed. It is not saved yet.
    TypeName(String),
    /// Gives the cluster of the dialog the name that was typed.
    SaveName,
    Rename(String, String),
    Color(String, Option<String>),
    /// Asks whether this cluster is to be read-only, or is not to be any more.
    AskToLock(String),
    /// The answer.
    Lock(Lock),
    LockSaved(Result<(), String>),
    /// Another cluster is read-only now, or one is not any more.
    LocksChanged,
    /// Runs a command of the menu of this cluster.
    Cluster(String, ClusterCommand),
    CloseDialog,

    // Pages of the cluster in front. `true` is the right side, which is the
    // only one without a split.
    ShowPage(Page),
    /// Opens or closes a group of the navigator.
    ToggleGroup(String),
    ShowViewTab(bool, Page),
    CloseViewTab(bool, Page),
    CloseViewTabs(bool, Page, ViewCloseAction),
    MoveViewTab {
        from_right: bool,
        to_right: bool,
        page: Page,
    },
    ToggleSplit,
    FocusSide(bool),
    /// The share of the left side, for the cluster tab with this id.
    SplitRatio(u64, f64),
    OpenSeparateWindow,
    /// The window for the pages of this tab is there.
    Separated(u64, DetachedViewState),
    Returned(Vec<SeparateWindow>),
    /// How clusters look was changed in the main window.
    Prefs(HashMap<String, ClusterPref>),

    // Hotbar, palette and theme
    TogglePin(String),
    PlaceInHotbar(usize, Page),
    ShowHotbarBank(usize),
    SetShortcut(String, Option<String>),
    /// Opens or closes the palette.
    Palette(bool),
    InPalette(PaletteMessage),
    Run(ItemKind),
    ToggleTheme,

    // Dock
    OpenDock(DockRequest),
    SelectDockTab(u64),
    CloseDockTab(u64),
    DockMenu(DockMenuAction),
    MinimizeDock(bool),
    DockHeight(f64),

    // Ask AI
    OpenAsk,
    CloseAsk,
    ShowPrompts,
    AskAbout(AskSeed),
    AiRuns(usize),
    BackgroundPrompts(Box<AiSettings>),
    /// Something in the dialog for them.
    InPrompts(PromptFormMessage),
    RunPrompt(String),
    /// Runs the prompt with this id.
    RunSavedPrompt(String),
    /// Whether an AI provider is set up for the prompt.
    CanRunPrompt(String, bool),
    SavePrompt {
        /// The prompt to change instead of adding one.
        id: Option<String>,
        label: String,
        prompt: String,
        pin: bool,
    },
    DeletePrompt(String),
}

impl HotbarCommand {
    /// What a click on it does. Nothing if it is missing.
    pub fn message(&self) -> Option<WindowMessage> {
        let show = self.page.clone().map(M::ShowPage);
        show.or_else(|| self.prompt_id.clone().map(M::RunSavedPrompt))
    }
}

pub enum WindowRequest {
    OpenUrl(&'static str),
    OpenWindow(Box<SeparateWindow>),
    /// Offers a restart with this interface, in the About window.
    ChooseInterface(Interface),
    /// Lets the user choose kubeconfigs, for [`WindowMessage::AddFiles`].
    PickKubeconfigs,
    /// What is shown of any cluster in any window may be out of date.
    LocksChanged,
}

type Cx = Context<MainWindow>;
use WindowMessage as M;

impl MainWindow {
    /// The window as it was left the last time.
    pub fn from_settings(start: &Start) -> Self {
        Self {
            first_page: start.page.clone(),
            can_choose_interface: start.running.is_some(),
            prefs: settings::load_cluster_prefs(),
            theme: settings::load_theme(),
            hotbar: settings::load_hotbar_slots(),
            hotbar_bank: settings::load_hotbar_bank(),
            shortcuts: settings::load_keyboard_shortcuts(),
            prompts: settings::load_ai().background_prompts,
            saved_cluster: settings::load_active_cluster(),
            ..Self::default()
        }
    }

    /// The state of the window for pages that are taken out of this one.
    pub fn separate(&self, window: SeparateWindow) -> Self {
        let id = window.tab_id;
        let mut tabs = Vec::new();
        restore_views(&mut tabs, window);
        // The tab that the pages come back to.
        tabs[0].id = id;
        Self {
            tabs,
            prefs: self.prefs.clone(),
            theme: self.theme,
            is_separate: true,
            ..Self::default()
        }
    }

    // ------------------------------------------------------- to draw it ---

    /// The title of the window, which the taskbar shows.
    pub fn title(&self) -> String {
        match self.tab().filter(|_| self.is_separate) {
            Some(tab) => tab.detached_views().window_title(&tab.context),
            None => {
                let context = self.tab().map(|tab| self.cluster_name(&tab.context));
                navigation::window_title(context, self.page().map(Page::title))
            }
        }
    }

    /// Whether the window has no use any more: a separate one has no sidebar to
    /// open another page with.
    pub fn is_done(&self) -> bool {
        self.is_separate && self.tab().is_none_or(|tab| tab.view_tabs.is_empty())
    }

    /// The cluster in front.
    pub fn tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    /// The page to see in the active side, if any is open.
    pub fn page(&self) -> Option<&Page> {
        self.tab().and_then(Tab::open_page)
    }

    pub fn connection(&self) -> Option<&ClusterConn> {
        self.tab().and_then(Tab::connection)
    }

    /// Every dock tab, also of the clusters in the back, with the connection of
    /// its cluster. They all go on while they are not shown: a shell ends with
    /// its tab.
    pub fn dock_panes(&self) -> Vec<(DockTab, Option<ClusterConn>)> {
        let panes = self.dock.tabs.iter().map(|dock_tab| {
            let tab = self.tabs.iter().find(|tab| tab.context == dock_tab.context);
            (dock_tab.clone(), tab.and_then(Tab::connection).cloned())
        });
        panes.collect()
    }

    /// What the Ask AI panel has to know.
    pub fn around_ask(&self) -> Around {
        let tab = self.tab().cloned();
        let conn = self.connection().cloned();
        let (context, namespaces, nav_history) = tab
            .map(|tab| (tab.context, tab.namespaces, tab.nav_history))
            .unwrap_or_default();
        Around {
            conn,
            context,
            namespaces,
            nav_history,
            ask: self.ask.clone(),
        }
    }

    /// The name a cluster is shown with.
    pub fn cluster_name(&self, context: &str) -> String {
        clusters::display_name(context, self.prefs.get(context))
    }

    pub fn tab_views(&self) -> Vec<TabView> {
        let views = self.tabs.iter().enumerate().map(|(place, tab)| TabView {
            id: tab.id,
            context: tab.context.clone(),
            display: self.cluster_name(&tab.context),
            color: self.prefs.get(&tab.context).and_then(|p| p.color.clone()),
            active: place == self.active,
        });
        views.collect()
    }

    /// The state of each context for its dot in the sidebar.
    pub fn cluster_states(&self) -> Vec<(String, &'static str)> {
        let state = |context: &ContextInfo| {
            let tab = self.tabs.iter().find(|tab| tab.context == context.name);
            let state = match tab.map(|tab| &tab.conn) {
                None => "unknown",
                Some(ConnState::Connected { .. }) => "ok",
                Some(ConnState::Failed(_)) => "error",
                Some(_) => "notice",
            };
            (context.name.clone(), state)
        };
        self.contexts.iter().map(state).collect()
    }

    /// Whether the kinds of the cluster in front are still being looked up.
    pub fn is_discovering(&self) -> bool {
        self.tab().is_some_and(|tab| {
            let is_off = matches!(tab.conn, ConnState::Disconnected | ConnState::Failed(_));
            !tab.discovery_done && !is_off
        })
    }

    /// The groups of the navigator that are open.
    pub fn expanded(&self) -> &[String] {
        let context = self.tab().map(|tab| &tab.context);
        let expanded = context.and_then(|context| self.expanded.get(context));
        expanded.map_or(&[], Vec::as_slice)
    }

    pub fn discovery(&self) -> &[NavEntry] {
        self.tab().map_or(&[], |tab| &tab.discovery)
    }

    pub fn commands(&self) -> Vec<Item> {
        let contexts = self.contexts.iter().map(|context| context.name.clone());
        let contexts: Vec<String> = contexts.collect();
        palette::all_items(
            &contexts,
            self.discovery(),
            self.theme,
            self.can_choose_interface,
        )
    }

    pub fn pinned(&self) -> Vec<String> {
        self.hotbar.iter().flatten().cloned().collect()
    }

    pub fn is_page_pinned(&self) -> bool {
        let key = self.page().map(palette::page_key);
        key.is_some() && self.hotbar.contains(&key)
    }

    pub fn hotbar_banks(&self) -> usize {
        self.hotbar.len().max(1).div_ceil(HOTBAR_BANK)
    }

    /// The part of the hotbar to see.
    pub fn hotbar_bank(&self) -> usize {
        self.hotbar_bank.min(self.hotbar_banks() - 1)
    }

    /// The places of the hotbar to see. What this cluster does not have keeps
    /// its place, and can be removed.
    pub fn hotbar_commands(&self) -> Vec<Option<HotbarCommand>> {
        let items = self.commands();
        let first = self.hotbar_bank() * HOTBAR_BANK;
        let command = |place: usize| {
            let key = self.hotbar.get(first + place)?.as_ref()?;
            Some(self.hotbar_command(key, &items))
        };
        (0..HOTBAR_BANK).map(command).collect()
    }

    fn hotbar_command(&self, key: &str, items: &[Item]) -> HotbarCommand {
        let mut command = HotbarCommand {
            key: key.to_string(),
            label: palette::missing_label(key),
            icon: "?",
            page: None,
            prompt_id: None,
        };
        if let Some(id) = key.strip_prefix(PROMPT_KEY) {
            if let Some(prompt) = self.prompts.iter().find(|prompt| prompt.id == id) {
                command.label = prompt.label.clone();
                command.icon = "✦";
                command.prompt_id = Some(prompt.id.clone());
            }
            return command;
        }
        for item in items {
            let ItemKind::Page(page) = &item.kind else {
                continue;
            };
            if palette::page_key(page) == key {
                let label = &item.label;
                command.label = label.strip_prefix("Go to ").unwrap_or(label).to_string();
                command.icon = item.icon;
                command.page = Some(page.clone());
                break;
            }
        }
        command
    }

    /// The color to start from when the user picks one for a cluster.
    pub fn cluster_color(&self, context: &str) -> String {
        let pref = self.prefs.get(context);
        clusters::initial_color(pref.and_then(|pref| pref.color.clone()))
    }

    /// The commands to see in the palette.
    pub fn palette_rows(&self) -> Vec<PaletteRow> {
        let Some(palette) = &self.palette else {
            return Vec::new();
        };
        let is_pinned = |key: &str| self.hotbar.iter().flatten().any(|pinned| pinned == key);
        let shortcut = |key: &str| self.shortcuts.get(key).cloned();
        palette.rows(&self.commands(), is_pinned, shortcut)
    }

    /// Whether the command whose shortcut is being changed has one.
    pub fn has_shortcut(&self, edit: &ShortcutEdit) -> bool {
        self.shortcuts.contains_key(&edit.command)
    }

    /// Why a prompt cannot run in the background now.
    pub fn prompt_problem(&self, has_provider: bool) -> Option<&'static str> {
        if self.connection().is_none() {
            Some("Connect to a cluster before starting a background AI run.")
        } else if !has_provider {
            Some("Configure an AI provider before starting a background run.")
        } else if self.ai_runs > 0 {
            Some("An AI run is already active. Stop it before starting another.")
        } else {
            None
        }
    }

    /// What a key does wherever the focus is.
    pub fn shortcut(&self, code: Code, key: Key, modifiers: Modifiers) -> Option<WindowMessage> {
        match palette::built_in_shortcut(code, modifiers) {
            Some(BuiltInShortcut::Palette) => return Some(M::Palette(self.palette.is_none())),
            Some(BuiltInShortcut::Prompts) => return Some(M::ShowPrompts),
            None => {}
        }
        let chord = palette::shortcut_from_key(key, modifiers)?;
        let (command, _) = self.shortcuts.iter().find(|(_, value)| **value == chord)?;
        let mut items = self.commands().into_iter();
        let item = items.find(|item| palette::item_key(&item.kind) == *command)?;
        Some(M::Run(item.kind))
    }

    // ------------------------------------------------------- to change it ---

    fn tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    fn tab_by_id(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    fn read_contexts(&self, cx: &mut Cx) {
        cx.start("contexts", |out| async move {
            if let Some(contexts) = blocking(k8s::load_contexts).await {
                out.send(M::Contexts(contexts));
            }
        });
    }

    fn set_contexts(&mut self, found: Contexts, cx: &mut Cx) {
        self.problems = found.problems;
        self.contexts = found.list;
        if !self.has_read_contexts {
            self.has_read_contexts = true;
            let saved = self.saved_cluster.clone();
            let first = first_cluster(saved, found.current, &self.contexts);
            if let Some(name) = first.filter(|_| self.tabs.is_empty()) {
                self.open_cluster(name, cx);
                if let Some(page) = self.first_page.take() {
                    self.tabs[0] = Tab {
                        page: page.clone(),
                        nav_history: vec![page.title()],
                        view_tabs: vec![page],
                        ..self.tabs[0].clone()
                    };
                }
            }
            return;
        }
        let front = self.tab().map(|tab| tab.id);
        let contexts = &self.contexts;
        self.tabs.retain(|tab| {
            let is_there = contexts.iter().any(|context| is_same(context, tab));
            if !is_there {
                cx.stop_for(CONNECT, tab.id);
            }
            is_there
        });
        let place = self.tabs.iter().position(|tab| Some(tab.id) == front);
        let last = self.tabs.len().saturating_sub(1);
        self.active = place.unwrap_or(self.active.min(last));
    }

    fn open_cluster(&mut self, name: String, cx: &mut Cx) {
        if let Some(place) = self.tabs.iter().position(|tab| tab.context == name) {
            self.active = place;
            if matches!(self.tabs[place].conn, ConnState::Failed(_)) {
                self.connect(place, cx);
            }
            return;
        }
        let expanded = self.expanded.entry(name.clone());
        expanded.or_insert_with(|| settings::load_expanded_navigator(&name));
        self.tabs.push(Tab::new(name));
        self.active = self.tabs.len() - 1;
        self.connect(self.active, cx);
    }

    fn connect(&mut self, place: usize, cx: &mut Cx) {
        let tab = &mut self.tabs[place];
        let mut contexts = self.contexts.iter();
        let Some(context) = contexts.find(|c| c.name == tab.context).cloned() else {
            let missing = "The context is no longer in the kubeconfig".to_string();
            tab.conn = ConnState::Failed(missing);
            return;
        };
        tab.conn = ConnState::Connecting;
        let id = tab.id;
        cx.start_for(CONNECT, id, move |out| async move {
            let conn = match k8s::connect(&context).await {
                Ok(conn) => conn,
                Err(e) => {
                    out.send(M::Connection(id, ConnState::Failed(format!("{e:#}"))));
                    return;
                }
            };
            out.send(M::Connection(
                id,
                ConnState::Connected { conn: conn.clone() },
            ));
            let namespaces = async {
                if let Ok(list) = rows::list_namespaces(&conn.client).await {
                    out.send(M::Namespaces(id, list));
                }
            };
            // Without the kinds the fixed part of the sidebar still works.
            let kinds = async {
                let found = discovery::fetch_for_connection(&conn.client, &conn.discovery).await;
                out.send(M::Discovered(id, conn.clone(), found.ok()));
            };
            tokio::join!(namespaces, kinds);
        });
    }

    fn close_clusters(&mut self, id: u64, action: Option<ViewCloseAction>, cx: &mut Cx) {
        let Some(place) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let front = self.tab().map(|tab| tab.id);
        let mut index = 0;
        self.tabs.retain(|tab| {
            let closes = match action {
                None => index == place,
                Some(ViewCloseAction::All) => true,
                Some(ViewCloseAction::Others) => index != place,
                Some(ViewCloseAction::Left) => index < place,
                Some(ViewCloseAction::Right) => index > place,
            };
            index += 1;
            if closes {
                cx.stop_for(CONNECT, tab.id);
                self.dock.leave(&tab.context);
            }
            !closes
        });
        // The tab of a menu comes to the front. A closed one makes room for
        // its neighbor.
        let front = if action.is_some() { Some(id) } else { front };
        let kept = self.tabs.iter().position(|tab| Some(tab.id) == front);
        self.active = kept.unwrap_or(place.min(self.tabs.len().saturating_sub(1)));
    }

    fn change_pref(&mut self, name: String, cx: &mut Cx, change: impl FnOnce(&mut ClusterPref)) {
        let mut pref = self.prefs.remove(&name).unwrap_or_default();
        change(&mut pref);
        if pref == ClusterPref::default() {
            cx.save(move || settings::remove_cluster_pref(&name));
        } else {
            self.prefs.insert(name.clone(), pref.clone());
            cx.save(move || settings::save_cluster_pref(&name, pref));
        }
    }

    fn paste(&mut self, text: String, cx: &mut Cx) {
        let Some(Dialog::PasteKubeconfig { error, is_busy }) = &mut self.dialog else {
            return;
        };
        if *is_busy {
            return;
        }
        *error = clusters::check_pasted(&text, &self.contexts).err();
        if error.is_some() {
            return;
        }
        *is_busy = true;
        cx.start("paste", |out| async move {
            let stored = blocking(move || clusters::store_pasted(&text)).await;
            out.send(M::Pasted(stored.unwrap_or_else(|| Err(FAILED.into()))));
        });
    }

    fn add_files(&mut self, files: Vec<PathBuf>, cx: &mut Cx) {
        cx.save(move || clusters::register_files(&files));
        self.read_contexts(cx);
    }

    fn ask_to_remove(&mut self, name: String, cx: &mut Cx) {
        let contexts = self.contexts.clone();
        cx.start("remove dialog", move |out| async move {
            let target = blocking(move || {
                let context = contexts.iter().find(|context| context.name == name)?;
                Some(clusters::remove_target(context, &contexts))
            });
            if let Some(target) = target.await.flatten() {
                out.send(M::CanRemove(target));
            }
        });
    }

    fn remove(&mut self, cx: &mut Cx) {
        let Some(Dialog::RemoveCluster {
            target,
            new_current,
            error,
            is_busy,
        }) = &mut self.dialog
        else {
            return;
        };
        if *is_busy {
            return;
        }
        let name = target.context.clone();
        let Some(context) = self.contexts.iter().find(|c| c.name == name).cloned() else {
            *error = Some("Context not found — reload and try again.".into());
            return;
        };
        (*error, *is_busy) = (None, true);
        let new_current = new_current.clone();
        cx.start("remove", move |out| async move {
            let work = move || clusters::remove_context(&context, new_current.as_deref());
            let result = blocking(work).await;
            out.send(M::Removed(
                name,
                result.unwrap_or_else(|| Err(FAILED.into())),
            ));
        });
    }

    fn removed(&mut self, name: String, result: Result<Option<PathBuf>, String>, cx: &mut Cx) {
        let is_shown = matches!(&self.dialog,
            Some(Dialog::RemoveCluster { target, .. }) if target.context == name);
        let empty_file = match result {
            Ok(empty_file) => empty_file,
            Err(e) => {
                if let Some(Dialog::RemoveCluster { error, is_busy, .. }) =
                    self.dialog.as_mut().filter(|_| is_shown)
                {
                    (*error, *is_busy) = (Some(e), false);
                }
                return;
            }
        };
        if is_shown {
            self.dialog = None;
        }
        if let Some(file) = empty_file {
            cx.save(move || clusters::forget_file(&file));
        }
        self.change_pref(name, cx, |pref| *pref = ClusterPref::default());
        self.read_contexts(cx);
    }

    /// Runs a command of the menu of a cluster.
    fn run_cluster_command(&mut self, context: String, command: ClusterCommand, cx: &mut Cx) {
        let message = match command {
            ClusterCommand::Settings => M::EditCluster(context),
            ClusterCommand::Lock => M::AskToLock(context),
            ClusterCommand::Remove => M::AskToRemove(context),
            ClusterCommand::PickColor => M::PickColor(context),
            ClusterCommand::ResetColor => M::Color(context, None),
            ClusterCommand::CloseTab(id) => M::CloseCluster(id),
            ClusterCommand::CloseTabs(id, action) => M::CloseClusters(id, action),
        };
        self.update(message, cx);
    }

    /// The address of the API server of a context, if it is known.
    fn server(&self, context: &str) -> Option<&str> {
        let mut tabs = self.tabs.iter().filter(|tab| tab.context == context);
        let connected = tabs.find_map(Tab::connection);
        connected.map(|conn| conn.server.as_str()).or_else(|| {
            let known = self.contexts.iter().find(|known| known.name == context)?;
            known.server.as_deref()
        })
    }

    /// Whether the cluster can be changed. Without a known address, it cannot
    /// be locked either.
    pub fn lock(&self, context: &str) -> Option<Lock> {
        Some(locks().drawn(self.server(context)?))
    }

    pub fn is_read_only(&self, context: &str) -> bool {
        self.lock(context).is_some_and(Lock::is_read_only)
    }

    fn ask_to_lock(&mut self, context: &str) {
        let Some(server) = self.server(context).map(str::to_string) else {
            return;
        };
        let is_same = |other: &str| {
            let other = self.server(other);
            other.is_some_and(|other| is_same_server(other, &server))
        };
        let others = self.contexts.iter().map(|other| other.name.as_str());
        let others = others.filter(|other| *other != context && is_same(other));
        let locks_it = !locks().of(&server).is_read_only();
        let shells = self.dock.tabs.iter();
        let shells = shells.filter(|tab| tab.kind == DockTabKind::Terminal);
        let shells = shells.filter(|tab| is_same(&tab.context)).count();
        let copies = copy::list().into_iter();
        let copies = copies.filter(|copy| is_same_server(&copy.request.server, &server));
        let copies = copies.count();
        self.dialog = Some(Dialog::Lock(LockDialog {
            name: self.cluster_name(context),
            others: others.map(|other| self.cluster_name(other)).collect(),
            locks: locks_it,
            shells: if locks_it { shells } else { 0 },
            copies: if locks_it { copies } else { 0 },
            unreadable: locks().problem(),
            server,
            error: None,
            is_busy: false,
        }));
    }

    /// The names of all contexts that lead to this API server.
    fn names_of(&self, server: &str) -> Vec<String> {
        let listed = self.contexts.iter().map(|context| &context.name);
        let open = self.tabs.iter().map(|tab| &tab.context);
        let is_same = |name: &&String| {
            let of_it = self.server(name);
            of_it.is_some_and(|of_it| is_same_server(of_it, server))
        };
        listed.chain(open).filter(is_same).cloned().collect()
    }

    fn set_lock(&mut self, lock: Lock, cx: &mut Cx) {
        let Some(Dialog::Lock(dialog)) = &mut self.dialog else {
            return;
        };
        if dialog.is_busy {
            return;
        }
        (dialog.error, dialog.is_busy) = (None, true);
        let server = dialog.server.clone();
        let names = self.names_of(&server);
        cx.start(LOCK, move |out| async move {
            // These can take long, and the user agreed to it.
            if lock.is_read_only() {
                copy::stop_on(&server);
            }
            // Half of a change can be worse than all of it.
            while lock.is_read_only() && notice::is_changing(&names) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let saved = blocking(move || locks().set(&server, lock)).await;
            out.send(M::LockSaved(match saved {
                Some(saved) => saved.map_err(|e| format!("This could not be saved: {e}")),
                None => Err(FAILED.into()),
            }));
        });
    }

    fn edit_cluster(&mut self, context: String) {
        let pref = self.prefs.get(&context);
        let name = pref.and_then(|pref| pref.display_name.clone());
        self.dialog = Some(Dialog::ClusterSettings {
            context,
            name: name.unwrap_or_default(),
        });
    }

    fn save_name(&mut self, cx: &mut Cx) {
        let Some(Dialog::ClusterSettings { context, name }) = &self.dialog else {
            return;
        };
        let (context, name) = (context.clone(), name.trim().to_string());
        let pref = self.prefs.get(&context);
        let saved = pref.and_then(|pref| pref.display_name.as_deref());
        if saved.unwrap_or_default() != name {
            self.update(M::Rename(context, name), cx);
        }
    }

    fn update_palette(&mut self, message: PaletteMessage, cx: &mut Cx) {
        use PaletteMessage as P;
        let rows = self.palette_rows();
        let Some(palette) = &mut self.palette else {
            return;
        };
        match message {
            P::Search(query) => palette.search(query),
            P::Select(place) => palette.select(place),
            P::SelectNext => palette.select_next(rows.len()),
            P::SelectPrevious => palette.select_previous(rows.len()),
            P::RunSelected => {
                if let Some(row) = rows.into_iter().find(|row| row.is_selected) {
                    self.run_command(row.item.kind, cx);
                }
            }
            P::EditShortcut(place) => {
                palette.editing = rows.into_iter().nth(place).map(|row| ShortcutEdit {
                    command: palette::item_key(&row.item.kind),
                    label: row.item.label,
                    shortcut: row.shortcut.unwrap_or_default(),
                });
            }
            P::PressShortcut(shortcut) => {
                if let Some(edit) = &mut palette.editing {
                    edit.shortcut = shortcut;
                }
            }
            P::SaveShortcut => {
                if let Some(edit) = palette.editing.take() {
                    let shortcut = edit.shortcut.trim().to_string();
                    if !shortcut.is_empty() {
                        self.update(M::SetShortcut(edit.command, Some(shortcut)), cx);
                    }
                }
            }
            P::RemoveShortcut => {
                if let Some(edit) = palette.editing.take() {
                    self.update(M::SetShortcut(edit.command, None), cx);
                }
            }
            P::CancelShortcut => palette.editing = None,
        }
    }

    fn save_hotbar(&mut self, cx: &mut Cx) {
        while self.hotbar.last().is_some_and(Option::is_none) {
            self.hotbar.pop();
        }
        let slots = self.hotbar.clone();
        cx.save(move || settings::save_hotbar_slots(&slots));
    }

    fn toggle_pin(&mut self, key: String, cx: &mut Cx) {
        let pinned = self.hotbar.iter_mut();
        match pinned.into_iter().find(|slot| slot.as_ref() == Some(&key)) {
            Some(slot) => *slot = None,
            None => {
                settings::pin_hotbar_command(&mut self.hotbar, key);
            }
        }
        self.save_hotbar(cx);
    }

    fn save_prompts(&self, cx: &mut Cx) {
        let prompts = self.prompts.clone();
        cx.save(move || {
            let mut ai = settings::load_ai();
            ai.background_prompts = prompts;
            settings::save_ai(&ai);
        });
    }

    fn save_prompt(
        &mut self,
        id: Option<String>,
        label: String,
        prompt: String,
        pin: bool,
        cx: &mut Cx,
    ) {
        let (label, prompt) = (label.trim().to_string(), prompt.trim().to_string());
        if label.is_empty() || prompt.is_empty() {
            return;
        }
        let by_id = self.prompts.iter().position(|p| Some(&p.id) == id.as_ref());
        let existing = by_id.or_else(|| self.prompts.iter().position(|p| p.label == label));
        let place = existing.unwrap_or_else(|| {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            let stamp = now.map(|now| now.as_nanos()).unwrap_or_default();
            self.prompts.push(BackgroundPrompt {
                id: format!("cmd-{stamp:x}"),
                label: String::new(),
                prompt: String::new(),
            });
            self.prompts.len() - 1
        });
        let saved = &mut self.prompts[place];
        (saved.label, saved.prompt) = (label, prompt);
        let key = format!("{PROMPT_KEY}{}", saved.id);
        self.save_prompts(cx);
        if pin && settings::pin_hotbar_command(&mut self.hotbar, key) {
            self.save_hotbar(cx);
        }
    }

    fn delete_prompt(&mut self, id: String, cx: &mut Cx) {
        self.prompts.retain(|prompt| prompt.id != id);
        self.save_prompts(cx);
        let key = Some(format!("{PROMPT_KEY}{id}"));
        for slot in self.hotbar.iter_mut().filter(|slot| **slot == key) {
            *slot = None;
        }
        self.save_hotbar(cx);
    }

    fn run_command(&mut self, command: ItemKind, cx: &mut Cx) {
        self.palette = None;
        match command {
            ItemKind::Page(page) => self.update(M::ShowPage(page), cx),
            ItemKind::Cluster(name) => self.open_cluster(name, cx),
            ItemKind::ToggleTheme => self.update(M::ToggleTheme, cx),
            ItemKind::ToggleSplit => self.update(M::ToggleSplit, cx),
            ItemKind::AskAi => self.update(M::OpenAsk, cx),
            ItemKind::RunPromptInBackground => {
                cx.start("prompts", |out| async move {
                    if let Some(ai) = blocking(settings::load_ai).await {
                        out.send(M::BackgroundPrompts(Box::new(ai)));
                    }
                });
            }
            ItemKind::Interface(interface) => {
                cx.request(WindowRequest::ChooseInterface(interface));
            }
            ItemKind::ReportProblem => cx.request(WindowRequest::OpenUrl(links::REPORT_PROBLEM)),
            ItemKind::SuggestFeature => cx.request(WindowRequest::OpenUrl(links::SUGGEST_FEATURE)),
        }
    }

    /// Remembers the cluster in front for the next start.
    fn remember_cluster(&mut self, cx: &mut Cx) {
        if self.is_separate {
            return;
        }
        let front = self.tab().map(|tab| tab.context.clone());
        if front.is_some() && front != self.saved_cluster {
            self.saved_cluster = front.clone();
            cx.save(move || settings::save_active_cluster(&front.unwrap_or_default()));
        }
    }
}

impl Model for MainWindow {
    type Message = WindowMessage;
    type Request = WindowRequest;

    fn start(&mut self, cx: &mut Cx) {
        if self.is_separate {
            return;
        }
        self.read_contexts(cx);
        cx.start("returned windows", |out| async move {
            while out.send(M::Returned(returned_windows().await)) {}
        });
        // Another Podscope can change them too.
        cx.start("locks", |out| async move {
            let mut known = None;
            loop {
                let now = blocking(|| locks().known()).await;
                if known.is_some() && now != known && !out.send(M::LocksChanged) {
                    return;
                }
                known = now;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        cx.start("ai runs", |out| async move {
            let mut last = 0;
            loop {
                let runs = ai::list_runs().len();
                if runs != last && !out.send(M::AiRuns(runs)) {
                    return;
                }
                last = runs;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }

    fn update(&mut self, message: WindowMessage, cx: &mut Cx) {
        match message {
            M::Contexts(found) => self.set_contexts(found, cx),
            M::OpenCluster(name) => self.open_cluster(name, cx),
            M::ToggleGroup(name) => {
                let Some(context) = self.tab().map(|tab| tab.context.clone()) else {
                    return;
                };
                let expanded = self.expanded.entry(context.clone()).or_default();
                navigation::toggle_group(expanded, &name);
                let expanded = expanded.clone();
                cx.save(move || settings::save_expanded_navigator(&context, &expanded));
            }
            M::SelectCluster(id) => {
                let place = self.tabs.iter().position(|tab| tab.id == id);
                self.active = place.unwrap_or(self.active);
            }
            M::CloseCluster(id) => self.close_clusters(id, None, cx),
            M::CloseClusters(id, action) => self.close_clusters(id, Some(action), cx),
            M::Connection(id, conn) => {
                if let Some(tab) = self.tab_by_id(id) {
                    tab.conn = conn;
                }
            }
            M::Namespaces(id, namespaces) => {
                if let Some(tab) = self.tab_by_id(id) {
                    tab.namespaces = namespaces;
                }
            }
            M::Discovered(id, conn, kinds) => {
                let tab = self.tab_by_id(id);
                if let Some(tab) = tab.filter(|tab| tab.connection() == Some(&conn)) {
                    tab.discovery = kinds.unwrap_or_else(|| std::mem::take(&mut tab.discovery));
                    tab.discovery_done = true;
                }
            }
            M::PickNamespaces(namespaces) => {
                if let Some(tab) = self.tab_mut() {
                    tab.ns_filter = namespaces;
                }
            }

            M::AddKubeconfig(AddKubeconfig::Files) => cx.request(WindowRequest::PickKubeconfigs),
            M::AddKubeconfig(AddKubeconfig::Paste) => {
                self.dialog = Some(Dialog::PasteKubeconfig {
                    error: None,
                    is_busy: false,
                });
            }
            M::PasteKubeconfig(text) => self.paste(text, cx),
            M::Pasted(Ok(file)) => {
                if matches!(self.dialog, Some(Dialog::PasteKubeconfig { .. })) {
                    self.dialog = None;
                }
                self.add_files(vec![file], cx);
            }
            M::Pasted(Err(e)) => {
                if let Some(Dialog::PasteKubeconfig { error, is_busy }) = &mut self.dialog {
                    (*error, *is_busy) = (Some(e), false);
                }
            }
            M::AddFiles(files) => self.add_files(files, cx),
            M::ForgetFile(file) => {
                cx.save(move || clusters::forget_file(&file));
                self.read_contexts(cx);
            }
            M::AskToRemove(name) => self.ask_to_remove(name, cx),
            M::CanRemove(target) => {
                self.dialog = Some(Dialog::RemoveCluster {
                    target,
                    new_current: None,
                    error: None,
                    is_busy: false,
                });
            }
            M::ChooseCurrent(name) => {
                if let Some(Dialog::RemoveCluster { new_current, .. }) = &mut self.dialog {
                    *new_current = name;
                }
            }
            M::Remove => self.remove(cx),
            M::Removed(name, result) => self.removed(name, result, cx),
            M::EditCluster(name) => self.edit_cluster(name),
            M::TypeName(typed) => {
                if let Some(Dialog::ClusterSettings { name, .. }) = &mut self.dialog {
                    *name = typed;
                }
            }
            M::SaveName => self.save_name(cx),
            M::Cluster(context, command) => self.run_cluster_command(context, command, cx),
            M::PickColor(name) => self.dialog = Some(Dialog::IconColor(name)),
            M::Rename(name, display) => self.change_pref(name, cx, |pref| {
                pref.display_name = Some(display).filter(|display| !display.is_empty());
            }),
            M::Color(name, color) => self.change_pref(name, cx, |pref| pref.color = color),
            M::AskToLock(name) => self.ask_to_lock(&name),
            M::Lock(lock) => self.set_lock(lock, cx),
            M::LockSaved(saved) => {
                if let Some(Dialog::Lock(dialog)) = &mut self.dialog {
                    dialog.is_busy = false;
                    dialog.error = saved.err();
                    if dialog.error.is_none() {
                        self.dialog = None;
                    }
                }
                cx.request(WindowRequest::LocksChanged);
            }
            M::LocksChanged => cx.request(WindowRequest::LocksChanged),
            M::CloseDialog => {
                if matches!(self.dialog, Some(Dialog::Lock(_))) {
                    cx.stop(LOCK);
                }
                self.dialog = None;
            }

            M::ShowPage(page) => {
                if let Some(tab) = self.tab_mut() {
                    tab.visit(page);
                }
            }
            M::ShowViewTab(right, page) => {
                if let Some(tab) = self.tab_mut() {
                    tab.activate_view_page(right, page);
                }
            }
            M::CloseViewTab(right, page) => {
                if let Some(tab) = self.tab_mut() {
                    tab.close_view_page(right, &page);
                }
            }
            M::CloseViewTabs(right, page, action) => {
                if let Some(tab) = self.tab_mut() {
                    tab.close_view_pages(right, &page, action);
                }
            }
            M::MoveViewTab {
                from_right,
                to_right,
                page,
            } => {
                if let Some(tab) = self.tab_mut() {
                    tab.move_view_page(&page, from_right, to_right);
                }
            }
            M::ToggleSplit => {
                if let Some(tab) = self.tab_mut() {
                    tab.toggle_split();
                }
            }
            M::FocusSide(right) => {
                if let Some(tab) = self.tab_mut().filter(|tab| tab.split_page.is_some()) {
                    tab.split_active_right = right;
                }
            }
            M::SplitRatio(id, ratio) => {
                if let Some(tab) = self.tab_by_id(id) {
                    tab.set_split_ratio(ratio);
                }
            }
            M::OpenSeparateWindow => {
                if let Some(window) = self.tab().and_then(Tab::separate_window) {
                    cx.request(WindowRequest::OpenWindow(Box::new(window)));
                }
            }
            M::Separated(id, views) => {
                let tab = self.tab_by_id(id);
                if let Some(tab) = tab.filter(|tab| tab.detached_views() == views) {
                    tab.detach_view_groups();
                }
            }
            M::Returned(windows) => {
                for window in windows {
                    self.active = restore_views(&mut self.tabs, window);
                }
            }
            M::Prefs(prefs) => self.prefs = prefs,

            M::TogglePin(key) => self.toggle_pin(key, cx),
            M::PlaceInHotbar(place, page) => {
                let place = self.hotbar_bank() * HOTBAR_BANK + place;
                let key = palette::page_key(&page);
                if settings::place_hotbar_page(&mut self.hotbar, place, key) {
                    self.save_hotbar(cx);
                }
            }
            M::ShowHotbarBank(bank) => {
                self.hotbar_bank = bank;
                cx.save(move || settings::save_hotbar_bank(bank));
            }
            M::SetShortcut(command, shortcut) => {
                self.shortcuts.remove(&command);
                if let Some(shortcut) = shortcut {
                    self.shortcuts.retain(|_, value| *value != shortcut);
                    self.shortcuts.insert(command, shortcut);
                }
                let shortcuts = self.shortcuts.clone();
                cx.save(move || settings::save_keyboard_shortcuts(&shortcuts));
            }
            M::Palette(true) => {
                self.palette.get_or_insert_with(Palette::default);
            }
            M::Palette(false) => self.palette = None,
            M::InPalette(message) => self.update_palette(message, cx),
            M::Run(command) => self.run_command(command, cx),
            M::ToggleTheme => {
                let theme = match self.theme {
                    Theme::Dark => Theme::Light,
                    Theme::Light => Theme::Dark,
                };
                self.theme = theme;
                cx.save(move || settings::save_theme(theme));
            }

            M::OpenDock(DockRequest::Debug(container)) => {
                // It took a while to add, and another cluster can be in front.
                let context = container.context().to_string();
                if self.tabs.iter().any(|tab| tab.context == context) {
                    self.dock.open(&context, DockRequest::Debug(container));
                }
            }
            M::OpenDock(request) => {
                if let Some(tab) = self.tabs.get(self.active) {
                    self.dock.open(&tab.context, request);
                }
            }
            M::SelectDockTab(id) => self.dock.select(id),
            M::CloseDockTab(id) => self.dock.close(id),
            M::DockMenu(action) => {
                if let Some(tab) = self.tabs.get(self.active) {
                    self.dock.act(&tab.context, action);
                }
            }
            M::MinimizeDock(is_minimized) => self.dock.is_minimized = is_minimized,
            M::DockHeight(height) => self.dock.height = height,

            M::OpenAsk => self.ask.open(),
            M::CloseAsk => self.ask.is_open = false,
            M::ShowPrompts => {
                self.ask.open();
                self.ask.show_prompts += 1;
            }
            M::AskAbout(seed) => {
                self.ask.seed = self.ask.next(seed);
                self.ask.open();
            }
            M::AiRuns(runs) => self.ai_runs = runs,
            M::BackgroundPrompts(ai) => {
                self.dialog = Some(Dialog::BackgroundPrompts {
                    has_provider: ai::is_configured(&ai),
                    shortcuts: ai.prompt_shortcuts,
                    form: PromptForm::default(),
                });
            }
            M::InPrompts(message) => {
                if let Some(Dialog::BackgroundPrompts { form, .. }) = &mut self.dialog {
                    if let Some(next) = form.update(message) {
                        self.update(next, cx);
                    }
                }
            }
            M::RunSavedPrompt(id) => {
                let prompt = self.prompts.iter().find(|prompt| prompt.id == id);
                if let Some(prompt) = prompt.map(|prompt| prompt.prompt.clone()) {
                    self.update(M::RunPrompt(prompt), cx);
                }
            }
            M::RunPrompt(prompt) => {
                cx.start("prompt", |out| async move {
                    if let Some(ai) = blocking(settings::load_ai).await {
                        out.send(M::CanRunPrompt(prompt, ai::is_configured(&ai)));
                    }
                });
            }
            M::CanRunPrompt(prompt, has_provider) => {
                let message = prompt.trim().to_string();
                if message.is_empty() || self.prompt_problem(has_provider).is_some() {
                    return;
                }
                self.ask.background = self.ask.next(AskSeed {
                    message,
                    instruction: None,
                    resource: None,
                });
                self.ask.was_opened = true;
                if matches!(self.dialog, Some(Dialog::BackgroundPrompts { .. })) {
                    self.dialog = None;
                }
            }
            M::SavePrompt {
                id,
                label,
                prompt,
                pin,
            } => self.save_prompt(id, label, prompt, pin, cx),
            M::DeletePrompt(id) => self.delete_prompt(id, cx),
        }
        self.remember_cluster(cx);
    }
}

const CONNECT: &str = "connect";
/// How the hotbar names a saved prompt, before its id.
const PROMPT_KEY: &str = "background-prompt:";
const FAILED: &str = "Something went wrong. Please try again.";

/// Runs work that waits for files or the system. `None` if it crashed.
async fn blocking<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    tokio::task::spawn_blocking(work).await.ok()
}

/// The cluster to open at the start: the last one, or else the current context
/// of the kubeconfig, or else the first.
fn first_cluster(
    saved: Option<String>,
    current: Option<String>,
    contexts: &[ContextInfo],
) -> Option<String> {
    let is_there = |name: &String| contexts.iter().any(|context| context.name == *name);
    let last = saved.filter(is_there).or_else(|| current.filter(is_there));
    last.or_else(|| contexts.first().map(|context| context.name.clone()))
}

/// Whether `context` is the one `tab` was opened for. One of the same name can
/// be another cluster by now.
fn is_same(context: &ContextInfo, tab: &Tab) -> bool {
    let has_same_origin = |conn: &ClusterConn| {
        conn.context.source == context.source && conn.context.server == context.server
    };
    context.name == tab.context && tab.connection().is_none_or(has_same_origin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_container::DebugContainer;
    use crate::test_support::conn;

    fn context(name: &str) -> ContextInfo {
        ContextInfo {
            name: name.into(),
            namespace: None,
            server: None,
            source: None,
            file: "config".into(),
        }
    }

    fn contexts(names: &[&str]) -> WindowMessage {
        M::Contexts(Contexts {
            list: names.iter().copied().map(context).collect(),
            ..Contexts::default()
        })
    }

    /// A window with an open tab for each of these clusters.
    fn window(names: &[&str]) -> MainWindow {
        let mut window = MainWindow::default();
        send(&mut window, contexts(names));
        for name in names {
            send(&mut window, M::OpenCluster(name.to_string()));
        }
        window
    }

    fn send(window: &mut MainWindow, message: WindowMessage) -> Cx {
        let mut cx = Cx::default();
        window.update(message, &mut cx);
        cx
    }

    #[test]
    fn locking_a_cluster_asks_and_counts_for_all_its_contexts() {
        let servers = [("dev", 1), ("dev-admin", 1), ("prod", 2)];
        let known = servers.map(|(name, port)| ContextInfo {
            name: name.into(),
            namespace: None,
            server: Some(format!("https://lock.example:{port}")),
            source: None,
            file: PathBuf::new(),
        });
        let mut window = MainWindow {
            contexts: known.to_vec(),
            ..Default::default()
        };
        for context in ["dev-admin", "prod"] {
            window.tabs.push(Tab::new(context.to_string()));
            window.dock.open(
                context,
                DockRequest::Terminal {
                    namespace: "shop".into(),
                    pod: "web".into(),
                    container: None,
                },
            );
        }
        let ask = M::Cluster("dev".into(), ClusterCommand::Lock);
        send(&mut window, ask);
        let Some(Dialog::Lock(dialog)) = &window.dialog else {
            panic!("no question");
        };
        assert_eq!(dialog.title(), "Make dev read-only?");
        let text = dialog.text().join("\n");
        assert!(text.contains("for them too: dev-admin"), "{text}");
        assert!(text.contains("ends 1 open shell."), "{text}");
        assert_eq!(dialog.answers().len(), 1);
        assert_eq!(
            send(&mut window, M::Lock(Lock::ReadOnly)).started(),
            ["lock"]
        );
        // Only once, however often it is answered.
        assert!(send(&mut window, M::Lock(Lock::ReadOnly))
            .started()
            .is_empty());

        locks()
            .set("https://lock.example:1", Lock::ReadOnly)
            .unwrap();
        let mut cx = send(&mut window, M::LockSaved(Ok(())));
        assert!(window.dialog.is_none());
        assert!(matches!(
            cx.take_requests()[..],
            [WindowRequest::LocksChanged]
        ));
        let locked = ["dev", "dev-admin", "prod"].map(|context| window.is_read_only(context));
        assert_eq!(locked, [true, true, false]);

        send(
            &mut window,
            M::Cluster("dev-admin".into(), ClusterCommand::Lock),
        );
        let Some(Dialog::Lock(dialog)) = &window.dialog else {
            panic!("no question");
        };
        assert_eq!(dialog.title(), "Allow changes to dev-admin?");
        assert_eq!(dialog.answers().len(), 2);
        // A failure stays to be seen, and the lock as it is.
        send(&mut window, M::LockSaved(Err("disk full".into())));
        assert!(matches!(&window.dialog, Some(Dialog::Lock(d)) if d.error.is_some()));
        assert_eq!(window.lock("unknown"), None);
    }

    fn names(window: &MainWindow) -> Vec<&str> {
        window.tabs.iter().map(|tab| tab.context.as_str()).collect()
    }

    fn front(window: &MainWindow) -> Option<&str> {
        window.tab().map(|tab| tab.context.as_str())
    }

    fn connected(names: &[&str]) -> MainWindow {
        let mut window = window(names);
        for id in window.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>() {
            let conn = ConnState::Connected { conn: conn() };
            send(&mut window, M::Connection(id, conn));
        }
        window
    }

    #[test]
    fn dock_tabs_know_the_connection_of_their_cluster() {
        let mut window = connected(&["dev", "home"]);
        for id in [window.tabs[0].id, window.tabs[1].id] {
            send(&mut window, M::SelectCluster(id));
            let request = DockRequest::Logs {
                namespace: "shop".into(),
                pod: "web".into(),
                container: None,
            };
            send(&mut window, M::OpenDock(request));
        }
        let has_conn = |window: &MainWindow| -> Vec<_> {
            let panes = window.dock_panes().into_iter();
            panes
                .map(|(tab, conn)| (tab.context, conn.is_some()))
                .collect()
        };
        assert_eq!(
            has_conn(&window),
            [("dev".to_string(), true), ("home".to_string(), true)]
        );
        let id = window.tabs[0].id;
        send(&mut window, M::CloseCluster(id));
        assert_eq!(
            has_conn(&window),
            [("dev".to_string(), false), ("home".to_string(), true)]
        );
    }

    #[test]
    fn a_debug_container_belongs_to_the_cluster_of_its_pod() {
        let mut window = connected(&["dev", "home"]);
        let container = |context: &str| {
            let mut conn = conn();
            std::sync::Arc::make_mut(&mut conn.context).name = context.into();
            DebugContainer::new(&conn, "shop", "web", "debug-abc")
        };
        let (dev, home) = (window.tabs[0].id, window.tabs[1].id);
        send(&mut window, M::SelectCluster(home));
        send(
            &mut window,
            M::OpenDock(DockRequest::Debug(container("dev"))),
        );
        assert_eq!(window.dock.tabs.len(), 1);
        assert_eq!(window.dock.tabs[0].context, "dev");
        // Without a tab it ends at once.
        send(
            &mut window,
            M::OpenDock(DockRequest::Debug(container("gone"))),
        );
        assert_eq!(window.dock.tabs.len(), 1);
        send(&mut window, M::CloseCluster(dev));
        assert!(window.dock.tabs.is_empty());
    }

    #[test]
    fn the_last_cluster_opens_first_then_the_current_context() {
        let all = [context("dev"), context("home")];
        let first = |saved: Option<&str>, current: Option<&str>| {
            first_cluster(saved.map(Into::into), current.map(Into::into), &all)
        };
        assert_eq!(first(Some("home"), Some("dev")).as_deref(), Some("home"));
        assert_eq!(first(Some("gone"), Some("home")).as_deref(), Some("home"));
        assert_eq!(first(None, None).as_deref(), Some("dev"));
        assert_eq!(first_cluster(None, None, &[]), None);

        let mut window = MainWindow {
            saved_cluster: Some("home".into()),
            first_page: palette::page_from_key("page:pods"),
            ..MainWindow::default()
        };
        let cx = send(&mut window, contexts(&["dev", "home"]));
        assert_eq!(
            (names(&window), cx.started()),
            (vec!["home"], vec!["connect"])
        );
        assert!(window.is_discovering());
        assert_eq!(window.tabs[0].view_tabs, [Page::Pods]);
        assert_eq!(palette::page_from_key("page:nothing"), None);
    }

    #[test]
    fn a_cluster_opens_once_and_a_click_retries_a_failed_one() {
        let mut window = window(&["a", "b"]);
        assert!(send(&mut window, M::OpenCluster("a".into()))
            .started()
            .is_empty());
        assert_eq!((window.tabs.len(), front(&window)), (2, Some("a")));
        let id = window.tabs[0].id;
        send(
            &mut window,
            M::Connection(id, ConnState::Failed("no".into())),
        );
        assert_eq!(window.cluster_states()[0].1, "error");
        let cx = send(&mut window, M::OpenCluster("a".into()));
        assert_eq!(cx.started(), ["connect"]);
        assert!(matches!(window.tabs[0].conn, ConnState::Connecting));
        send(&mut window, M::OpenCluster("gone".into()));
        assert!(
            matches!(&window.tab().unwrap().conn, ConnState::Failed(e) if e.contains("no longer"))
        );
    }

    #[test]
    fn closing_clusters_keeps_the_right_one_in_front() {
        let after = |in_front: usize, closed: usize, action: Option<ViewCloseAction>| {
            let mut window = window(&["a", "b", "c", "d"]);
            let (front_id, id) = (window.tabs[in_front].id, window.tabs[closed].id);
            send(&mut window, M::SelectCluster(front_id));
            send(
                &mut window,
                match action {
                    None => M::CloseCluster(id),
                    Some(action) => M::CloseClusters(id, action),
                },
            );
            (names(&window).concat(), front(&window).map(String::from))
        };
        let result = |left: &str, front: &str| (left.to_string(), Some(front.to_string()));
        assert_eq!(after(2, 0, None), result("bcd", "c"));
        assert_eq!(after(1, 1, None), result("acd", "c"));
        assert_eq!(after(3, 3, None), result("abc", "c"));
        assert_eq!(after(0, 2, Some(ViewCloseAction::Others)), result("c", "c"));
        assert_eq!(after(0, 2, Some(ViewCloseAction::Left)), result("cd", "c"));
        assert_eq!(after(3, 1, Some(ViewCloseAction::Right)), result("ab", "b"));
        assert_eq!(
            after(0, 1, Some(ViewCloseAction::All)),
            (String::new(), None)
        );
    }

    #[test]
    fn tabs_follow_the_kubeconfig() {
        let mut window = connected(&["dev", "b", "c"]);
        let id = window.tabs[2].id;
        send(&mut window, M::SelectCluster(id));
        send(&mut window, contexts(&["c", "dev"]));
        assert_eq!(
            (names(&window), front(&window)),
            (vec!["dev", "c"], Some("c"))
        );
        // Another cluster under a known name.
        let mut other = context("dev");
        other.server = Some("https://elsewhere".into());
        let list = vec![other, context("c")];
        let found = Contexts {
            list,
            ..Contexts::default()
        };
        send(&mut window, M::Contexts(found));
        assert_eq!((names(&window), front(&window)), (vec!["c"], Some("c")));
        send(&mut window, contexts(&["new"]));
        assert_eq!((names(&window).len(), front(&window)), (0, None));
    }

    #[test]
    fn what_a_cluster_offers_is_for_its_connection_only() {
        let mut window = window(&["a"]);
        let (id, old, new) = (window.tabs[0].id, conn(), conn());
        let state = ConnState::Connected { conn: new.clone() };
        send(&mut window, M::Connection(id, state));
        send(&mut window, M::Discovered(id, old, Some(Vec::new())));
        assert!(window.is_discovering());
        send(&mut window, M::Discovered(id, new, None));
        assert!(!window.is_discovering());
    }

    #[test]
    fn a_pasted_kubeconfig_is_checked_stored_once_and_read() {
        let mut window = window(&["a"]);
        let text = "contexts:\n- name: b\n  context: {cluster: a, user: b}\n";
        assert!(send(&mut window, M::PasteKubeconfig(text.into()))
            .started()
            .is_empty());
        send(&mut window, M::AddKubeconfig(AddKubeconfig::Paste));
        send(&mut window, M::PasteKubeconfig("nope: [".into()));
        let error = |window: &MainWindow| match &window.dialog {
            Some(Dialog::PasteKubeconfig { error, .. }) => error.clone(),
            _ => panic!("the dialog is closed"),
        };
        assert!(error(&window).unwrap().starts_with("Invalid"));
        let paste = |window: &mut MainWindow| {
            send(window, M::PasteKubeconfig(text.into()))
                .started()
                .len()
        };
        assert_eq!((paste(&mut window), paste(&mut window)), (1, 0));
        send(&mut window, M::Pasted(Err("full".into())));
        assert_eq!(error(&window).as_deref(), Some("full"));
        assert_eq!(paste(&mut window), 1);
        let cx = send(&mut window, M::Pasted(Ok("b.yaml".into())));
        assert!(window.dialog.is_none());
        assert_eq!(cx.started(), ["contexts"]);
    }

    #[test]
    fn a_removed_cluster_takes_its_looks_with_it() {
        let mut window = window(&["a", "b"]);
        send(&mut window, M::Rename("a".into(), "Alpha".into()));
        send(&mut window, M::Color("b".into(), Some("#112233".into())));
        assert_eq!(window.tab_views()[0].display, "Alpha");
        let target = RemoveTarget {
            context: "a".into(),
            source_label: "config".into(),
            internal: false,
            is_current: false,
            other_contexts: Vec::new(),
        };
        send(&mut window, M::CanRemove(target));
        assert_eq!(send(&mut window, M::Remove).started(), ["remove"]);
        assert!(send(&mut window, M::Remove).started().is_empty());
        send(&mut window, M::Removed("a".into(), Err("locked".into())));
        assert!(matches!(&window.dialog,
            Some(Dialog::RemoveCluster { error: Some(e), is_busy: false, .. }) if e == "locked"));
        let cx = send(&mut window, M::Removed("a".into(), Ok(None)));
        assert_eq!(cx.started(), ["contexts"]);
        assert!(window.dialog.is_none() && !window.prefs.contains_key("a"));
        send(&mut window, M::Color("b".into(), None));
        assert!(window.prefs.is_empty());
    }

    #[test]
    fn the_hotbar_pins_swaps_and_keeps_what_is_missing() {
        let mut window = window(&["a"]);
        assert!(!window.is_page_pinned());
        send(&mut window, M::TogglePin("page:overview".into()));
        send(
            &mut window,
            M::TogglePin("generic:example.io/v1/Widget".into()),
        );
        send(&mut window, M::PlaceInHotbar(3, Page::Pods));
        assert!(window.is_page_pinned());
        let commands = window.hotbar_commands();
        assert_eq!(commands[0].as_ref().unwrap().label, "Overview");
        assert!(commands[1].as_ref().unwrap().is_missing());
        assert_eq!(commands[3].as_ref().unwrap().page, Some(Page::Pods));
        let use_label = |place: usize| commands[place].as_ref().unwrap().use_label();
        assert_eq!((use_label(1), use_label(3)), (None, Some("Open")));
        assert!(commands[1].as_ref().unwrap().message().is_none());
        assert!(matches!(
            commands[3].as_ref().unwrap().message(),
            Some(M::ShowPage(Page::Pods))
        ));
        assert_eq!((commands.len(), window.hotbar_banks()), (HOTBAR_BANK, 1));
        send(&mut window, M::TogglePin("page:pods".into()));
        assert_eq!(window.hotbar.len(), 2);
        send(&mut window, M::ShowHotbarBank(5));
        assert_eq!(window.hotbar_bank(), 0);
    }

    #[test]
    fn a_shortcut_belongs_to_one_command() {
        let mut window = window(&["a"]);
        let set = |command: &str| M::SetShortcut(command.into(), Some("Ctrl+K".into()));
        let theme = palette::item_key(&ItemKind::ToggleTheme);
        send(&mut window, set("other"));
        send(&mut window, set(&theme));
        assert_eq!(window.shortcuts.len(), 1);
        let press = |window: &MainWindow, code, key: &str, modifiers| {
            window.shortcut(code, Key::Character(key.into()), modifiers)
        };
        let ctrl = Modifiers::CONTROL;
        assert!(matches!(
            press(&window, Code::KeyK, "k", ctrl),
            Some(M::Run(ItemKind::ToggleTheme))
        ));
        assert!(press(&window, Code::KeyK, "k", Modifiers::empty()).is_none());
        assert!(matches!(
            press(&window, Code::Backquote, "`", ctrl),
            Some(M::Palette(true))
        ));
        send(&mut window, M::SetShortcut(theme, None));
        assert!(press(&window, Code::KeyK, "k", ctrl).is_none());
    }

    #[test]
    fn commands_close_the_palette_and_reach_the_window() {
        let mut window = window(&["a"]);
        send(&mut window, M::Palette(true));
        send(&mut window, M::Run(ItemKind::Page(Page::Pods)));
        assert!(window.palette.is_none());
        assert_eq!(window.page(), Some(&Page::Pods));
        assert_eq!(window.tab().unwrap().nav_history, ["Overview", "Pods"]);
        let mut cx = send(&mut window, M::Run(ItemKind::ReportProblem));
        let requests = cx.take_requests();
        assert!(
            matches!(requests[..], [WindowRequest::OpenUrl(url)] if url == links::REPORT_PROBLEM)
        );
        send(&mut window, M::Run(ItemKind::AskAi));
        send(&mut window, M::CloseAsk);
        assert!(!window.ask.is_open && window.ask.was_opened);
    }

    #[test]
    fn prompts_run_only_with_a_cluster_a_provider_and_no_other_run() {
        let mut window = window(&["a"]);
        let run = |window: &mut MainWindow, has_provider| {
            let before = window.ask.background.clone();
            send(window, M::CanRunPrompt(" check ".into(), has_provider));
            window.ask.background != before
        };
        assert!(!run(&mut window, true));
        let id = window.tabs[0].id;
        send(
            &mut window,
            M::Connection(id, ConnState::Connected { conn: conn() }),
        );
        assert!(!run(&mut window, false));
        send(&mut window, M::AiRuns(1));
        assert!(!run(&mut window, true));
        send(&mut window, M::AiRuns(0));
        assert!(run(&mut window, true) && run(&mut window, true));
        assert_eq!(window.ask.background.as_ref().unwrap().message, "check");
        assert!(!window.ask.is_open);
    }

    #[test]
    fn a_saved_prompt_is_changed_not_doubled_and_leaves_the_hotbar_when_deleted() {
        let mut window = MainWindow::default();
        let save = |id: Option<String>, label: &str, prompt: &str| M::SavePrompt {
            id,
            label: label.into(),
            prompt: prompt.into(),
            pin: true,
        };
        send(&mut window, save(None, "Health", " "));
        assert!(window.prompts.is_empty());
        send(&mut window, save(None, "Health", "one"));
        send(&mut window, save(None, "Health", "two"));
        let id = window.prompts[0].id.clone();
        send(&mut window, save(Some(id.clone()), "Check", "two"));
        assert_eq!(window.prompts.len(), 1);
        assert_eq!(window.prompts[0].label, "Check");
        assert_eq!(window.hotbar_commands()[0].as_ref().unwrap().label, "Check");
        send(&mut window, M::DeletePrompt(id));
        assert!(window.prompts.is_empty() && window.hotbar.is_empty());
    }

    #[test]
    fn pages_move_to_a_window_of_their_own_and_back() {
        let mut window = window(&["a"]);
        send(&mut window, M::ShowPage(Page::Pods));
        let mut cx = send(&mut window, M::OpenSeparateWindow);
        assert!(cx.take_requests().is_empty(), "not connected yet");
        let id = window.tabs[0].id;
        send(
            &mut window,
            M::Connection(id, ConnState::Connected { conn: conn() }),
        );
        let mut cx = send(&mut window, M::OpenSeparateWindow);
        let Some(WindowRequest::OpenWindow(mut apart)) = cx.take_requests().pop() else {
            panic!("no window was asked for");
        };
        send(&mut window, M::Separated(id, apart.views.clone()));
        assert_eq!(window.tabs[0].view_tabs, [Page::Overview]);
        apart.views.show(true, Page::Nodes);
        assert!(apart.views.close(true, &Page::Overview, None));
        send(&mut window, M::Returned(vec![*apart.clone()]));
        assert_eq!(window.tabs[0].view_tabs, [Page::Pods, Page::Nodes]);
        send(&mut window, M::CloseCluster(id));
        send(&mut window, M::Returned(vec![*apart]));
        assert_eq!(
            (front(&window), window.page()),
            (Some("a"), Some(&Page::Nodes))
        );
        assert!(window.connection().is_some());
    }

    #[test]
    fn a_separate_window_has_only_its_pages_until_they_are_closed() {
        let mut main = connected(&["a"]);
        send(&mut main, M::Rename("a".into(), "Alpha".into()));
        send(&mut main, M::ShowPage(Page::Pods));
        let taken = main.tabs[0].separate_window().unwrap();
        let mut apart = main.separate(taken.clone());
        assert_eq!(apart.title(), "Podscope — a — Pods");
        assert_eq!(apart.cluster_name("a"), "Alpha");
        // It can be given back as it is.
        assert!(apart.tabs[0].separate_window() == Some(taken));

        let mut cx = Cx::default();
        apart.start(&mut cx);
        assert!(cx.started().is_empty(), "the main window does that");

        send(&mut apart, M::ToggleSplit);
        assert_eq!(apart.title(), "Podscope — a — Split view");
        send(&mut apart, M::CloseViewTab(true, Page::Pods));
        assert!(!apart.is_done());
        assert_eq!(apart.title(), "Podscope — a — Overview");
        send(&mut apart, M::CloseViewTab(true, Page::Overview));
        assert!(apart.is_done());
        assert_eq!(main.title(), "Podscope — Alpha — Pods");
        assert!(!main.is_done());
    }

    #[test]
    fn the_palette_runs_what_is_selected() {
        let mut window = window(&["a"]);
        assert!(window.palette_rows().is_empty());
        let palette = |window: &mut MainWindow, message| send(window, M::InPalette(message));
        palette(&mut window, PaletteMessage::RunSelected);
        assert_eq!(
            window.page(),
            Some(&Page::Overview),
            "the palette is closed"
        );
        send(&mut window, M::Palette(true));
        palette(&mut window, PaletteMessage::Search("replica".into()));
        palette(&mut window, PaletteMessage::SelectNext);
        palette(&mut window, PaletteMessage::RunSelected);
        assert!(window.palette.is_none());
        assert_eq!(window.page(), Some(&Page::ReplicaSets));
        // It opens empty each time.
        send(&mut window, M::Palette(true));
        assert_eq!(window.palette, Some(Palette::default()));
    }

    #[test]
    fn a_shortcut_is_saved_only_when_asked() {
        let mut window = window(&["a"]);
        let key = palette::page_key(&Page::Pods);
        let edit = |window: &mut MainWindow, messages: &[PaletteMessage]| {
            send(window, M::Palette(true));
            let start = [
                PaletteMessage::Search("go to pods".into()),
                PaletteMessage::EditShortcut(0),
            ];
            for message in start.iter().chain(messages) {
                send(window, M::InPalette(message.clone()));
            }
            window.shortcuts.get(&key).cloned()
        };
        use PaletteMessage as P;
        let press = P::PressShortcut("Ctrl+K".into());
        assert_eq!(edit(&mut window, &[P::SaveShortcut]), None);
        assert_eq!(edit(&mut window, &[press.clone(), P::CancelShortcut]), None);
        let saved = edit(&mut window, &[press, P::SaveShortcut]);
        assert_eq!(saved.as_deref(), Some("Ctrl+K"));
        edit(&mut window, &[]);
        let editing = window.palette.as_ref().unwrap().editing.clone().unwrap();
        assert_eq!(editing.shortcut, "Ctrl+K");
        assert_eq!(editing.title(), "Keyboard shortcut — Go to Pods");
        assert!(window.has_shortcut(&editing));
        assert_eq!(edit(&mut window, &[P::RemoveShortcut]), None);
    }

    #[test]
    fn a_name_counts_when_it_is_saved() {
        let mut window = window(&["a"]);
        let menu = |command| M::Cluster("a".into(), command);
        send(&mut window, menu(ClusterCommand::Settings));
        send(&mut window, M::TypeName(" Alpha ".into()));
        assert_eq!(window.cluster_name("a"), "a");
        send(&mut window, M::SaveName);
        assert_eq!(window.cluster_name("a"), "Alpha");
        send(&mut window, M::Color("a".into(), Some("#112233".into())));
        assert_eq!(window.cluster_color("a"), "#112233");
        send(&mut window, menu(ClusterCommand::ResetColor));
        assert_eq!(window.cluster_color("a"), clusters::DEFAULT_COLOR);

        send(&mut window, menu(ClusterCommand::Settings));
        assert!(matches!(&window.dialog,
            Some(Dialog::ClusterSettings { name, .. }) if name == "Alpha"));
        send(&mut window, M::TypeName("  ".into()));
        send(&mut window, M::SaveName);
        assert_eq!(window.cluster_name("a"), "a");
        assert!(window.prefs.is_empty());
    }

    #[test]
    fn ask_ai_knows_the_cluster_in_front_and_what_was_asked_for() {
        let mut window = connected(&["a"]);
        send(&mut window, M::ShowPrompts);
        let around = window.around_ask();
        assert!(around.conn.is_some() && around.ask.is_open);
        assert_eq!((&*around.context, around.ask.show_prompts), ("a", 1));
        send(&mut window, M::CloseAsk);
        assert!(!window.ask.is_open && window.ask.was_opened);
        assert!(window.around_ask() != around);
    }

    #[test]
    fn a_background_prompt_closes_its_dialog_and_leaves_the_panel_closed() {
        let mut window = connected(&["a"]);
        send(&mut window, M::BackgroundPrompts(Box::default()));
        let typed = PromptFormMessage::Prompt("check".into());
        send(&mut window, M::InPrompts(typed));
        let Some(Dialog::BackgroundPrompts { form, .. }) = &window.dialog else {
            panic!("the dialog is open");
        };
        assert_eq!(form.prompt, "check");
        send(&mut window, M::CanRunPrompt("check".into(), false));
        assert!(window.ask.background.is_none(), "there is no provider");
        send(&mut window, M::CanRunPrompt("check".into(), true));
        assert_eq!(window.ask.background.as_ref().unwrap().message, "check");
        assert!(window.dialog.is_none() && !window.ask.is_open && window.ask.was_opened);
    }

    #[test]
    fn kubeconfigs_are_pasted_or_chosen() {
        let mut window = window(&["a"]);
        let mut cx = send(&mut window, M::AddKubeconfig(AddKubeconfig::Files));
        assert!(matches!(
            cx.take_requests()[..],
            [WindowRequest::PickKubeconfigs]
        ));
        assert!(window.dialog.is_none());
    }
}
