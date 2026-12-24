//! Draws the main window and the windows with pages of their own.

use std::collections::HashMap;
use std::rc::Rc;

use dioxus::prelude::*;
use podscope_core::integration_table::Source;
use podscope_core::main_window::{Dialog, MainWindow, WindowMessage as M, WindowRequest};
use podscope_core::navigation::{connection_hint, NO_CLUSTER, NO_PAGE};

use crate::eso::EsoView;
use crate::flux::FluxView;
use crate::k8s::ClusterConn;
use crate::part::{use_part, Part};
use crate::settings::{self, ClusterPref, Theme};
use crate::ui::ai_chat::{AiChatDrawer, BackgroundPromptModal};
use crate::ui::cluster_manager::{
    ClusterSettingsDialog, IconColorDialog, PasteKubeconfigDialog, RemoveClusterDialog,
};
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, ContextMenu, MenuItem, MenuState};
use crate::ui::cost_page::CostMonitoringPage;
use crate::ui::dock::{DockMinimizedBar, DockPanel, DockRequest};
use crate::ui::eso_pages::EsoDashboardPage;
use crate::ui::flux_pages::FluxDashboardPage;
use crate::ui::helm_releases::HelmReleasesPage;
use crate::ui::integration_list::IntegrationListPage;
use crate::ui::links;
use crate::ui::loading::LoadingIndicator;
use crate::ui::metrics_page::MetricsPage;
use crate::ui::notice::Notices;
use crate::ui::object_menu::{Jump, JumpSlot, NamespacePicker};
use crate::ui::overview::OverviewPage;
use crate::ui::palette::CommandPalette;
use crate::ui::placeholder::PlaceholderPage;
use crate::ui::port_forwards::PortForwardsPage;
use crate::ui::resource_list::ResourceListPage;
use crate::ui::shell::{use_window_title, CaptionBar, CaptionSpace, Sidebar, StatusBar, TopBar};
use crate::ui::update::UpdateCard;

/// App stylesheet, embedded so plain `cargo run` works without a dev server.
pub const STYLE: &str = include_str!("../assets/main.css");

pub use podscope_core::page::Page;
pub use podscope_core::workspace::*;

fn theme_name(theme: Theme) -> &'static str {
    match theme {
        Theme::Dark => "dark",
        Theme::Light => "light",
    }
}

/// A page without a connection.
#[component]
fn OfflinePage(title: String, conn: ConnState) -> Element {
    let hint = connection_hint(&conn);
    if conn != ConnState::Connecting {
        return rsx! { PlaceholderPage { title, hint } };
    }
    rsx! {
        div { class: "page",
            div { class: "page-toolbar", h2 { "{title}" } }
            div { class: "page-body", LoadingIndicator { message: hint } }
        }
    }
}

/// Limits a crash to the part of the window it happened in. Without it the
/// whole window would be replaced, with the navigation and all open tabs.
#[component]
pub fn CrashGuard(children: Element) -> Element {
    rsx! {
        ErrorBoundary {
            handle_error: |errors: ErrorContext| rsx! {
                div { class: "page-placeholder",
                    div { "This part of Podscope stopped working" }
                    if let Some(error) = errors.error() {
                        div { class: "dim", "{error}" }
                    }
                    button {
                        class: "btn",
                        onclick: move |_| errors.clear_errors(),
                        "Open it again"
                    }
                }
            },
            {children}
        }
    }
}

/// Dioxus only applies keys when diffing a keyed list. A key on a lone static
/// child does not remount it when the page changes, so put the active page in
/// a one-item keyed list to discard its hooks, tasks and selection together.
#[component]
fn PageIdentityBoundary(pane_key: String, page: Page, children: Element) -> Element {
    let identity = format!("{pane_key}-{page:?}");
    rsx! {
        for key in [identity] {
            div {
                key: "{key}",
                class: "page-identity-boundary",
                CrashGuard { {children.clone()} }
            }
        }
    }
}

