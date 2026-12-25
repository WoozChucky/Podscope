//! App chrome: top bar, left navigator and status bar.

use std::time::Duration;

use dioxus::prelude::*;
use podscope_core::clusters::{
    cluster_menu, display_name, AddKubeconfig, ClusterCommand, ClusterEntry, ADD_KUBECONFIG,
    FORGET_FILE, FORGET_FILE_TIP,
};
use podscope_core::main_window::WindowMessage;
use podscope_core::navigation::{
    ask_ai_tip, can_fill_empty_slot, connection_label, empty_slot_label, is_expanded,
    namespace_scope_label, nav_sections, shows_empty_slot, split_tip, toggle_namespace,
    window_title, NavEntry, NavFolder, NavLink, NavSection, ProcessRow, ASK_AI, CLOSE_CLUSTER_TAB,
    NEW_WINDOW_TIP, NEXT_BANK, PREVIOUS_BANK, REMOVE_FROM_HOTBAR,
};
pub use podscope_core::navigation::{HotbarCommand, TabView};
use podscope_core::palette::{toggle_theme_label, SEARCH, SEARCH_KEY, SEARCH_TIP};
use podscope_core::processes::{self, ProcessMessage, Processes};
use podscope_core::update_view::Updates;

use crate::app::{ConnState, Page};
// Alias: the navigator has its own `NavEntry` for the Flux nav tree.
use crate::discovery::NavEntry as DiscoveryEntry;
use crate::k8s::{ContextInfo, Problem};
use crate::part::{use_part, Part};
use crate::settings::{ClusterPref, Theme};
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuItem};
use crate::ui::icons::{Icon, IconName, Symbol};
use crate::ui::notice;

