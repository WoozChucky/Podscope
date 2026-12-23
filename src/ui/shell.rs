//! App chrome: top bar, left navigator and status bar.

use std::time::Duration;

use dioxus::prelude::*;

use crate::app::{ConnState, Page};
// Alias: this module has its own local `NavEntry` for the Flux nav tree.
use crate::discovery::NavEntry as DiscoveryEntry;
use crate::eso::EsoView;
use crate::flux::FluxView;
use crate::k8s::{ContextInfo, Problem};
use crate::portforward;
use crate::settings::{ClusterPref, Theme};
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuItem};
use crate::ui::icons::{Icon, IconName};

/// Top bar: hotbar, cluster tab strip and window controls. The cluster and the
/// page are named by their tabs, so the bar does not repeat them; the title of
/// the window, which the taskbar shows, does.
#[component]
pub fn TopBar(
    /// The page to see, if any is open.
    page: Option<Page>,
    split_active: bool,
    context: Option<String>,
    tabs: Vec<TabView>,
    hotbar_commands: Vec<Option<HotbarCommand>>,
    hotbar_bank: usize,
    hotbar_bank_count: usize,
    hotbar_dragged: Signal<Option<Page>>,
    /// The current page already has a place in the hotbar.
    is_page_pinned: bool,
    theme: Theme,
    on_select_tab: EventHandler<u64>,
    on_close_tab: EventHandler<u64>,
    on_close_other_tab: EventHandler<u64>,
    on_close_tabs_left: EventHandler<u64>,
    on_close_tabs_right: EventHandler<u64>,
    on_close_all_tabs: EventHandler<()>,
    on_open_palette: EventHandler<()>,
    on_hotbar_page: EventHandler<Page>,
    on_hotbar_prompt: EventHandler<String>,
    on_change_hotbar_bank: EventHandler<usize>,
    on_drop_hotbar_page: EventHandler<usize>,
    /// Remove a command from the hotbar, by its key.
    on_unpin: EventHandler<String>,
    on_toggle_theme: EventHandler<()>,
    on_toggle_split: EventHandler<()>,
    on_open_new_window: EventHandler<()>,
    new_window_enabled: bool,
    on_ask_ai: EventHandler<()>,
    ask_enabled: bool,
    /// Cluster menu actions (tab right-click), keyed by context name.
    on_cluster_settings: EventHandler<String>,
    on_remove_cluster: EventHandler<String>,
    on_pick_color: EventHandler<String>,
    on_reset_color: EventHandler<String>,
) -> Element {
    // Shared context-menu overlay (for the tab strip's right-click menu).
    let menu = use_menu_ctx();

    let page_title = page.as_ref().map(Page::title);
    let names = ["Podscope".to_string()].into_iter();
    let names = names.chain(context).chain(page_title.clone());
    use_window_title(names.collect::<Vec<_>>().join(" — "));
    let theme_tip = if theme == Theme::Dark {
        "Switch to light theme"
    } else {
        "Switch to dark theme"
    };
    let theme_icon = if theme == Theme::Dark { "☀" } else { "☾" };

    let first_empty = hotbar_commands.iter().position(Option::is_none);
    let is_dragging = hotbar_dragged.read().is_some();

    rsx! {
        CaptionBar { class: "topbar",
            div {
                class: "hotbar",
                title: "Open command palette (Ctrl+`)",
                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                onclick: move |_| on_open_palette.call(()),
                span { "⌕" }
                span { "Search resources…" }
                kbd { "Ctrl+`" }
            }
            div { class: "hotbar-pins",
                if hotbar_bank_count > 1 {
                    button {
                        class: "hotbar-bank-btn",
                        title: "Previous Hotbar page",
                        disabled: hotbar_bank == 0,
                        onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                        onclick: move |_| on_change_hotbar_bank.call(hotbar_bank.saturating_sub(1)),
                        "‹"
                    }
                }
                for (slot, command) in hotbar_commands.iter().enumerate() {
                    match command {
                        Some(command) => {
                            let key = command.key.clone();
                            let label = command.label.clone();
                            let page = command.page.clone();
                            let prompt_id = command.prompt_id.clone();
                            let icon = command.icon;
                            let drag_page = page.clone();
                            let is_missing = page.is_none() && prompt_id.is_none();
                            let tip = if is_missing {
                                format!("{label} is not available here · Right-click to remove")
                            } else {
                                format!("{label} · Right-click to remove")
                            };
                            let menu_key = key.clone();
                            let menu_page = page.clone();
                            let menu_prompt = prompt_id.clone();
                            let oncontextmenu = move |ev: MouseEvent| {
                                let mut items = Vec::new();
                                if let Some(page) = menu_page.clone() {
                                    items.push(MenuItem::action(
                                        "Open",
                                        Callback::new(move |()| on_hotbar_page.call(page.clone())),
                                    ));
                                } else if let Some(id) = menu_prompt.clone() {
                                    items.push(MenuItem::action(
                                        "Run",
                                        Callback::new(move |()| on_hotbar_prompt.call(id.clone())),
                                    ));
                                }
                                let key = menu_key.clone();
                                items.push(MenuItem::action(
                                    "Remove from Hotbar",
                                    Callback::new(move |()| on_unpin.call(key.clone())),
                                ));
                                ctx_menu_event(ev, menu, items);
                            };
                            rsx! {
                                button {
                                    key: "slot-{slot}-{key}",
                                    class: if is_missing { "hotbar-pin missing" } else { "hotbar-pin" },
                                    title: "{tip}",
                                    oncontextmenu,
                                    draggable: page.is_some(),
                                    onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                                    onclick: move |_| {
                                        if let Some(page) = page.clone() {
                                            on_hotbar_page.call(page);
                                        } else if let Some(id) = prompt_id.clone() {
                                            on_hotbar_prompt.call(id);
                                        }
                                    },
                                    ondragstart: move |_: DragEvent| {
                                        if let Some(page) = drag_page.clone() {
                                            hotbar_dragged.set(Some(page));
                                        }
                                    },
                                    ondragend: move |_| hotbar_dragged.set(None),
                                    ondragover: move |ev: DragEvent| {
                                        if hotbar_dragged.read().is_some() {
                                            ev.prevent_default();
                                        }
                                    },
                                    ondrop: move |ev: DragEvent| {
                                        ev.prevent_default();
                                        ev.stop_propagation();
                                        if hotbar_dragged.read().is_some() {
                                            on_drop_hotbar_page.call(slot);
                                        }
                                    },
                                    span { class: "hotbar-pin-icon", "{icon}" }
                                    span { class: "hotbar-pin-label", "{label}" }
                                }
                            }
                        }
                        // One place to pin to is enough, but a dragged page
                        // can go to any.
                        None if !is_dragging && first_empty != Some(slot) => rsx! {},
                        None => {
                            let current_page = page.clone();
                            let label = match &page_title {
                                Some(title) if is_page_pinned => {
                                    format!("{title} is in the Hotbar already. Open another page to add it, or drag one here from the sidebar")
                                }
                                Some(title) => {
                                    format!("Add {title} to the Hotbar, or drag a page here from the sidebar")
                                }
                                None => {
                                    "Open a page to add it to the Hotbar, or drag one here from the sidebar".to_string()
                                }
                            };
                            rsx! {
                                button {
                                    key: "hotbar-empty-{slot}",
                                    class: if hotbar_dragged.read().is_some() {
                                        "hotbar-pin hotbar-slot-empty drop-ready"
                                    } else {
                                        "hotbar-pin hotbar-slot-empty"
                                    },
                                    title: "{label}",
                                    aria_label: "{label}",
                                    disabled: (is_page_pinned || page.is_none()) && !is_dragging,
                                    onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                                    onclick: move |_| {
                                        hotbar_dragged.set(current_page.clone());
                                        on_drop_hotbar_page.call(slot);
                                    },
                                    ondragover: move |ev: DragEvent| {
                                        if hotbar_dragged.read().is_some() {
                                            ev.prevent_default();
                                        }
                                    },
                                    ondrop: move |ev: DragEvent| {
                                        ev.prevent_default();
                                        ev.stop_propagation();
                                        if hotbar_dragged.read().is_some() {
                                            on_drop_hotbar_page.call(slot);
                                        }
                                    },
                                    "+"
                                }
                            }
                        },
                    }
                }
                if hotbar_bank_count > 1 {
                    span { class: "hotbar-bank-label", "{hotbar_bank + 1}/{hotbar_bank_count}" }
                    button {
                        class: "hotbar-bank-btn",
                        title: "Next Hotbar page",
                        disabled: hotbar_bank + 1 >= hotbar_bank_count,
                        onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                        onclick: move |_| on_change_hotbar_bank.call(hotbar_bank + 1),
                        "›"
                    }
                }
            }
            div { class: "tab-strip",
                for tab in tabs {
                    {
                        let active_cls = if tab.active { "active" } else { "" };
                        let id = tab.id;
                        let name = tab.context.clone();
                        let display = tab.display.clone();
                        // "color: inherit" (not "") when no custom color:
                        // dioxus's style diff merges — an empty value would
                        // leave the previous inline color in place.
                        let icon_style = tab
                            .color
                            .clone()
                            .map(|c| format!("color: {c};"))
                            .unwrap_or_else(|| "color: inherit;".to_string());
                        let onclick = move |_| on_select_tab.call(id);
                        let onclose = {
                            move |ev: MouseEvent| {
                                ev.stop_propagation();
                                on_close_tab.call(id);
                            }
                        };
                        let oncontextmenu = {
                            let on_close_other = on_close_other_tab;
                            let on_close_left = on_close_tabs_left;
                            let on_close_right = on_close_tabs_right;
                            let on_close_all = on_close_all_tabs;
                            let on_close = on_close_tab;
                            let on_settings = on_cluster_settings;
                            let on_remove = on_remove_cluster;
                            let on_pick = on_pick_color;
                            let on_reset = on_reset_color;
                            // Own copy for the closure (`name` stays free for
                            // the tab's title attribute below).
                            let menu_name = name.clone();
                            move |ev: MouseEvent| {
                                // Each menu callback owns its own copy of the
                                // context name (String is not Copy, and the
                                // outer closure is Fn, so clone per item).
                                let n1 = menu_name.clone();
                                let n2 = menu_name.clone();
                                let n3 = menu_name.clone();
                                let n4 = menu_name.clone();
                                let items = vec![
                                    MenuItem::action(
                                        "Cluster settings…",
                                        Callback::new(move |()| on_settings.call(n1.clone())),
                                    ),
                                    MenuItem::action(
                                        "Remove cluster…",
                                        Callback::new(move |()| on_remove.call(n2.clone())),
                                    ),
                                    MenuItem::separator(),
                                    MenuItem::submenu(
                                        "Appearance",
                                        vec![
                                            MenuItem::action(
                                                "Change icon color…",
                                                Callback::new(move |()| on_pick.call(n3.clone())),
                                            ),
                                            MenuItem::action(
                                                "Reset icon color",
                                                Callback::new(move |()| on_reset.call(n4.clone())),
                                            ),
                                        ],
                                    ),
                                    MenuItem::separator(),
                                    MenuItem::action(
                                        "Close tab",
                                        Callback::new(move |()| on_close.call(id)),
                                    ),
                                    MenuItem::action(
                                        "Close other tabs",
                                        Callback::new(move |()| on_close_other.call(id)),
                                    ),
                                    MenuItem::action(
                                        "Close tabs to the left",
                                        Callback::new(move |()| on_close_left.call(id)),
                                    ),
                                    MenuItem::action(
                                        "Close tabs to the right",
                                        Callback::new(move |()| on_close_right.call(id)),
                                    ),
                                    MenuItem::action(
                                        "Close all tabs",
                                        Callback::new(move |()| on_close_all.call(())),
                                    ),
                                ];
                                ctx_menu_event(ev, menu, items);
                            }
                        };
                        rsx! {
                            div {
                                key: "{tab.id}",
                                class: "cluster-tab {active_cls}",
                                title: "{name}",
                                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                                onclick,
                                oncontextmenu,
                                span { class: "tab-icon", style: "{icon_style}", "⬢" }
                                span { class: "tab-name", "{display}" }
                                span {
                                    class: "tab-close",
                                    title: "Close cluster tab",
                                    onclick: onclose,
                                    "✕"
                                }
                            }
                        }
                    }
                }
            }
            CaptionSpace {}
            button {
                class: "split-view-btn",
                title: "Open the current view group in a new window",
                disabled: !new_window_enabled,
                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                onclick: move |_| on_open_new_window.call(()),
                Icon { name: IconName::NewWindow }
            }
            button {
                class: if split_active { "split-view-btn active" } else { "split-view-btn" },
                title: if split_active { "Close split view" } else { "Split view side by side" },
                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                onclick: move |_| on_toggle_split.call(()),
                Icon { name: IconName::Split }
            }
            button {
                class: if ask_enabled { "ask-ai-btn" } else { "ask-ai-btn disabled" },
                title: if ask_enabled {
                    "Ask AI (Podscope AI assistant)"
                } else {
                    "Connect to a cluster to use Ask AI"
                },
                disabled: !ask_enabled,
                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                onclick: move |_| on_ask_ai.call(()),
                AssistantIcon { size: 14 }
                span { "Ask AI" }
            }
            button {
                class: "theme-toggle",
                title: "{theme_tip}",
                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                onclick: move |_| on_toggle_theme.call(()),
                "{theme_icon}"
            }
        }
    }
}

