//! Uses the page in a window without a screen.

use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    px, size, App, AppContext, Context, Entity, Pixels, Role, Size, TestAppContext,
    VisualTestContext, Window, WindowHandle,
};
use podscope_core::extensions::builtin_registry;
use podscope_core::interface::Interface;
use podscope_core::k8s::ContextInfo;
use podscope_core::main_window::{MainWindow, WindowMessage};
use podscope_core::navigation::{nav_rows, nav_sections, NavAction};
use podscope_core::page::Page;
use podscope_core::resource_table::{ResourceTable, TableMessage as M};
use podscope_core::test_support::{conn, row};
use podscope_core::update_view::{Interfaces, Updates};
use podscope_core::watch::RowDelta;
use podscope_core::workspace::{ConnState, Tab};

mod metrics;

use crate::frame::{Frame, Main};
use crate::object_menu::Table;
use crate::part::Part;
use crate::resource_list::ResourceList;

/// Gets GPUI ready, without the settings and clusters of whoever runs this.
pub fn init(cx: &mut TestAppContext) {
    let nothing = std::env::temp_dir().join("podscope-ui-gpui-tests");
    std::env::set_var("KUBECONFIG", nothing.join("no-kubeconfig"));
    std::env::set_var("APPDATA", nothing);
    // The work of the core comes in from threads that GPUI does not know.
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::dock::bind_keys(cx);
    });
}

/// Opens a window with a screen reader attached, because GPUI only then
/// notices when two elements have the same name.
pub fn open_window(
    cx: &mut TestAppContext,
    size: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut Context<Root>) -> Root,
) -> WindowHandle<Root> {
    let window = cx.open_window(size, build);
    VisualTestContext::from_window(window.into(), cx).simulate_accessibility_activation();
    window
}

/// The whole window, connected to a cluster with the Pods open.
pub fn open_all(cx: &mut TestAppContext) -> (WindowHandle<Root>, Main) {
    let (window, frame) = open_frame(Vec::new(), cx);
    let main = cx.update(|cx| frame.read(cx).main());
    (window, main)
}

pub fn open_frame(
    contexts: Vec<ContextInfo>,
    cx: &mut TestAppContext,
) -> (WindowHandle<Root>, Entity<Frame>) {
    init(cx);
    let mut tab = Tab::new("test".into());
    tab.conn = ConnState::Connected { conn: conn() };
    (tab.page, tab.view_tabs) = (Page::Pods, vec![Page::Pods]);
    tab.discovery_done = true;
    let mut model = MainWindow::default();
    (model.tabs, model.contexts) = (vec![tab], contexts);
    model.can_choose_interface = true;
    // This never looks for updates.
    let mut updates = Updates::default();
    updates.interfaces = Some(Interfaces {
        running: Interface::Native,
        chosen: Interface::Native,
        error: None,
    });
    let mut opened = None;
    let window = open_window(cx, size(px(1200.0), px(800.0)), |window, cx| {
        let frame = cx.new(|cx| Frame::new(model, updates, window, cx));
        opened = Some(frame.clone());
        Root::new(frame, window, cx)
    });
    (window, opened.unwrap())
}

pub fn titles(main: &Main, cx: &App) -> Vec<String> {
    let tab = main.read(cx).model().tab().unwrap();
    tab.view_tabs.iter().map(Page::title).collect()
}

#[gpui_kit::test]
fn the_navigator_opens_groups_and_pages(cx: &mut TestAppContext) {
    let (window, main) = open_all(cx);
    let click = |cx: &mut TestAppContext, id: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id.to_string(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let row_of = |cx: &mut TestAppContext, label: &str| {
        cx.update(|cx| {
            let main = main.read(cx).model();
            let sections = nav_sections(&[], false, builtin_registry().navigation());
            let rows = nav_rows(&sections, main.expanded());
            let place = rows.iter().position(|row| row.label == label).unwrap();
            // The titles of the two parts come first.
            format!("nav-{}-{label}", place + 2)
        })
    };
    let config = row_of(cx, "Config");
    click(cx, &config);
    let secrets = row_of(cx, "Secrets");
    click(cx, &secrets);
    assert_eq!(cx.update(|cx| titles(&main, cx)), ["Pods", "Secrets"]);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("page-tab-Secrets").selected(), Some(true));
        assert_eq!(window.find("page-tab-Pods").selected(), Some(false));
        window.within("page-tab-Secrets").click("close", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| titles(&main, cx)), ["Pods"]);
}