#[component]
fn ClusterPageView(
    pane_key: String,
    context: String,
    conn: ClusterConn,
    page: Page,
    ns_filter: Vec<String>,
    on_navigate: EventHandler<Page>,
    on_ask_ai: EventHandler<AskSeed>,
    on_open_dock: EventHandler<DockRequest>,
) -> Element {
    let page_key = format!("{pane_key}-{}", page.title());
    let identity = page.clone();
    // The slot is filled before the page opens, which then takes the jump.
    let JumpSlot(mut jumps) = use_context::<JumpSlot>();
    let jump_key = pane_key.clone();
    let on_jump = use_callback(move |jump: Jump| {
        let page = jump.page.clone();
        jumps.set(Some((jump_key.clone(), jump)));
        on_navigate.call(page);
    });
    let content = match page {
        Page::Overview => rsx! {
            OverviewPage {
                key: "{page_key}",
                conn: ConnState::Connected { conn },
                context: Some(context),
                on_navigate,
                on_jump,
            }
        },
        Page::PortForwards => rsx! {
            PortForwardsPage {
                key: "{page_key}",
                conn,
                ns_filter,
            }
        },
        Page::Metrics => rsx! {
            MetricsPage {
                key: "{page_key}",
                conn,
                ns_filter,
            }
        },
        Page::CostMonitoring => rsx! {
            CostMonitoringPage {
                key: "{page_key}",
                conn,
            }
        },
        Page::HelmReleases => rsx! {
            HelmReleasesPage {
                key: "{page_key}",
                conn,
                ns_filter,
                on_jump,
            }
        },
        Page::Flux(view) => match view {
            FluxView::Dashboard => rsx! {
                FluxDashboardPage {
                    key: "{page_key}",
                    conn,
                    on_navigate: move |view| on_navigate.call(Page::Flux(view)),
                }
            },
            other => rsx! {
                IntegrationListPage {
                    key: "{page_key}",
                    conn,
                    source: Source::Flux(other),
                    pane_key: pane_key.clone(),
                    ns_filter,
                    on_jump,
                    on_ask_ai,
                    on_open_dock,
                }
            },
        },
        Page::ExternalSecrets(view) => match view {
            EsoView::Dashboard => rsx! {
                EsoDashboardPage {
                    key: "{page_key}",
                    conn,
                    on_navigate: move |view| on_navigate.call(Page::ExternalSecrets(view)),
                }
            },
            other => rsx! {
                IntegrationListPage {
                    key: "{page_key}",
                    conn,
                    source: Source::ExternalSecrets(other),
                    pane_key: pane_key.clone(),
                    ns_filter,
                    on_jump,
                    on_ask_ai,
                    on_open_dock,
                }
            },
        },
        other => rsx! {
            ResourceListPage {
                key: "{page_key}",
                conn,
                page: other,
                pane_key: pane_key.clone(),
                ns_filter,
                on_jump,
                on_ask_ai,
                on_open_dock,
            }
        },
    };
    rsx! {
        PageIdentityBoundary { pane_key, page: identity, {content} }
    }
}

/// Let the mouse wheel scroll the strips of tabs that have one row and no
/// scrollbar. Once per window.
fn use_tab_strip_wheel() {
    use_hook(|| {
        document::eval(
            "document.addEventListener('wheel', e => {
                const strip = e.target.closest?.('.dock-tabstrip, .tab-strip');
                if (!strip || e.deltaX || strip.scrollWidth <= strip.clientWidth) return;
                e.preventDefault();
                strip.scrollLeft += e.deltaY;
            }, { passive: false });",
        );
    });
}