/// The title of the window, for the taskbar and the window switcher.
pub fn use_window_title(title: String) {
    let window = dioxus::desktop::use_window();
    use_effect(use_reactive!(|title| window.set_title(&title)));
}

/// The bar at the top of a frameless window (see `main.rs`): it is the drag
/// area and ends with the minimize/maximize/close buttons.
///
/// Interactive children stop `mousedown` propagation so their clicks still work
/// while the background drags the window.
#[component]
pub fn CaptionBar(class: String, children: Element) -> Element {
    let window = dioxus::desktop::use_window();

    // With no native caption there is nothing else tracking the maximize
    // state, so poll it (window events don't reach the virtual DOM).
    let mut maximized = use_signal(|| window.is_maximized());
    {
        let window = window.clone();
        use_future(move || {
            let window = window.clone();
            async move {
                let mut ticker = tokio::time::interval(Duration::from_millis(250));
                loop {
                    ticker.tick().await;
                    let now = window.is_maximized();
                    if *maximized.read() != now {
                        maximized.set(now);
                    }
                }
            }
        });
    }

    let max_tip = if maximized() { "Restore" } else { "Maximize" };
    let max_icon = if maximized() { "❐" } else { "□" };

    // Drag the window from the bar background (left button only).
    //
    // Threshold-based: the native move loop only starts after the cursor has
    // actually moved >5px. Starting it directly on mousedown would make
    // tao's drag() release the webview's mouse capture, so the browser
    // never sees a completed click — and double-click-to-maximize on the
    // bar would silently stop working.
    let drag_anchor = use_signal(|| Option::<(f64, f64)>::None);
    let on_drag = move |ev: MouseEvent| {
        if ev.trigger_button() == Some(dioxus::html::input_data::MouseButton::Primary) {
            let p = ev.client_coordinates();
            let mut anchor = drag_anchor;
            anchor.set(Some((p.x, p.y)));
        }
    };
    let on_drag_move = {
        let window = window.clone();
        move |ev: MouseEvent| {
            let Some((ax, ay)) = drag_anchor() else {
                return;
            };
            let p = ev.client_coordinates();
            let dx = p.x - ax;
            let dy = p.y - ay;
            if dx * dx + dy * dy > 25.0 {
                let mut anchor = drag_anchor;
                anchor.set(None);
                window.drag();
            }
        }
    };
    let on_drag_up = move |_ev: MouseEvent| {
        let mut anchor = drag_anchor;
        anchor.set(None);
    };
    let on_minimize = {
        let window = window.clone();
        move |_| window.set_minimized(true)
    };
    let on_max_toggle = {
        let window = window.clone();
        move |_| window.toggle_maximized()
    };
    let on_close = {
        let window = window.clone();
        move |_| window.close()
    };

    rsx! {
        div {
            class: "{class}",
            onmousedown: on_drag,
            onmousemove: on_drag_move,
            onmouseup: on_drag_up,
            {children}
            div { class: "win-controls",
                button {
                    class: "win-btn",
                    title: "Minimize",
                    onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                    onclick: on_minimize,
                    "─"
                }
                button {
                    class: "win-btn",
                    title: "{max_tip}",
                    onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                    onclick: on_max_toggle,
                    "{max_icon}"
                }
                button {
                    class: "win-btn win-close",
                    title: "Close",
                    onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                    onclick: on_close,
                    "✕"
                }
            }
        }
    }
}