#[gpui_kit::test]
fn every_page_opens(cx: &mut TestAppContext) {
    let (window, main) = open_all(cx);
    let sections = nav_sections(&[], false, builtin_registry().navigation());
    let mut open = Vec::new();
    let rows = loop {
        let rows = nav_rows(&sections, &open);
        let closed = rows.iter().filter_map(|row| match &row.action {
            NavAction::Toggle { name, is_open } if !is_open => Some(name.clone()),
            NavAction::Show(_) | NavAction::Toggle { .. } | NavAction::None => None,
        });
        let closed: Vec<_> = closed.collect();
        if closed.is_empty() {
            break rows;
        }
        open.extend(closed);
    };
    let pages = rows.into_iter().filter_map(|row| match row.action {
        NavAction::Show(page) => Some(page),
        NavAction::Toggle { .. } | NavAction::None => None,
    });
    let pages: Vec<_> = pages.collect();
    assert!(pages.len() > 20);
    for page in pages {
        cx.update(|cx| {
            main.update(cx, |main, cx| {
                main.send(WindowMessage::ShowPage(page), cx);
            });
        });
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
}

#[gpui_kit::test]
fn a_page_that_is_missing_says_so(cx: &mut TestAppContext) {
    let (window, main) = open_all(cx);
    cx.update(|cx| {
        main.update(cx, |main, cx| {
            main.send(WindowMessage::ShowPage(Page::CostMonitoring), cx);
        });
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("use-web").is_some());
        assert!(window.try_find("filter").is_none());
    })
    .unwrap();
}

/// The table of Pods with some rows, in a window.
fn open(cx: &mut TestAppContext) -> (WindowHandle<Root>, Table) {
    init(cx);
    let table: Entity<_> = cx.new(|cx| {
        let model = ResourceTable::new(conn(), Page::Pods, Vec::new(), true);
        let mut table = Part::new(model, |_, _, _| {}, cx);
        let rows = (0..500).map(|n| row("shop", &format!("web-{n:03}")));
        table.send(M::Rows(RowDelta::Replace(rows.collect())), cx);
        table
    });
    let shown = table.clone();
    let window = open_window(cx, size(px(1200.0), px(800.0)), |window, cx| {
        let list = cx.new(|cx| ResourceList::new(conn(), shown, window, cx));
        Root::new(list, window, cx)
    });
    (window, table)
}

#[gpui_kit::test]
fn a_click_on_a_row_opens_its_details(cx: &mut TestAppContext) {
    let (window, table) = open(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let row = window.find("shop/web-003");
        assert_eq!(row.role(), Some(Role::Row));
        assert_eq!(row.label(), Some("web-003"));

        window.click("shop/web-003", cx);
        let selected = table.read(cx).model().panel.selected.clone();
        assert_eq!(selected.unwrap().name, "web-003");
        assert_eq!(window.find("Summary").selected(), Some(true));

        window.click("close", cx);
        assert!(table.read(cx).model().panel.selected.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_tick_box_checks_its_row_and_leaves_the_details_closed(cx: &mut TestAppContext) {
    let (window, table) = open(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.within("shop/web-002").click("check", cx);
        let model = table.read(cx).model();
        assert_eq!(model.checked_text().as_deref(), Some("1 selected"));
        assert!(model.panel.selected.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn only_the_rows_in_view_are_laid_out(cx: &mut TestAppContext) {
    let (window, _table) = open(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("shop/web-010").is_some());
        assert!(window.try_find("shop/web-100").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn typing_in_the_filter_narrows_the_rows(cx: &mut TestAppContext) {
    let (window, table) = open(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("filter", cx);
        window.input("web-49", cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(table.read(cx).model().count_text(), "10 of 500"));
}