#[component]
fn ViewTabStrip(
    tabs: Vec<Page>,
    active_page: Page,
    pane_right: bool,
    dragged: Signal<Option<(bool, Page)>>,
    on_select: EventHandler<(bool, Page)>,
    on_close: EventHandler<(bool, Page)>,
    on_bulk_close: EventHandler<(bool, Page, ViewCloseAction)>,
    on_move: EventHandler<(bool, bool, Page)>,
) -> Element {
    let menu = use_menu_ctx();
    rsx! {
        div {
            class: "main-view-tabstrip",
            ondragover: move |ev: DragEvent| {
                if dragged.read().is_some() {
                    ev.prevent_default();
                }
            },
            ondrop: move |ev: DragEvent| {
                ev.prevent_default();
                if let Some((source_right, page)) = dragged.read().clone() {
                    on_move.call((source_right, pane_right, page));
                }
                dragged.set(None);
            },
            for (index, page) in tabs.clone().into_iter().enumerate() {
                {
                    let title = page.title();
                    let key = format!("{page:?}-{pane_right}");
                    let active = page == active_page;
                    let drag_page = page.clone();
                    let tab_page = page.clone();
                    let close_page = page.clone();
                    let menu_page = page.clone();
                    let tab_title = title.clone();
                    let count = tabs.len();
                    let oncontextmenu = move |ev: MouseEvent| {
                        on_select.call((pane_right, menu_page.clone()));
                        let item = |label, action| {
                            let anchor = menu_page.clone();
                            MenuItem::action(label, Callback::new(move |()| on_bulk_close.call((pane_right, anchor.clone(), action))))
                        };
                        let mut items = vec![item("Close All Tabs", ViewCloseAction::All)];
                        if count > 1 { items.push(item("Close Other Tabs", ViewCloseAction::Others)); }
                        if index > 0 { items.push(item("Close Tabs to the Left", ViewCloseAction::Left)); }
                        if index + 1 < count { items.push(item("Close Tabs to the Right", ViewCloseAction::Right)); }
                        ctx_menu_event(ev, menu, items);
                    };
                    rsx! {
                        div {
                            key: "{key}",
                            class: if active { "main-view-tab active" } else { "main-view-tab" },
                            draggable: true,
                            title: "{title} · Right-click for tab actions",
                            onclick: move |_| on_select.call((pane_right, tab_page.clone())),
                            oncontextmenu,
                            ondragstart: {
                                let mut dragged = dragged;
                                move |_: DragEvent| dragged.set(Some((pane_right, drag_page.clone())))
                            },
                            ondragend: {
                                let mut dragged = dragged;
                                move |_| dragged.set(None)
                            },
                            ondragover: move |ev: DragEvent| {
                                if dragged.read().is_some() {
                                    ev.prevent_default();
                                }
                            },
                            ondrop: move |ev: DragEvent| {
                                ev.prevent_default();
                                ev.stop_propagation();
                                if let Some((source_right, page)) = dragged.read().clone() {
                                    on_move.call((source_right, pane_right, page));
                                }
                                dragged.set(None);
                            },
                            span { class: "main-view-tab-title", "{tab_title}" }
                            button {
                                class: "main-view-tab-close",
                                title: "Close view tab",
                                onclick: move |ev: MouseEvent| {
                                    ev.stop_propagation();
                                    on_close.call((pane_right, close_page.clone()));
                                },
                                "✕"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn DetachedViewPane(
    context: String,
    conn: ClusterConn,
    pages: Vec<Page>,
    active_page: Page,
    ns_filter: Vec<String>,
    pane_key: String,
    on_select: EventHandler<Page>,
    on_bulk_close: EventHandler<(Page, ViewCloseAction)>,
    on_close: EventHandler<Page>,
    on_navigate: EventHandler<Page>,
) -> Element {
    let menu = use_menu_ctx();
    let page_key = format!("{pane_key}-{active_page:?}");
    let no_ask = EventHandler::new(|_: AskSeed| {});
    let no_dock = EventHandler::new(|_: DockRequest| {});
    rsx! {
        div { class: "main-view-tabstrip",
            for (index, tab_page) in pages.clone().into_iter().enumerate() {
                {
                    let tab_title = tab_page.title();
                    let tab_key = format!("{tab_page:?}");
                    let selected = tab_page == active_page;
                    let selected_class = if selected { "main-view-tab active" } else { "main-view-tab" };
                    let menu_page = tab_page.clone();
                    let close_page = tab_page.clone();
                    let count = pages.len();
                    let oncontextmenu = move |ev: MouseEvent| {
                        on_select.call(menu_page.clone());
                        let item = |label, action| {
                            let anchor = menu_page.clone();
                            MenuItem::action(label, Callback::new(move |()| on_bulk_close.call((anchor.clone(), action))))
                        };
                        let mut items = vec![item("Close All Tabs", ViewCloseAction::All)];
                        if count > 1 { items.push(item("Close Other Tabs", ViewCloseAction::Others)); }
                        if index > 0 { items.push(item("Close Tabs to the Left", ViewCloseAction::Left)); }
                        if index + 1 < count { items.push(item("Close Tabs to the Right", ViewCloseAction::Right)); }
                        ctx_menu_event(ev, menu, items);
                    };
                    rsx! {
                        div {
                            key: "{tab_key}",
                            class: "{selected_class}",
                            title: "{tab_title} · Right-click for tab actions",
                            onclick: move |_| on_select.call(tab_page.clone()),
                            oncontextmenu,
                            span { class: "main-view-tab-title", "{tab_title}" }
                            button {
                                class: "main-view-tab-close",
                                title: "Close view tab",
                                onclick: move |ev: MouseEvent| {
                                    ev.stop_propagation();
                                    on_close.call(close_page.clone());
                                },
                                "✕"
                            }
                        }
                    }
                }
            }
        }
        div { class: "main-view-pane-content",
            if pages.is_empty() {
                PlaceholderPage { title: "No view tabs open".to_string(), hint: "Restore this window to the main window to choose another page.".to_string() }
            } else {
                ClusterPageView {
                    key: "{page_key}",
                    pane_key,
                    context,
                    conn,
                    page: active_page,
                    ns_filter,
                    on_navigate,
                    on_ask_ai: no_ask,
                    on_open_dock: no_dock,
                }
            }
        }
    }
}

/// A window for pages that were taken out of the main one.
#[component]
fn PageWindow(apart: SeparateWindow) -> Element {
    use_context_provider(|| crate::ui::resource_list::SeparateWindow);
    let menu = MenuState::new();
    use_context_provider(move || menu);
    use_tab_strip_wheel();
    let jumps = use_signal(|| None);
    use_context_provider(move || JumpSlot(jumps));
    let desktop = dioxus::desktop::use_window();
    let theme = theme_name(use_hook(settings::load_theme));
    let mut views = use_signal(|| apart.views.clone());

    let context = apart.context.clone();
    use_window_title(views.read().window_title(&context));
    let pref = use_hook(|| settings::load_cluster_prefs().remove(&context));
    let name = podscope_core::clusters::display_name(&context, pref.as_ref());
    let icon_style = pref.and_then(|pref| pref.color);
    let icon_style = icon_style.map_or(String::new(), |color| format!("color: {color};"));

    let closing = desktop.clone();
    let close = use_callback(move |(right, page, action): (bool, Page, _)| {
        if !views.write().close(right, &page, action) {
            closing.close();
        }
    });
    let source = apart.clone();
    let restore = move |_| {
        return_to_main_window(SeparateWindow {
            views: views(),
            ..source.clone()
        });
        desktop.close();
    };
    let shown = views();
    let side = |right: bool, group: DetachedPageGroup| {
        let name = match (&shown.left, right) {
            (None, _) => "",
            (_, true) => "-right",
            (_, false) => "-left",
        };
        rsx! {
            DetachedViewPane {
                key: "detached{name}-{group.active:?}",
                context: apart.context.clone(),
                conn: apart.conn.clone(),
                pages: group.pages,
                active_page: group.active,
                ns_filter: apart.ns_filter.clone(),
                pane_key: format!("detached-{}{name}", apart.context),
                on_select: move |page| views.write().show(right, page),
                on_bulk_close: move |(page, action)| close.call((right, page, Some(action))),
                on_close: move |page| close.call((right, page, None)),
                on_navigate: move |page| views.write().show(right, page),
            }
        }
    };

    rsx! {
        style { {STYLE} }
        div { class: "app-shell subwindow-shell", "data-theme": "{theme}",
            CaptionBar { class: "subwindow-header",
                span { class: "tab-icon", style: "{icon_style}", "⬢" }
                span { class: "subwindow-title", title: "{context}", "{name}" }
                CaptionSpace {}
                button {
                    class: "btn",
                    title: "Move these tabs back to the main window",
                    onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                    onclick: restore,
                    "Restore to Main Window"
                }
            }
            div { class: "content subwindow-content",
                if let Some(left) = shown.left.clone() {
                    div {
                        class: "main-view-split",
                        style: split_columns(shown.split_ratio),
                        div {
                            class: pane_class(!shown.split_active_right),
                            onmousedown: move |_| views.write().split_active_right = false,
                            {side(false, left)}
                        }
                        div { class: "main-view-splitter", role: "separator" }
                        div {
                            class: pane_class(shown.split_active_right),
                            onmousedown: move |_| views.write().split_active_right = true,
                            {side(true, shown.right.clone())}
                        }
                    }
                } else {
                    div { class: "main-view-single", {side(true, shown.right.clone())} }
                }
            }
            ContextMenu {}
            Notices {}
        }
    }
}

fn split_columns(ratio: f64) -> String {
    let ratio = ratio.clamp(0.2, 0.8);
    let rest = 1.0 - ratio;
    format!("grid-template-columns: minmax(0, {ratio}fr) 4px minmax(0, {rest}fr);")
}

fn pane_class(is_active: bool) -> &'static str {
    if is_active {
        "main-view-pane active"
    } else {
        "main-view-pane"
    }
}

/// Opens the window and then takes its pages out of the main one.
fn open_page_window(window: Part<MainWindow>, apart: SeparateWindow) {
    let title = apart.views.window_title(&apart.context);
    let (id, views) = (apart.tab_id, apart.views.clone());
    let dom = VirtualDom::new_with_props(PageWindow, PageWindowProps { apart });
    let builder = crate::app_window(&title)
        .with_inner_size(dioxus::desktop::LogicalSize::new(1080.0, 760.0))
        .with_min_inner_size(dioxus::desktop::LogicalSize::new(640.0, 400.0));
    let opening = dioxus::desktop::window().new_window(dom, crate::desktop_config(builder));
    spawn(async move {
        if opening.try_resolve().await.is_ok() {
            window.send(M::Separated(id, views));
        }
    });
}

/// The tabs and the open page of one side of the main window.
#[component]
fn ViewSide(
    window: Part<MainWindow>,
    /// Names the side among all clusters.
    pane_key: String,
    is_right: bool,
    pages: Vec<Page>,
    active_page: Page,
    dragged: Signal<Option<(bool, Page)>>,
    context: String,
    conn: ClusterConn,
    ns_filter: Vec<String>,
) -> Element {
    let is_empty = pages.is_empty();
    let (title, hint) = NO_PAGE;
    rsx! {
        ViewTabStrip {
            tabs: pages,
            active_page: active_page.clone(),
            pane_right: is_right,
            dragged,
            on_select: move |(right, page)| window.send(M::ShowViewTab(right, page)),
            on_close: move |(right, page)| window.send(M::CloseViewTab(right, page)),
            on_bulk_close: move |(right, page, action)| {
                window.send(M::CloseViewTabs(right, page, action))
            },
            on_move: move |(from_right, to_right, page)| {
                window.send(M::MoveViewTab { from_right, to_right, page })
            },
        }
        div { class: "main-view-pane-content",
            if is_empty {
                PlaceholderPage { title, hint }
            } else {
                ClusterPageView {
                    pane_key,
                    context,
                    conn,
                    page: active_page,
                    ns_filter,
                    on_navigate: move |page| window.send(M::ShowPage(page)),
                    on_ask_ai: move |seed| window.send(M::AskAbout(seed)),
                    on_open_dock: move |request| window.send(M::OpenDock(request)),
                }
            }
        }
    }
}

/// The bar between both sides, to drag or to move with the arrow keys. `area`
/// is what it divides.
#[component]
fn Splitter(
    window: Part<MainWindow>,
    tab_id: u64,
    area: Signal<Option<Rc<MountedData>>>,
) -> Element {
    // Left edge and width of the area while dragging.
    let mut bounds = use_signal(|| None::<(f64, f64)>);
    let measure = move |ev: MouseEvent| async move {
        ev.prevent_default();
        let area = area();
        if let Some(area) = area {
            if let Ok(rect) = area.get_client_rect().await {
                bounds.set(Some((rect.origin.x, rect.size.width)));
            }
        }
    };
    rsx! {
        div {
            class: "main-view-splitter",
            role: "separator",
            aria_label: "Resize split panes",
            aria_orientation: "vertical",
            tabindex: "0",
            title: "Drag to resize panes; use the arrow keys to adjust",
            onmousedown: measure,
            onkeydown: move |ev: KeyboardEvent| {
                let step = match ev.key() {
                    Key::ArrowLeft => -0.05,
                    Key::ArrowRight => 0.05,
                    _ => return,
                };
                ev.prevent_default();
                let ratio = window.read().tab().map(|tab| tab.split_ratio);
                if let Some(ratio) = ratio {
                    window.send(M::SplitRatio(tab_id, ratio + step));
                }
            },
            if let Some((left, width)) = bounds() {
                div {
                    class: "main-view-split-overlay",
                    onmousemove: move |ev: MouseEvent| {
                        // The button went up before the drag began.
                        if ev.held_buttons().is_empty() {
                            bounds.set(None);
                            return;
                        }
                        let ratio = (ev.client_coordinates().x - left) / width;
                        window.send(M::SplitRatio(tab_id, ratio));
                    },
                    onmouseup: move |_| bounds.set(None),
                }
            }
        }
    }
}

/// The pages of the cluster in front.
#[component]
fn ClusterView(window: Part<MainWindow>) -> Element {
    let dragged = use_signal(|| None::<(bool, Page)>);
    let mut area = use_signal(|| None::<Rc<MountedData>>);
    let main = window.read();
    let Some(tab) = main.tab() else {
        let (title, hint) = NO_CLUSTER;
        return rsx! { PlaceholderPage { title, hint } };
    };
    let Some(conn) = tab.connection() else {
        let title = tab.active_page().title();
        return rsx! { OfflinePage { title, conn: tab.conn.clone() } };
    };
    let side = |name: &str, is_right: bool, pages: &[Page], active_page: &Page| {
        rsx! {
            ViewSide {
                window,
                pane_key: format!("{}-{name}", tab.id),
                is_right,
                pages: pages.to_vec(),
                active_page: active_page.clone(),
                dragged,
                context: tab.context.clone(),
                conn: conn.clone(),
                ns_filter: tab.ns_filter.clone(),
            }
        }
    };
    let Some(left_page) = &tab.split_page else {
        return rsx! {
            div { class: "main-view-single", {side("main", true, &tab.view_tabs, &tab.page)} }
        };
    };
    let left_tabs = tab
        .split_tabs
        .clone()
        .unwrap_or_else(|| vec![left_page.clone()]);
    rsx! {
        div {
            class: "main-view-split",
            style: split_columns(tab.split_ratio),
            onmounted: move |ev: MountedEvent| area.set(Some(ev.data())),
            div {
                class: pane_class(!tab.split_active_right),
                onmousedown: move |_| window.send(M::FocusSide(false)),
                {side("left", false, &left_tabs, left_page)}
            }
            Splitter { window, tab_id: tab.id, area }
            div {
                class: pane_class(tab.split_active_right),
                onmousedown: move |_| window.send(M::FocusSide(true)),
                {side("right", true, &tab.view_tabs, &tab.page)}
            }
        }
    }
}

/// Lets the user choose kubeconfig files to read too.
fn pick_kubeconfigs(window: Part<MainWindow>) {
    spawn(async move {
        let picker = rfd::AsyncFileDialog::new()
            .set_title("Sync file(s)")
            .set_show_hidden_files(true);
        if let Some(files) = picker.pick_files().await {
            let files = files.iter().map(|file| file.path().to_path_buf());
            window.send(M::AddFiles(files.collect()));
        }
    });
}

#[component]
fn ClusterDialog(
    window: Part<MainWindow>,
    dialog: Dialog,
    prefs: HashMap<String, ClusterPref>,
) -> Element {
    let on_close = move |_| window.send(M::CloseDialog);
    match dialog {
        Dialog::PasteKubeconfig { error, .. } => rsx! {
            PasteKubeconfigDialog {
                sync_folder: settings::kubeconfigs_dir()
                    .map(|d| d.to_string_lossy().to_string())
                    .unwrap_or_default(),
                error,
                on_close,
                on_add: move |text| window.send(M::PasteKubeconfig(text)),
            }
        },
        Dialog::RemoveCluster { target, error, .. } => rsx! {
            RemoveClusterDialog {
                target,
                error,
                on_close,
                on_remove: move |new_current| window.send(M::Remove(new_current)),
            }
        },
        Dialog::ClusterSettings(context) => {
            let pref = prefs.get(&context).cloned().unwrap_or_default();
            let (renamed, colored) = (context.clone(), context.clone());
            rsx! {
                ClusterSettingsDialog {
                    context,
                    display_name: pref.display_name,
                    color: pref.color,
                    on_close,
                    on_rename: move |name| window.send(M::Rename(renamed.clone(), name)),
                    on_color: move |color| window.send(M::Color(colored.clone(), color)),
                }
            }
        }
        Dialog::IconColor(context) => {
            let color = prefs.get(&context).and_then(|pref| pref.color.clone());
            let reset = context.clone();
            rsx! {
                IconColorDialog {
                    color,
                    on_close,
                    on_pick: move |color| window.send(M::Color(context.clone(), Some(color))),
                    on_reset: move |_| window.send(M::Color(reset.clone(), None)),
                }
            }
        }
        Dialog::BackgroundPrompts {
            shortcuts,
            has_provider,
        } => {
            let main = window.read();
            let problem = main.prompt_problem(has_provider);
            rsx! {
                BackgroundPromptModal {
                    shortcuts,
                    commands: main.prompts.clone(),
                    enabled: problem.is_none(),
                    disabled_reason: problem.unwrap_or_default(),
                    on_run: move |prompt| window.send(M::RunPrompt(prompt)),
                    on_save_command: move |(id, label, prompt, pin)| {
                        window.send(M::SavePrompt { id, label, prompt, pin })
                    },
                    on_delete_command: move |id| window.send(M::DeletePrompt(id)),
                    on_cancel: on_close,
                }
            }
        }
    }
}

#[component]
pub fn App() -> Element {
    // The menu makes signals, so it cannot be made inside of a provider.
    let menu = MenuState::new();
    use_context_provider(move || menu);
    use_tab_strip_wheel();
    let jumps = use_signal(|| None);
    use_context_provider(move || JumpSlot(jumps));
    let mut hotbar_dragged = use_signal(|| None::<Page>);
    let first_window = || MainWindow::from_settings(consume_context::<crate::FirstPage>().0);
    let window = use_part(first_window, |window, request| match request {
        WindowRequest::OpenUrl(url) => links::open(url),
        WindowRequest::OpenWindow(apart) => open_page_window(window, *apart),
    });
    let pick_namespaces = use_callback(move |names| window.send(M::PickNamespaces(names)));
    use_context_provider(move || NamespacePicker(pick_namespaces));

    // Keys pressed while nothing has the focus go to the document body, which
    // is outside the app's elements. Hand them to the shell, so that shortcuts
    // work there too.
    use_hook(|| {
        document::eval(
            r#"document.addEventListener("keydown", (event) => {
                if (event.target !== document.body) return;
                const shell = document.querySelector(".app-shell");
                if (shell && !shell.dispatchEvent(new KeyboardEvent("keydown", event))) {
                    event.preventDefault();
                }
            });"#,
        );
    });
    let on_key = move |ev: KeyboardEvent| {
        let shortcut = window.read().shortcut(ev.code(), ev.key(), ev.modifiers());
        if let Some(message) = shortcut {
            ev.prevent_default();
            window.send(message);
        }
    };
    let on_drop_hotbar_page = move |place: usize| {
        if let Some(page) = hotbar_dragged.take() {
            window.send(M::PlaceInHotbar(place, page));
        }
    };

    let main = window.read();
    let tab = main.tab();
    let context = tab.map(|tab| tab.context.clone());
    let name = context.as_deref().map(|context| main.cluster_name(context));
    let conn = main.connection().cloned();
    let dock_context = context.clone().unwrap_or_default();
    let dock_tabs = main.dock.visible(&dock_context);
    let dock_panes = main.dock.tabs.iter().map(|dock_tab| {
        let tab = main.tabs.iter().find(|tab| tab.context == dock_tab.context);
        (dock_tab.clone(), tab.and_then(Tab::connection).cloned())
    });
    let dock_panes: Vec<_> = dock_panes.collect();
    let is_dock_minimized = main.dock.is_minimized;

    rsx! {
        style { {STYLE} }
        div {
            class: "app-shell",
            "data-theme": theme_name(main.theme),
            onkeydown: on_key,
            TopBar {
                page: main.page().cloned(),
                split_active: tab.is_some_and(|tab| tab.split_page.is_some()),
                context: name.clone(),
                tabs: main.tab_views(),
                hotbar_commands: main.hotbar_commands(),
                hotbar_bank: main.hotbar_bank(),
                hotbar_bank_count: main.hotbar_banks(),
                hotbar_dragged,
                is_page_pinned: main.is_page_pinned(),
                theme: main.theme,
                on_select_tab: move |id| window.send(M::SelectCluster(id)),
                on_close_tab: move |id| window.send(M::CloseCluster(id)),
                on_close_tabs: move |(id, action)| window.send(M::CloseClusters(id, action)),
                on_open_palette: move |_| window.send(M::Palette(true)),
                on_hotbar_page: move |page| window.send(M::ShowPage(page)),
                on_hotbar_prompt: move |id| window.send(M::RunSavedPrompt(id)),
                on_change_hotbar_bank: move |bank| window.send(M::ShowHotbarBank(bank)),
                on_drop_hotbar_page,
                on_unpin: move |key| window.send(M::TogglePin(key)),
                on_toggle_theme: move |_| window.send(M::ToggleTheme),
                on_toggle_split: move |_| window.send(M::ToggleSplit),
                on_open_new_window: move |_| window.send(M::OpenSeparateWindow),
                new_window_enabled: tab.is_some_and(Tab::can_separate),
                on_ask_ai: move |_| window.send(M::OpenAsk),
                ask_enabled: conn.is_some(),
                on_cluster_settings: move |name| window.send(M::EditCluster(name)),
                on_remove_cluster: move |name| window.send(M::AskToRemove(name)),
                on_pick_color: move |name| window.send(M::PickColor(name)),
                on_reset_color: move |name| window.send(M::Color(name, None)),
            }
            div { class: "main",
                for sidebar_key in [context.clone().unwrap_or_default()] {
                    Sidebar {
                        key: "{sidebar_key}",
                        contexts: main.contexts.clone(),
                        cluster_dots: main.cluster_states(),
                        prefs: main.prefs.clone(),
                        active_context: context.clone(),
                        page: main.page().cloned(),
                        expanded: main.expanded().to_vec(),
                        on_toggle_group: move |name| window.send(M::ToggleGroup(name)),
                        discovery: main.discovery().to_vec(),
                        discovering: main.is_discovering(),
                        problems: main.problems.clone(),
                        on_select_context: move |name| window.send(M::OpenCluster(name)),
                        on_select_page: move |page| window.send(M::ShowPage(page)),
                        hotbar_dragged,
                        on_cluster_settings: move |name| window.send(M::EditCluster(name)),
                        on_remove_cluster: move |name| window.send(M::AskToRemove(name)),
                        on_pick_color: move |name| window.send(M::PickColor(name)),
                        on_reset_color: move |name| window.send(M::Color(name, None)),
                        on_paste_kubeconfig: move |_| window.send(M::AskForKubeconfig),
                        on_add_from_filesystem: move |_| pick_kubeconfigs(window),
                        on_forget_file: move |file| window.send(M::ForgetFile(file)),
                    }
                }
                div { class: "content-col",
                    div { class: "content", ClusterView { window } }
                    if !dock_tabs.is_empty() && is_dock_minimized {
                        DockMinimizedBar { on_open: move |_| window.send(M::MinimizeDock(false)) }
                    }
                    if !dock_panes.is_empty() {
                        DockPanel {
                            hidden: dock_tabs.is_empty() || is_dock_minimized,
                            tabs: dock_tabs,
                            active: main.dock.active(&dock_context).cloned(),
                            panes: dock_panes,
                            height: main.dock.height,
                            on_activate: move |id| window.send(M::SelectDockTab(id)),
                            on_close_tab: move |id| window.send(M::CloseDockTab(id)),
                            on_minimize: move |_| window.send(M::MinimizeDock(true)),
                            on_dock_action: move |action| window.send(M::DockMenu(action)),
                            on_resize: move |height| window.send(M::DockHeight(height)),
                        }
                    }
                }
                if main.ask.was_opened {
                    AiChatDrawer {
                        open: main.ask.is_open,
                        conn,
                        context: dock_context,
                        namespaces: tab.map(|tab| tab.namespaces.clone()).unwrap_or_default(),
                        nav_history: tab.map(|tab| tab.nav_history.clone()).unwrap_or_default(),
                        seed: main.ask.seed.clone(),
                        background_request: main.ask.background.clone(),
                        prompt_shortcut_request: main.ask.show_prompts,
                        on_close: move |_| window.send(M::CloseAsk),
                    }
                }
            }
            StatusBar {
                context: name,
                conn: tab.map_or(ConnState::Disconnected, |tab| tab.conn.clone()),
                namespaces: tab.map(|tab| tab.namespaces.clone()).unwrap_or_default(),
                ns_filter: tab.map(|tab| tab.ns_filter.clone()).unwrap_or_default(),
                on_namespace: pick_namespaces,
            }
            if main.is_palette_open {
                CommandPalette {
                    contexts: main.contexts.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
                    discovery: main.discovery().to_vec(),
                    theme: main.theme,
                    pinned_page_ids: main.pinned(),
                    shortcuts: main.shortcuts.clone(),
                    hotbar_dragged,
                    on_toggle_pin: move |key| window.send(M::TogglePin(key)),
                    on_set_shortcut: move |(id, shortcut)| window.send(M::SetShortcut(id, shortcut)),
                    on_run: move |item: podscope_core::palette::Item| window.send(M::Run(item.kind)),
                    on_close: move |_| window.send(M::Palette(false)),
                }
            }
            if let Some(dialog) = main.dialog.clone() {
                ClusterDialog { window, dialog, prefs: main.prefs.clone() }
            }
            ContextMenu {}
            Notices {}
            UpdateCard {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CrashGuard, Page, PageIdentityBoundary};
    use dioxus::prelude::*;
    use std::{cell::Cell, rc::Rc};

    #[component]
    fn LifecycleProbe(mounts: Rc<Cell<usize>>, drops: Rc<Cell<usize>>) -> Element {
        use_hook(move || mounts.set(mounts.get() + 1));
        use_drop(move || drops.set(drops.get() + 1));
        rsx! { div { "page content" } }
    }

    #[component]
    fn LifecycleTestApp(
        selection: Rc<Cell<u8>>,
        mounts: Rc<Cell<usize>>,
        drops: Rc<Cell<usize>>,
    ) -> Element {
        let page = match selection.get() {
            0 => Page::Nodes,
            1 => Page::Pods,
            2 => Page::Deployments,
            3 => Page::Generic("one/v1/Widget".to_string()),
            _ => Page::Generic("two/v1/Widget".to_string()),
        };
        rsx! {
            PageIdentityBoundary { pane_key: "test-pane".to_string(), page,
                LifecycleProbe { mounts, drops }
            }
        }
    }

    #[component]
    fn CrashingPart(crash: Rc<Cell<bool>>) -> Element {
        assert!(!crash.get(), "crash requested by the test");
        rsx! { "part" }
    }

    #[component]
    fn CrashTestApp(
        crash: Rc<Cell<bool>>,
        mounts: Rc<Cell<usize>>,
        drops: Rc<Cell<usize>>,
    ) -> Element {
        rsx! {
            LifecycleProbe { mounts, drops }
            CrashGuard { CrashingPart { crash } }
        }
    }

    #[test]
    fn a_crash_leaves_the_rest_of_the_window_alone() {
        let crash = Rc::new(Cell::new(true));
        let mounts = Rc::new(Cell::new(0));
        let drops = Rc::new(Cell::new(0));
        let mut dom = VirtualDom::new_with_props(
            CrashTestApp,
            CrashTestAppProps {
                crash,
                mounts: mounts.clone(),
                drops: drops.clone(),
            },
        );
        dom.rebuild_in_place();
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!((mounts.get(), drops.get()), (1, 0));
    }

    #[test]
    fn page_identity_remounts_state_when_switching_resource_kind() {
        let selection = Rc::new(Cell::new(0));
        let mounts = Rc::new(Cell::new(0));
        let drops = Rc::new(Cell::new(0));
        let mut dom = VirtualDom::new_with_props(
            LifecycleTestApp,
            LifecycleTestAppProps {
                selection: selection.clone(),
                mounts: mounts.clone(),
                drops: drops.clone(),
            },
        );
        dom.rebuild_in_place();
        assert_eq!(mounts.get(), 1);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 1, "same page must retain its state");
        assert_eq!(drops.get(), 0);
        selection.set(1);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 2, "Pods must not reuse Nodes state");
        assert_eq!(drops.get(), 1, "the Nodes component must be dropped");
        selection.set(2);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 3, "Deployments must not reuse Pods state");
        selection.set(3);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 4);
        selection.set(4);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(
            mounts.get(),
            5,
            "resources with the same title need distinct state"
        );
        selection.set(0);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 6, "returning to Nodes starts a fresh watcher");
    }
}