/// The free part of a [`CaptionBar`]. A double click maximizes the window.
#[component]
pub fn CaptionSpace() -> Element {
    let window = dioxus::desktop::use_window();
    rsx! {
        div {
            class: "caption-space",
            ondoubleclick: move |_| window.toggle_maximized(),
        }
    }
}

/// Plain data for one tab in the top-bar strip (component props must be
/// PartialEq, so no signals/Clients here).
#[derive(Clone, PartialEq)]
pub struct TabView {
    pub id: u64,
    /// The kubeconfig context name (stable identity).
    pub context: String,
    /// Shown label: the context name unless a cluster pref overrides it.
    pub display: String,
    /// Custom icon color (`#rrggbb`) from the cluster prefs, if set.
    pub color: Option<String>,
    pub active: bool,
}

#[derive(Clone, PartialEq)]
pub struct HotbarCommand {
    pub key: String,
    pub label: String,
    pub icon: &'static str,
    pub page: Option<Page>,
    pub prompt_id: Option<String>,
}

/// The Ask AI mark: a speech bubble holding a pulse line. Used by the top-bar
/// button and the chat drawer.
#[component]
pub fn AssistantIcon(size: u32) -> Element {
    rsx! {
        svg {
            class: "assistant-icon",
            width: "{size}",
            height: "{size}",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.8",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            path { d: "M5 4h14a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-7l-5 4v-4H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z" }
            path { d: "M6.5 10.5h3l1.5-3 2 6 1.5-3h3" }
        }
    }
}