/// The menu of a cluster, or of its tab if `tab` is the id of that.
fn cluster_menu_items(
    context: &str,
    tab: Option<u64>,
    on_command: EventHandler<(String, ClusterCommand)>,
) -> Vec<MenuItem> {
    let action = |label, command| {
        let context = context.to_string();
        let run = move |()| on_command.call((context.clone(), command));
        MenuItem::action(label, Callback::new(run))
    };
    let entry = |entry| match entry {
        ClusterEntry::Item(label, command) => action(label, command),
        ClusterEntry::Separator => MenuItem::separator(),
        ClusterEntry::Submenu(label, items) => {
            let items = items.into_iter();
            let items = items.map(|(label, command)| action(label, command));
            MenuItem::submenu(label, items.collect())
        }
    };
    cluster_menu(tab, None).into_iter().map(entry).collect()
}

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
    on_open_palette: EventHandler<()>,
    /// Open the page of a command in the hotbar, or run its prompt.
    on_hotbar_command: EventHandler<WindowMessage>,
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
    /// A command of the menu of a tab, for the context of that tab.
    on_cluster_command: EventHandler<(String, ClusterCommand)>,
) -> Element {
    // Shared context-menu overlay (for the tab strip's right-click menu).
    let menu = use_menu_ctx();

    let page_title = page.as_ref().map(Page::title);
    use_window_title(window_title(context, page_title.clone()));
    let theme_tip = toggle_theme_label(theme);
    let theme_icon = if theme == Theme::Dark { "☀" } else { "☾" };

    let is_dragging = hotbar_dragged.read().is_some();
    // The hotbar shows all its places while a page is dragged. They must not move
    // away from the mouse then, so the search stays as wide as it was.
    let mut search_width = use_signal(|| None::<f64>);
    let search_style = match *search_width.read() {
        Some(width) if is_dragging => format!("flex: 0 0 {width}px;"),
        _ => String::new(),
    };

    rsx! {
        CaptionBar {
            class: "topbar",
            may_close: |()| notice::may_close(),
            div {
                class: "hotbar",
                title: SEARCH_TIP,
                style: search_style,
                onresize: move |ev: Event<ResizeData>| {
                    if let Ok(size) = ev.get_border_box_size() {
                        if hotbar_dragged.peek().is_none() {
                            search_width.set(Some(size.width));
                        }
                    }
                },
                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                onclick: move |_| on_open_palette.call(()),
                span { "⌕" }
                span { {SEARCH} }
                kbd { {SEARCH_KEY} }
            }
            div { class: "hotbar-pins",
                if hotbar_bank_count > 1 {
                    button {
                        class: "hotbar-bank-btn",
                        title: PREVIOUS_BANK,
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
                            let icon = command.icon;
                            let drag_page = page.clone();
                            let is_missing = command.is_missing();
                            let tip = command.tip();
                            let menu_key = key.clone();
                            let clicked = command.clone();
                            let use_command = move || {
                                if let Some(message) = clicked.message() {
                                    on_hotbar_command.call(message);
                                }
                            };
                            let use_from_menu = use_command.clone();
                            let use_label = command.use_label();
                            let oncontextmenu = move |ev: MouseEvent| {
                                let mut items = Vec::new();
                                if let Some(label) = use_label {
                                    let use_command = use_from_menu.clone();
                                    let run = Callback::new(move |()| use_command());
                                    items.push(MenuItem::action(label, run));
                                }
                                let key = menu_key.clone();
                                items.push(MenuItem::action(
                                    REMOVE_FROM_HOTBAR,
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
                                    onclick: move |_| use_command(),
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
                                    span { class: "hotbar-pin-icon", Symbol { symbol: "{icon}" } }
                                    span { class: "hotbar-pin-label", "{label}" }
                                }
                            }
                        }
                        None if !shows_empty_slot(&hotbar_commands, slot, is_dragging) => rsx! {},
                        None => {
                            let current_page = page.clone();
                            let label = empty_slot_label(page_title.as_deref(), is_page_pinned);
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
                                    disabled: !can_fill_empty_slot(page.is_some(), is_page_pinned, is_dragging),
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
                        title: NEXT_BANK,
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
                        let menu_name = name.clone();
                        let oncontextmenu = move |ev: MouseEvent| {
                            let items = cluster_menu_items(&menu_name, Some(id), on_cluster_command);
                            ctx_menu_event(ev, menu, items);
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
                                    title: CLOSE_CLUSTER_TAB,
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
                title: NEW_WINDOW_TIP,
                disabled: !new_window_enabled,
                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                onclick: move |_| on_open_new_window.call(()),
                Icon { name: IconName::NewWindow }
            }
            button {
                class: if split_active { "split-view-btn active" } else { "split-view-btn" },
                title: split_tip(split_active),
                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                onclick: move |_| on_toggle_split.call(()),
                Icon { name: IconName::Split }
            }
            button {
                class: if ask_enabled { "ask-ai-btn" } else { "ask-ai-btn disabled" },
                title: ask_ai_tip(ask_enabled),
                disabled: !ask_enabled,
                onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                onclick: move |_| on_ask_ai.call(()),
                AssistantIcon { size: 14 }
                span { {ASK_AI} }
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
///
/// `may_close` can keep the window open, and then says why.
#[component]
pub fn CaptionBar(class: String, may_close: Callback<(), bool>, children: Element) -> Element {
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
        move |_| {
            if may_close.call(()) {
                window.close();
            }
        }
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
            for d in podscope_core::object_menu::ToolIcon::Assistant.strokes() {
                path { d: *d }
            }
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
    /// The open groups of the navigator.
    expanded: Vec<String>,
    on_toggle_group: EventHandler<String>,
    hotbar_dragged: Signal<Option<Page>>,
    /// A command of the menu of a cluster, for its context.
    on_cluster_command: EventHandler<(String, ClusterCommand)>,
    on_add_kubeconfig: EventHandler<AddKubeconfig>,
    /// Stop using an added kubeconfig file.
    on_forget_file: EventHandler<std::path::PathBuf>,
) -> Element {
    let page = page.as_ref();
    let groups = NavGroups {
        expanded,
        on_toggle: on_toggle_group,
    };
    // Shared context-menu overlay (cluster rows + the add button).
    let menu = use_menu_ctx();

    let sections = nav_sections(
        &discovery,
        discovering,
        crate::extensions::builtin_registry().navigation(),
    );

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
                        title: ADD_KUBECONFIG,
                        onclick: move |ev: MouseEvent| {
                            ev.stop_propagation();
                            let item = |way: AddKubeconfig| {
                                let add = move |()| on_add_kubeconfig.call(way);
                                MenuItem::action(way.label(), Callback::new(add))
                            };
                            let items = AddKubeconfig::ALL.map(item).to_vec();
                            ctx_menu_event(ev, menu, items);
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
                                title: FORGET_FILE_TIP,
                                onclick: move |_| on_forget_file.call(file.clone()),
                                {FORGET_FILE}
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
                        let display = display_name(&ctx.name, pref);
                        let icon_color = pref.and_then(|p| p.color.clone());
                        // "color: inherit" (not "") when no custom color:
                        // dioxus's style diff merges — an empty value would
                        // leave the previous inline color in place.
                        let icon_style = icon_color
                            .as_ref()
                            .map(|c| format!("color: {c};"))
                            .unwrap_or_else(|| "color: inherit;".to_string());
                        let menu_name = ctx.name.clone();
                        let oncontextmenu = move |ev: MouseEvent| {
                            let items = cluster_menu_items(&menu_name, None, on_cluster_command);
                            ctx_menu_event(ev, menu, items);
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

                for section in sections {
                    Fragment {
                        key: "{section.label()}",
                        {nav_section(&section, page, on_select_page, &groups, hotbar_dragged)}
                    }
                }
            }
        }
    }
}

/// Which groups of the navigator are open, and what opens and closes them.
struct NavGroups {
    expanded: Vec<String>,
    on_toggle: EventHandler<String>,
}

/// One row at the top level of the navigator and what is below it.
fn nav_section(
    section: &NavSection,
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    groups: &NavGroups,
    hotbar_dragged: Signal<Option<Page>>,
) -> Element {
    match section {
        NavSection::Page {
            label,
            icon,
            target,
        } => nav_item(
            label,
            icon,
            target.clone(),
            page,
            on_select_page,
            hotbar_dragged,
        ),
        NavSection::Group { label, icon, links } => nav_group(
            label,
            icon,
            links,
            page,
            on_select_page,
            groups,
            hotbar_dragged,
        ),
        NavSection::Tree {
            label,
            icon,
            entries,
        } => nav_tree_group(
            label,
            icon,
            entries,
            page,
            on_select_page,
            groups,
            hotbar_dragged,
        ),
        NavSection::Discovering { label, icon } => rsx! {
            div { class: "nav-item nav-discovering",
                span { class: "nav-icon", Symbol { symbol: "{icon}" } }
                span { class: "nav-label", "{label}" }
            }
        },
        NavSection::CustomResources {
            label,
            icon,
            definitions,
            folders,
        } => nav_custom_resources(
            label,
            icon,
            definitions.as_ref(),
            folders,
            page,
            on_select_page,
            groups,
            hotbar_dragged,
        ),
    }
}

/// A collapsible navigator group: a header row with icon, label and caret,
/// and its children indented below. Expanded groups are shared across the
/// navigator via the signal.
fn nav_group(
    label: &'static str,
    icon: &'static str,
    links: &[NavLink],
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    groups: &NavGroups,
    hotbar_dragged: Signal<Option<Page>>,
) -> Element {
    let on_toggle = groups.on_toggle;
    let is_collapsed = !is_expanded(&groups.expanded, label);
    let caret = if is_collapsed { "▸" } else { "▾" };
    let group_name = label.to_string();
    let children: Vec<Element> = links
        .iter()
        .map(|link| nav_link(link, page, on_select_page, hotbar_dragged))
        .collect();
    rsx! {
        div {
            class: "nav-item",
            onclick: move |_| on_toggle.call(group_name.clone()),
            span { class: "nav-icon", Symbol { symbol: "{icon}" } }
            span { class: "nav-label", "{label}" }
            span { class: "nav-caret", Symbol { symbol: "{caret}" } }
        }
        if !is_collapsed {
            div { class: "nav-group-children", {children.into_iter()} }
        }
    }
}

/// A page inside a navigator group.
fn nav_link(
    link: &NavLink,
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    hotbar_dragged: Signal<Option<Page>>,
) -> Element {
    let target = link.target.clone();
    let active = page == Some(&target);
    let active_cls = if active { "active" } else { "" };
    let drag_target = target.clone();
    let mut drag_start = hotbar_dragged;
    let mut drag_end = hotbar_dragged;
    rsx! {
        div {
            key: "{link.key}",
            class: "nav-item {active_cls}",
            draggable: true,
            onclick: move |_| on_select_page.call(target.clone()),
            ondragstart: move |_: DragEvent| drag_start.set(Some(drag_target.clone())),
            ondragend: move |_| drag_end.set(None),
            span { class: "nav-label", "{link.label}" }
        }
    }
}

/// The Custom Resources section: a
/// "Definitions" page (the CRD objects themselves) first, then one
/// collapsible folder per API group (named by the raw group string) holding
/// that group's CRD kinds under humanized names ("Virtual Service").
#[allow(clippy::too_many_arguments)]
fn nav_custom_resources(
    section: &'static str,
    icon: &'static str,
    definitions: Option<&NavLink>,
    folders: &[NavFolder],
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    groups: &NavGroups,
    hotbar_dragged: Signal<Option<Page>>,
) -> Element {
    let on_toggle = groups.on_toggle;
    let is_collapsed = !is_expanded(&groups.expanded, section);
    let caret = if is_collapsed { "▸" } else { "▾" };
    let section_name = section.to_string();

    let mut children: Vec<Element> = Vec::new();
    if let Some(link) = definitions {
        children.push(nav_link(link, page, on_select_page, hotbar_dragged));
    }
    for folder in folders {
        let group = folder.group.clone();
        let folder_key = folder.key.clone();
        // Materialized before `folder_key` is moved into the toggle closure.
        let child_key = format!("{folder_key}-children");
        let folder_collapsed = !is_expanded(&groups.expanded, &folder_key);
        let folder_caret = if folder_collapsed { "▸" } else { "▾" };
        let items: Vec<Element> = folder
            .links
            .iter()
            .map(|link| nav_link(link, page, on_select_page, hotbar_dragged))
            .collect();
        children.push(rsx! {
            div {
                key: "{folder_key}",
                class: "nav-item",
                onclick: move |_| on_toggle.call(folder_key.clone()),
                span { class: "nav-label", "{group}" }
                span { class: "nav-caret", Symbol { symbol: "{folder_caret}" } }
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
            onclick: move |_| on_toggle.call(section_name.clone()),
            span { class: "nav-icon", Symbol { symbol: "{icon}" } }
            span { class: "nav-label", "{section}" }
            span { class: "nav-caret", Symbol { symbol: "{caret}" } }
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
            span { class: "nav-icon", Symbol { symbol: "{icon}" } }
            span { class: "nav-label", "{label}" }
        }
    }
}

/// Render tree entries as sidebar elements (recursive for nested groups).
fn render_entries(
    entries: &[NavEntry],
    page: Option<&Page>,
    on_select_page: EventHandler<Page>,
    groups: &NavGroups,
    hotbar_dragged: Signal<Option<Page>>,
) -> Vec<Element> {
    let on_toggle = groups.on_toggle;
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
                        span { class: "nav-icon", Symbol { symbol: "{icon}" } }
                        span { class: "nav-label", "{label}" }
                    }
                }
            }
            NavEntry::Group(label, icon, children) => {
                let label = *label;
                let icon = *icon;
                let is_collapsed = !is_expanded(&groups.expanded, label);
                let caret = if is_collapsed { "▸" } else { "▾" };
                let group_name = label.to_string();
                let children =
                    render_entries(children, page, on_select_page, groups, hotbar_dragged);
                rsx! {
                    div {
                        key: "{i}-{label}",
                        div {
                            class: "nav-item",
                            onclick: move |_| on_toggle.call(group_name.clone()),
                            span { class: "nav-icon", Symbol { symbol: "{icon}" } }
                            span { class: "nav-label", "{label}" }
                            span { class: "nav-caret", Symbol { symbol: "{caret}" } }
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
    groups: &NavGroups,
    hotbar_dragged: Signal<Option<Page>>,
) -> Element {
    let on_toggle = groups.on_toggle;
    let is_collapsed = !is_expanded(&groups.expanded, label);
    let caret = if is_collapsed { "▸" } else { "▾" };
    let group_name = label.to_string();
    let children: Vec<Element> =
        render_entries(entries, page, on_select_page, groups, hotbar_dragged);
    rsx! {
        div {
            class: "nav-item",
            onclick: move |_| on_toggle.call(group_name.clone()),
            span { class: "nav-icon", Symbol { symbol: "{icon}" } }
            span { class: "nav-label", "{label}" }
            span { class: "nav-caret", Symbol { symbol: "{caret}" } }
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
    updates: Part<Updates>,
) -> Element {
    let (dot, cls) = match &conn {
        ConnState::Connected { .. } => ("ok", "conn-ok"),
        ConnState::Connecting => ("notice", ""),
        ConnState::Failed(_) => ("error", "conn-fail"),
        ConnState::Disconnected => ("vague", ""),
    };
    let label = connection_label(&conn);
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
            ProcessesButton {}
            NamespaceFilter {
                namespaces: namespaces,
                selected: ns_filter,
                on_change: on_namespace,
            }
            div { class: "statusbar-item {cls}", "{label}" }
            super::update::VersionButton { updates }
        }
    }
}

/// What runs in the background, with a panel to stop it.
#[component]
fn ProcessesButton() -> Element {
    let part = use_part(Processes::default, |_, ()| {});
    let model = part.read();
    let (count, is_open) = (model.count(), model.is_open);
    let sections = model.sections();
    rsx! {
        div { class: "status-processes",
            button {
                class: "status-process-button",
                title: processes::TIP,
                onclick: move |_| part.send(ProcessMessage::Open(!is_open)),
                {processes::LABEL}
                if count > 0 {
                    span { class: "process-count", "{count}" }
                }
            }
            if is_open {
                div {
                    class: "ctx-backdrop",
                    onclick: move |_| part.send(ProcessMessage::Open(false)),
                }
                div { class: "status-process-panel",
                    div { class: "status-process-heading", {processes::TITLE} }
                    if sections.is_empty() {
                        div { class: "status-process-empty", {processes::EMPTY} }
                    }
                    for (kind, rows) in sections {
                        div { class: "status-process-section", {kind.title()} }
                        for ProcessRow { id, summary, target } in rows {
                            div { key: "{kind:?}-{id}", class: "status-process-row",
                                div { class: "status-process-details",
                                    div { class: "status-process-summary", "{summary}" }
                                    div { class: "status-process-target", "{target}" }
                                }
                                button {
                                    class: "status-process-stop",
                                    title: kind.stop_tip(),
                                    onclick: move |_| part.send(ProcessMessage::Stop(kind, id)),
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
    let label = namespace_scope_label(&selected);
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
                span { class: "nav-caret", Symbol { symbol: "▾" } }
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
                                move |_| on_change.call(toggle_namespace(&selected, &ns, ns_count))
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