/// Left navigator: cluster list + resource navigation.
#[component]
pub fn Sidebar(
    contexts: Vec<ContextInfo>,
    /// Per-context status dots from the open tabs (`(context, dot class)`).
    cluster_dots: Vec<(String, &'static str)>,
    /// Per-context display preferences (display name + icon color).
    prefs: std::collections::HashMap<String, ClusterPref>,
    active_context: Option<String>,
    /// The page to see, if any is open.
    page: Option<Page>,
    /// Kubeconfig files that cannot be used.
    problems: Vec<Problem>,
    /// Kinds discovered on the connected cluster, CRDs included.
    discovery: Vec<DiscoveryEntry>,
    /// True while the front tab is connecting or discovery is still running.
    discovering: bool,
    on_select_context: EventHandler<String>,
    on_select_page: EventHandler<Page>,
    hotbar_dragged: Signal<Option<Page>>,
    /// Cluster menu actions (row right-click), keyed by context name.
    on_cluster_settings: EventHandler<String>,
    on_remove_cluster: EventHandler<String>,
    on_pick_color: EventHandler<String>,
    on_reset_color: EventHandler<String>,
    /// "Add kubeconfig" submenu actions on the Clusters section title.
    on_paste_kubeconfig: EventHandler<()>,
    on_add_from_filesystem: EventHandler<()>,
    /// Stop using an added kubeconfig file.
    on_forget_file: EventHandler<std::path::PathBuf>,
) -> Element {
    let page = page.as_ref();
    // The signal holds *expanded* groups, so newly discovered categories are
    // collapsed by default. This component is keyed by cluster in App.
    let cluster = active_context.clone();
    let initial_cluster = cluster.clone();
    let collapsed = use_signal(move || {
        initial_cluster
            .as_deref()
            .map(crate::settings::load_expanded_navigator)
            .unwrap_or_default()
    });
    use_effect(move || {
        let groups = collapsed();
        if let Some(context) = cluster.as_deref() {
            crate::settings::save_expanded_navigator(context, &groups);
        }
    });
    // Shared context-menu overlay (cluster rows + the add button).
    let menu = use_menu_ctx();

    // Where discovered kinds go:
    // - built-in kinds with a section join that section;
    // - the CustomResourceDefinition kind becomes "Definitions", the first
    //   entry of Custom Resources;
    // - other CRD kinds get one folder per API group in Custom Resources;
    // - everything else goes under "More".
    // External Secrets has pages of its own, shown when its CRDs exist.
    let eso_present = discovery
        .iter()
        .any(|e| e.group == "external-secrets.io" && e.kind == "ExternalSecret");
    let eso_push_known = eso_present
        && discovery
            .iter()
            .any(|e| e.group == "external-secrets.io" && e.kind == "PushSecret");
    let eso_generators_known = eso_present
        && discovery
            .iter()
            .any(|e| e.group == "generators.external-secrets.io");

    // (section, key, label) of the built-in kinds.
    let mut sectioned: Vec<(&'static str, String, String)> = Vec::new();
    let mut definitions: Option<&DiscoveryEntry> = None;
    let mut crd_folders: Vec<(String, Vec<&DiscoveryEntry>)> = Vec::new();
    let mut more_items: Vec<(String, String, Page)> = Vec::new();
    for entry in &discovery {
        if entry.group == "apiextensions.k8s.io" {
            // The CRD objects themselves: "Definitions" under Custom
            // Resources. (Discovery yields exactly one kind for the group.)
            definitions = Some(entry);
            continue;
        }
        // Before the CRD branch: a few CRDs, such as VerticalPodAutoscaler,
        // belong next to built-in kinds.
        if let Some(section) = crate::discovery::section(&entry.group, &entry.kind) {
            sectioned.push((
                section,
                entry.id.clone(),
                crate::discovery::plural(&entry.kind),
            ));
            continue;
        }
        // Listed in the External Secrets group instead, except for kinds
        // that have no page there.
        if eso_present && crate::eso::has_page(&entry.group, &entry.kind) {
            continue;
        }
        if entry.crd {
            // Entries arrive sorted by (group, kind), but CRD groups
            // interleave with native ones alphabetically, so match by group
            // name rather than folding consecutive runs.
            match crd_folders.iter_mut().find(|(g, _)| g == &entry.group) {
                Some((_, items)) => items.push(entry),
                None => crd_folders.push((entry.group.clone(), vec![entry])),
            }
            continue;
        }
        more_items.push((
            entry.id.clone(),
            entry.kind.clone(),
            Page::Generic(entry.id.clone()),
        ));
    }
    sectioned.sort_by(|a, b| a.2.cmp(&b.2));

    // (key, label, target) triples of one section.
    let section_items = |section: &str| -> Vec<(String, String, Page)> {
        sectioned
            .iter()
            .filter(|(s, _, _)| *s == section)
            .map(|(_, key, label)| (key.clone(), label.clone(), Page::Generic(key.clone())))
            .collect()
    };
    let workloads_extras = section_items("Workloads");
    let mut network_extras = section_items("Network");
    let storage_extras = section_items("Storage");
    let dra_items = section_items("Dynamic Resource Allocation");
    let namespaces_items = section_items("Namespaces");
    let access_control_items = section_items("Access Control");
    let policy_items = section_items("Policy");
    let system_items = section_items("System");
    let mut eso_pages = vec![
        ("Dashboard", EsoView::Dashboard),
        ("External Secrets", EsoView::ExternalSecrets),
        ("Secret Stores", EsoView::SecretStores),
        ("Cluster External Secrets", EsoView::ClusterExternalSecrets),
    ];
    if eso_push_known {
        eso_pages.push(("Push Secrets", EsoView::PushSecrets));
    }
    if eso_generators_known {
        eso_pages.push(("Generators", EsoView::Generators));
    }
    let (eso_labels, eso_targets): (Vec<&'static str>, Vec<Page>) = eso_pages
        .into_iter()
        .map(|(label, view)| (label, Page::ExternalSecrets(view)))
        .unzip();
    // Port forwarding belongs with the networking kinds, not as a separate
    // top-level entry; it trails the curated kind pages.
    network_extras.push((
        "port-forwards".to_string(),
        "Port Forwards".to_string(),
        Page::PortForwards,
    ));
    let extension_registry = crate::extensions::builtin_registry();
    let contributed_navigation: Vec<Element> = extension_registry
        .navigation()
        .iter()
        .map(|entry| {
            nav_item(
                &entry.label,
                &entry.icon,
                entry.page.clone(),
                page,
                on_select_page,
                hotbar_dragged,
            )
        })
        .collect();

    rsx! {
        crate::ui::resizable_panel::ResizablePanel { kind: crate::settings::PanelKind::Sidebar, class: "sidebar".to_string(),
            div { class: "sidebar-logo",
                span { class: "logo-mark", "⌾" }
                span { "Podscope" }
            }
            div { class: "sidebar-scroll",
                div { class: "sidebar-section-title cluster-section-title",
                    span { "Clusters" }
                    // "+" opens the "Add kubeconfig" menu.
                    button {
                        class: "cluster-add-btn",
                        title: "Add kubeconfig",
                        onclick: {
                            let on_paste = on_paste_kubeconfig;
                            let on_fs = on_add_from_filesystem;
                            move |ev: MouseEvent| {
                                ev.stop_propagation();
                                let items = vec![
                                    MenuItem::action(
                                        "Add kubeconfig by pasting",
                                        Callback::new(move |()| on_paste.call(())),
                                    ),
                                    MenuItem::action(
                                        "Add kubeconfig from filesystem",
                                        Callback::new(move |()| on_fs.call(())),
                                    ),
                                ];
                                ctx_menu_event(ev, menu, items);
                            }
                        },
                        "+"
                    }
                }
                for (index, problem) in problems.into_iter().enumerate() {
                    div { key: "problem-{index}", class: "nav-problem",
                        "{problem.message}"
                        if let Some(file) = problem.added_file {
                            button {
                                class: "btn-link",
                                title: "Stop using this kubeconfig file. It stays on disk.",
                                onclick: move |_| on_forget_file.call(file.clone()),
                                "Remove from Podscope"
                            }
                        }
                    }
                }
                for ctx in contexts {
                    {
                        let active = active_context.as_deref() == Some(ctx.name.as_str());
                        // Dot reflects the tab's connection, if one is open.
                        let dot = cluster_dots
                            .iter()
                            .find(|(n, _)| n == &ctx.name)
                            .map(|(_, d)| *d)
                            .unwrap_or("vague");
                        let name = ctx.name.clone();
                        let server = ctx.server.clone().unwrap_or_default();
                        let active_cls = if active { "active" } else { "" };
                        let pref = prefs.get(&ctx.name);
                        let display = pref
                            .and_then(|p| p.display_name.clone())
                            .unwrap_or_else(|| ctx.name.clone());
                        let icon_color = pref.and_then(|p| p.color.clone());
                        // "color: inherit" (not "") when no custom color:
                        // dioxus's style diff merges — an empty value would
                        // leave the previous inline color in place.
                        let icon_style = icon_color
                            .as_ref()
                            .map(|c| format!("color: {c};"))
                            .unwrap_or_else(|| "color: inherit;".to_string());
                        let oncontextmenu = {
                            let on_settings = on_cluster_settings;
                            let on_remove = on_remove_cluster;
                            let on_pick = on_pick_color;
                            let on_reset = on_reset_color;
                            // Own copy for the closure (`ctx` stays free for
                            // the row's key attribute below).
                            let ctx_name = ctx.name.clone();
                            move |ev: MouseEvent| {
                                // Each menu callback owns its own copy of the
                                // context name (String is not Copy).
                                let n1 = ctx_name.clone();
                                let n2 = ctx_name.clone();
                                let n3 = ctx_name.clone();
                                let n4 = ctx_name.clone();
                                let items = vec![
                                    MenuItem::action(
                                        "Cluster settings…",
                                        Callback::new(move |()| on_settings.call(n1.clone())),
                                    ),
                                    MenuItem::action(
                                        "Remove cluster…",
                                        Callback::new(move |()| on_remove.call(n2.clone())),
                                    ),
                                    MenuItem::separator(),
                                    MenuItem::submenu(
                                        "Appearance",
                                        vec![
                                            MenuItem::action(
                                                "Change icon color…",
                                                Callback::new(move |()| on_pick.call(n3.clone())),
                                            ),
                                            MenuItem::action(
                                                "Reset icon color",
                                                Callback::new(move |()| on_reset.call(n4.clone())),
                                            ),
                                        ],
                                    ),
                                ];
                                ctx_menu_event(ev, menu, items);
                            }
                        };
                        rsx! {
                            div {
                                key: "{ctx.name}",
                                class: "cluster-item {active_cls}",
                                title: "{server}",
                                onclick: move |_| on_select_context.call(name.clone()),
                                oncontextmenu,
                                span { class: "status-dot {dot}" }
                                span { class: "cluster-glyph", style: "{icon_style}", "⬢" }
                                span { class: "cluster-name", "{display}" }
                            }
                        }
                    }
                }

                div { class: "sidebar-section-title", "Cluster" }

                {nav_item("Overview", "◎", Page::Overview, page, on_select_page, hotbar_dragged)}

                {nav_item("Nodes", "⌧", Page::Nodes, page, on_select_page, hotbar_dragged)}
                // A single page, so the row itself navigates.
                if let Some((_, _, target)) = namespaces_items.first() {
                    {nav_item("Namespaces", "▣", target.clone(), page, on_select_page, hotbar_dragged)}
                }
                {nav_item("Events", "≔", Page::Events, page, on_select_page, hotbar_dragged)}
                {contributed_navigation.into_iter()}

                {nav_group(
                    "Workloads", "⬢",
                    &["Pods", "Deployments", "StatefulSets", "DaemonSets", "ReplicaSets", "Jobs", "CronJobs", "HorizontalPodAutoscalers"],
                    &[Page::Pods, Page::Deployments, Page::StatefulSets, Page::DaemonSets, Page::ReplicaSets, Page::Jobs, Page::CronJobs, Page::HPAs],
                    &workloads_extras,
                    page, on_select_page, collapsed, hotbar_dragged,
                )}
                {nav_group(
                    "Config", "⚙", &["ConfigMaps", "Secrets"],
                    &[Page::ConfigMaps, Page::Secrets],
                    &[],
                    page, on_select_page, collapsed, hotbar_dragged,
                )}
                {nav_group(
                    "Network", "⛯", &["Services", "Ingresses"],
                    &[Page::Services, Page::Ingresses],
                    &network_extras,
                    page, on_select_page, collapsed, hotbar_dragged,
                )}
                {nav_group(
                    "Storage", "⬒", &["PersistentVolumes", "PersistentVolumeClaims"],
                    &[Page::PersistentVolumes, Page::PersistentVolumeClaims],
                    &storage_extras,
                    page, on_select_page, collapsed, hotbar_dragged,
                )}
                if !policy_items.is_empty() {
                    {nav_group("Policy", "⚖", &[], &[], &policy_items, page, on_select_page, collapsed, hotbar_dragged)}
                }
                if !access_control_items.is_empty() {
                    {nav_group("Access Control", "⛨", &[], &[], &access_control_items, page, on_select_page, collapsed, hotbar_dragged)}
                }
                if !dra_items.is_empty() {
                    {nav_group("Dynamic Resource Allocation", "▦", &[], &[], &dra_items, page, on_select_page, collapsed, hotbar_dragged)}
                }
                if !system_items.is_empty() {
                    {nav_group("System", "⚒", &[], &[], &system_items, page, on_select_page, collapsed, hotbar_dragged)}
                }

                {nav_item("Helm Releases", "⎈", Page::HelmReleases, page, on_select_page, hotbar_dragged)}
                {nav_tree_group(
                    "Flux",
                    "⧉",
                    &[
                        NavEntry::Item(
                            "Dashboard",
                            "⧉",
                            Page::Flux(FluxView::Dashboard),
                        ),
                        NavEntry::Item(
                            "Kustomizations",
                            "⌗",
                            Page::Flux(FluxView::Kustomizations),
                        ),
                        NavEntry::Item(
                            "Helm Releases",
                            "⎈",
                            Page::Flux(FluxView::HelmReleases),
                        ),
                        NavEntry::Group("Sources", "⛁", &[
                            NavEntry::Item(
                                "Git Repositories",
                                "⛁",
                                Page::Flux(FluxView::GitRepositories),
                            ),
                            NavEntry::Item(
                                "OCI Repositories",
                                "⛁",
                                Page::Flux(FluxView::OciRepositories),
                            ),
                            NavEntry::Item(
                                "Helm Repositories",
                                "⛁",
                                Page::Flux(FluxView::HelmRepositories),
                            ),
                            NavEntry::Item("Buckets", "⛁", Page::Flux(FluxView::Buckets)),
                            NavEntry::Item(
                                "External Artifacts",
                                "⛁",
                                Page::Flux(FluxView::ExternalArtifacts),
                            ),
                        ]),
                        NavEntry::Group("Image Automation", "◫", &[
                            NavEntry::Item(
                                "Image Repositories",
                                "◫",
                                Page::Flux(FluxView::ImageRepositories),
                            ),
                            NavEntry::Item(
                                "Image Policies",
                                "◫",
                                Page::Flux(FluxView::ImagePolicies),
                            ),
                            NavEntry::Item(
                                "Image Update Automations",
                                "◫",
                                Page::Flux(FluxView::ImageUpdateAutomations),
                            ),
                        ]),
                        NavEntry::Group("Notifications", "✉", &[
                            NavEntry::Item("Alerts", "✉", Page::Flux(FluxView::Alerts)),
                            NavEntry::Item(
                                "Providers",
                                "✉",
                                Page::Flux(FluxView::Providers),
                            ),
                            NavEntry::Item(
                                "Receivers",
                                "✉",
                                Page::Flux(FluxView::Receivers),
                            ),
                        ]),
                    ],
                    page,
                    on_select_page,
                    collapsed,
                    hotbar_dragged,
                )}
                if eso_present {
                    {nav_group("External Secrets", "☁", &eso_labels, &eso_targets, &[], page, on_select_page, collapsed, hotbar_dragged)}
                }
                if discovering && discovery.is_empty() {
                    div { class: "nav-item nav-discovering",
                        span { class: "nav-icon", "◌" }
                        span { class: "nav-label", "Discovering…" }
                    }
                }
                if definitions.is_some() || !crd_folders.is_empty() {
                    {nav_custom_resources(
                        definitions,
                        &crd_folders,
                        page,
                        on_select_page,
                        collapsed,
                        hotbar_dragged,
                    )}
                }
                if !more_items.is_empty() {
                    {nav_group("More", "⋯", &[], &[], &more_items, page, on_select_page, collapsed, hotbar_dragged)}
                }
            }
        }
    }
}

/// A collapsible navigator group: a header row with icon, label and caret,
/// and its children (static pages plus discovery-driven extras) indented
/// below. Expanded groups are shared across the navigator via the signal.
#[allow(clippy::too_many_arguments)]
fn nav_group(
    label: &'static str,
    icon: &'static str,
    labels: &[&'static str],
    targets: &[Page],
    // Extra children from discovery: `(key, label, target)` triples,
    // rendered after the static ones.
    extra: &[(String, String, Page)],
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    mut collapsed: Signal<Vec<String>>,
    hotbar_dragged: Signal<Option<Page>>,
) -> Element {
    let is_collapsed = !collapsed.read().iter().any(|g| g == label);
    let caret = if is_collapsed { "▸" } else { "▾" };
    let group_name = label.to_string();
    let mut children: Vec<Element> = labels
        .iter()
        .zip(targets.iter())
        .map(|(l, t)| {
            let target = t.clone();
            let active = page == Some(&target);
            let active_cls = if active { "active" } else { "" };
            let key = target.title().to_string();
            let drag_target = target.clone();
            let mut drag_start = hotbar_dragged;
            let mut drag_end = hotbar_dragged;
            rsx! {
                div {
                    key: "{key}",
                    class: "nav-item {active_cls}",
                    draggable: true,
                    onclick: move |_| on_select_page.call(target.clone()),
                    ondragstart: move |_: DragEvent| drag_start.set(Some(drag_target.clone())),
                    ondragend: move |_| drag_end.set(None),
                    span { class: "nav-label", "{l}" }
                }
            }
        })
        .collect();
    for (key, l, t) in extra {
        let target = t.clone();
        let active = page == Some(&target);
        let active_cls = if active { "active" } else { "" };
        let key = key.clone();
        let label = l.clone();
        let drag_target = target.clone();
        let mut drag_start = hotbar_dragged;
        let mut drag_end = hotbar_dragged;
        children.push(rsx! {
            div {
                key: "{key}",
                class: "nav-item {active_cls}",
                draggable: true,
                onclick: move |_| on_select_page.call(target.clone()),
                ondragstart: move |_: DragEvent| drag_start.set(Some(drag_target.clone())),
                ondragend: move |_| drag_end.set(None),
                span { class: "nav-label", "{label}" }
            }
        });
    }
    rsx! {
        div {
            class: "nav-item",
            onclick: move |_| {
                let mut c = collapsed.write();
                if let Some(pos) = c.iter().position(|g| g == &group_name) {
                    c.remove(pos);
                } else {
                    c.push(group_name.clone());
                }
            },
            span { class: "nav-icon", "{icon}" }
            span { class: "nav-label", "{label}" }
            span { class: "nav-caret", "{caret}" }
        }
        if !is_collapsed {
            div { class: "nav-group-children", {children.into_iter()} }
        }
    }
}

/// The Custom Resources section: a
/// "Definitions" page (the CRD objects themselves) first, then one
/// collapsible folder per API group (named by the raw group string) holding
/// that group's CRD kinds under humanized names ("Virtual Service").
fn nav_custom_resources(
    definitions: Option<&DiscoveryEntry>,
    folders: &[(String, Vec<&DiscoveryEntry>)],
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    mut collapsed: Signal<Vec<String>>,
    hotbar_dragged: Signal<Option<Page>>,
) -> Element {
    let section = "Custom Resources";
    let is_collapsed = !collapsed.read().iter().any(|g| g == section);
    let caret = if is_collapsed { "▸" } else { "▾" };
    let section_name = section.to_string();

    let mut children: Vec<Element> = Vec::new();
    if let Some(entry) = definitions {
        let target = Page::Generic(entry.id.clone());
        let active = page == Some(&target);
        let active_cls = if active { "active" } else { "" };
        let def_key = "definitions".to_string();
        let drag_target = target.clone();
        let mut drag_start = hotbar_dragged;
        let mut drag_end = hotbar_dragged;
        children.push(rsx! {
            div {
                key: "{def_key}",
                class: "nav-item {active_cls}",
                draggable: true,
                onclick: move |_| on_select_page.call(target.clone()),
                ondragstart: move |_: DragEvent| drag_start.set(Some(drag_target.clone())),
                ondragend: move |_| drag_end.set(None),
                span { class: "nav-label", "Definitions" }
            }
        });
    }
    for (group, entries) in folders {
        let folder_key = format!("cr-folder:{group}");
        // Materialized before `folder_key` is moved into the toggle closure.
        let child_key = format!("{folder_key}-children");
        let folder_collapsed = !collapsed.read().contains(&folder_key);
        let folder_caret = if folder_collapsed { "▸" } else { "▾" };
        let items: Vec<Element> = entries
            .iter()
            .map(|entry| {
                let target = Page::Generic(entry.id.clone());
                let active = page == Some(&target);
                let active_cls = if active { "active" } else { "" };
                let key = entry.id.clone();
                let label = crate::discovery::humanize_kind(&entry.kind);
                let drag_target = target.clone();
                let mut drag_start = hotbar_dragged;
                let mut drag_end = hotbar_dragged;
                rsx! {
                    div {
                        key: "{key}",
                        class: "nav-item {active_cls}",
                        draggable: true,
                        onclick: move |_| on_select_page.call(target.clone()),
                        ondragstart: move |_: DragEvent| drag_start.set(Some(drag_target.clone())),
                        ondragend: move |_| drag_end.set(None),
                        span { class: "nav-label", "{label}" }
                    }
                }
            })
            .collect();
        children.push(rsx! {
            div {
                key: "{folder_key}",
                class: "nav-item",
                onclick: move |_| {
                    let mut c = collapsed.write();
                    if let Some(pos) = c.iter().position(|g| g == &folder_key) {
                        c.remove(pos);
                    } else {
                        c.push(folder_key.clone());
                    }
                },
                span { class: "nav-label", "{group}" }
                span { class: "nav-caret", "{folder_caret}" }
            }
        });
        if !folder_collapsed {
            children.push(rsx! {
                div {
                    key: "{child_key}",
                    class: "nav-group-children",
                    {items.into_iter()}
                }
            });
        }
    }

    rsx! {
        div {
            key: "{section}",
            class: "nav-item",
            onclick: move |_| {
                let mut c = collapsed.write();
                if let Some(pos) = c.iter().position(|g| g == &section_name) {
                    c.remove(pos);
                } else {
                    c.push(section_name.clone());
                }
            },
            span { class: "nav-icon", "⬡" }
            span { class: "nav-label", "{section}" }
            span { class: "nav-caret", "{caret}" }
        }
        if !is_collapsed {
            div { class: "nav-group-children", {children.into_iter()} }
        }
    }
}

fn nav_item(
    label: &str,
    icon: &str,
    target: Page,
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    hotbar_dragged: Signal<Option<Page>>,
) -> Element {
    let active = page == Some(&target);
    let active_cls = if active { "active" } else { "" };
    let drag_target = target.clone();
    let mut drag_start = hotbar_dragged;
    let mut drag_end = hotbar_dragged;
    rsx! {
        div {
            class: "nav-item {active_cls}",
            draggable: true,
            onclick: move |_| on_select_page.call(target.clone()),
            ondragstart: move |_: DragEvent| drag_start.set(Some(drag_target.clone())),
            ondragend: move |_| drag_end.set(None),
            span { class: "nav-icon", "{icon}" }
            span { class: "nav-label", "{label}" }
        }
    }
}

/// One entry of a tree-style navigator group: a clickable page, or a
/// collapsible subgroup of entries. The Flux menu nests Sources, Image
/// Automation and Notifications.
enum NavEntry {
    Item(&'static str, &'static str, Page),
    Group(&'static str, &'static str, &'static [NavEntry]),
}

/// Render tree entries as sidebar elements (recursive for nested groups).
fn render_entries(
    entries: &[NavEntry],
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    mut collapsed: Signal<Vec<String>>,
    hotbar_dragged: Signal<Option<Page>>,
) -> Vec<Element> {
    entries
        .iter()
        .enumerate()
        .map(|(i, entry)| match entry {
            NavEntry::Item(label, icon, target) => {
                let target = target.clone();
                let label = *label;
                let icon = *icon;
                let active = page == Some(&target);
                let active_cls = if active { "active" } else { "" };
                let drag_target = target.clone();
                let mut drag_start = hotbar_dragged;
                let mut drag_end = hotbar_dragged;
                rsx! {
                    div {
                        key: "{i}-{label}",
                        class: "nav-item {active_cls}",
                        draggable: true,
                        onclick: move |_| on_select_page.call(target.clone()),
                        ondragstart: move |_: DragEvent| drag_start.set(Some(drag_target.clone())),
                        ondragend: move |_| drag_end.set(None),
                        span { class: "nav-icon", "{icon}" }
                        span { class: "nav-label", "{label}" }
                    }
                }
            }
            NavEntry::Group(label, icon, children) => {
                let label = *label;
                let icon = *icon;
                let is_collapsed = !collapsed.read().iter().any(|g| g == label);
                let caret = if is_collapsed { "▸" } else { "▾" };
                let group_name = label.to_string();
                let children =
                    render_entries(children, page, on_select_page, collapsed, hotbar_dragged);
                rsx! {
                    div {
                        key: "{i}-{label}",
                        div {
                            class: "nav-item",
                            onclick: move |_| {
                                let mut c = collapsed.write();
                                if let Some(pos) = c.iter().position(|g| g == &group_name) {
                                    c.remove(pos);
                                } else {
                                    c.push(group_name.clone());
                                }
                            },
                            span { class: "nav-icon", "{icon}" }
                            span { class: "nav-label", "{label}" }
                            span { class: "nav-caret", "{caret}" }
                        }
                        if !is_collapsed {
                            div { class: "nav-group-children", {children.into_iter()} }
                        }
                    }
                }
            }
        })
        .collect()
}

/// A collapsible navigator group whose children form a tree (used for the
/// Flux section).
fn nav_tree_group(
    label: &'static str,
    icon: &'static str,
    entries: &[NavEntry],
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    mut collapsed: Signal<Vec<String>>,
    hotbar_dragged: Signal<Option<Page>>,
) -> Element {
    let is_collapsed = !collapsed.read().iter().any(|g| g == label);
    let caret = if is_collapsed { "▸" } else { "▾" };
    let group_name = label.to_string();
    let children: Vec<Element> =
        render_entries(entries, page, on_select_page, collapsed, hotbar_dragged);
    rsx! {
        div {
            class: "nav-item",
            onclick: move |_| {
                let mut c = collapsed.write();
                if let Some(pos) = c.iter().position(|g| g == &group_name) {
                    c.remove(pos);
                } else {
                    c.push(group_name.clone());
                }
            },
            span { class: "nav-icon", "{icon}" }
            span { class: "nav-label", "{label}" }
            span { class: "nav-caret", "{caret}" }
        }
        if !is_collapsed {
            div { class: "nav-group-children", {children.into_iter()} }
        }
    }
}

/// Bottom status bar: cluster, version, namespace selector, connection state.
#[component]
pub fn StatusBar(
    context: Option<String>,
    conn: ConnState,
    namespaces: Vec<String>,
    ns_filter: Vec<String>,
    on_namespace: EventHandler<Vec<String>>,
) -> Element {
    let mut forwards = use_signal(portforward::list);
    let mut ai_runs = use_signal(crate::ai::list_runs);
    let mut process_panel_open = use_signal(|| false);
    use_future(move || async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        loop {
            ticker.tick().await;
            forwards.set(portforward::list());
            ai_runs.set(crate::ai::list_runs());
        }
    });
    let forwards_value = forwards.read().clone();
    let ai_runs_value = ai_runs.read().clone();
    let process_count = forwards_value.len() + ai_runs_value.len();

    let (dot, label, cls) = match &conn {
        ConnState::Connected { .. } => ("ok", "Connected", "conn-ok"),
        ConnState::Connecting => ("notice", "Connecting…", ""),
        ConnState::Failed(_) => ("error", "Connection failed", "conn-fail"),
        ConnState::Disconnected => ("vague", "Disconnected", ""),
    };
    let version = match &conn {
        ConnState::Connected { conn } => conn.version.clone(),
        _ => None,
    };
    let context_label = context.unwrap_or_else(|| "no cluster".into());
    rsx! {
        div { class: "statusbar",
            div { class: "statusbar-item",
                span { class: "status-dot {dot}" }
                span { "{context_label}" }
                if let Some(v) = version {
                    span { class: "dim", "{v}" }
                }
            }
            div { class: "spacer" }
            div { class: "status-processes",
                button {
                    class: "status-process-button",
                    title: "View and stop background port-forwards",
                    onclick: move |_| process_panel_open.set(!process_panel_open()),
                    "Processes"
                    if process_count > 0 {
                        span { class: "process-count", "{process_count}" }
                    }
                }
                if process_panel_open() {
                    div {
                        class: "ctx-backdrop",
                        onclick: move |_| process_panel_open.set(false),
                    }
                    div { class: "status-process-panel",
                        div { class: "status-process-heading", "Background Processes" }
                        if forwards_value.is_empty() && ai_runs_value.is_empty() {
                            div { class: "status-process-empty", "No active background processes" }
                        } else {
                            if !forwards_value.is_empty() {
                                div { class: "status-process-section", "Port Forwards" }
                                for forward in forwards_value.clone() {
                                    {
                                        let mut forwards = forwards;
                                        let id = forward.id;
                                        let summary = format!(
                                            "127.0.0.1:{} → {}:{}",
                                            forward.local_port, forward.pod, forward.pod_port
                                        );
                                        let target = format!(
                                            "{} · {}/{}",
                                            forward.cluster, forward.namespace, forward.pod
                                        );
                                        rsx! {
                                            div { key: "forward-{id}", class: "status-process-row",
                                                div { class: "status-process-details",
                                                    div { class: "status-process-summary", "{summary}" }
                                                    div { class: "status-process-target", "{target}" }
                                                }
                                                button {
                                                    class: "status-process-stop",
                                                    title: "Stop port-forward",
                                                    onclick: move |_| {
                                                        portforward::stop(id);
                                                        forwards.set(portforward::list());
                                                    },
                                                    "Stop"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            if !ai_runs_value.is_empty() {
                                div { class: "status-process-section", "Ask AI" }
                                for run in ai_runs_value.clone() {
                                    {
                                        let id = run.id;
                                        let mode = match run.mode {
                                            crate::ai::ChatMode::Ask => "Ask",
                                            crate::ai::ChatMode::Agent => "Agent",
                                        };
                                        let summary = format!("{mode} · {}", run.prompt);
                                        let target = run.cluster.clone();
                                        rsx! {
                                            div { key: "ai-{id}", class: "status-process-row",
                                                div { class: "status-process-details",
                                                    div { class: "status-process-summary", "{summary}" }
                                                    div { class: "status-process-target", "{target}" }
                                                }
                                                button {
                                                    class: "status-process-stop",
                                                    title: "Stop AI run",
                                                    onclick: move |_| crate::ai::cancel_run(id),
                                                    "Stop"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            NamespaceFilter {
                namespaces: namespaces,
                selected: ns_filter,
                on_change: on_namespace,
            }
            div { class: "statusbar-item {cls}", "{label}" }
            super::update::VersionButton {}
        }
    }
}

/// The status-bar namespace scope picker: a button showing the current scope
/// and a checkbox popover for selecting several namespaces at once (an empty
/// selection means all namespaces). The panel opens upward over the status
/// bar; the shared transparent backdrop closes it on outside click.
#[component]
fn NamespaceFilter(
    namespaces: Vec<String>,
    selected: Vec<String>,
    on_change: EventHandler<Vec<String>>,
) -> Element {
    let mut open = use_signal(|| false);
    let label = if selected.is_empty() {
        "All namespaces".to_string()
    } else if selected.len() == 1 {
        selected[0].clone()
    } else {
        format!("{} namespaces", selected.len())
    };
    let is_open = open();
    let ns_count = namespaces.len();
    rsx! {
        div { class: "ns-picker",
            if is_open {
                div { class: "ctx-backdrop", onclick: move |_| open.set(false) }
            }
            button {
                class: "ns-select",
                title: "Namespace scope",
                onclick: move |_| open.set(!open()),
                "{label}"
                span { class: "nav-caret", "▾" }
            }
            if is_open {
                div { class: "ns-picker-panel",
                    button {
                        class: "ns-picker-row",
                        onclick: {
                            move |_| on_change.call(Vec::new())
                        },
                        span { class: "ns-check", {if selected.is_empty() { "✓" } else { "" }} }
                        "All namespaces"
                    }
                    div { class: "ctx-sep" }
                    for ns in namespaces {
                        button {
                            key: "{ns}",
                            class: "ns-picker-row",
                            onclick: {
                                let selected = selected.clone();
                                let ns = ns.clone();
                                move |_| {
                                    let mut next = selected.clone();
                                    if let Some(pos) = next.iter().position(|x| *x == ns) {
                                        next.remove(pos);
                                    } else {
                                        next.push(ns.clone());
                                    }
                                    // Picking every namespace individually is the
                                    // same scope as "all namespaces".
                                    if next.len() == ns_count {
                                        next.clear();
                                    }
                                    on_change.call(next);
                                }
                            },
                            span { class: "ns-check", {if selected.contains(&ns) { "✓" } else { "" }} }
                            "{ns}"
                        }
                    }
                }
            }
        }
    }
}
