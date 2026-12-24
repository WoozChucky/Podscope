//! Uses the page in a window without a screen.

use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{px, size, AppContext, Entity, Role, TestAppContext, WindowHandle};
use podscope_core::page::Page;
use podscope_core::resource_table::{ResourceTable, TableMessage as M};
use podscope_core::test_support::{conn, row};
use podscope_core::watch::RowDelta;

use crate::object_menu::Table;
use crate::part::Part;
use crate::resource_list::ResourceList;

/// The table of Pods with some rows, in a window.
fn open(cx: &mut TestAppContext) -> (WindowHandle<Root>, Table) {
    // The settings of whoever runs the tests stay out of it.
    let settings = std::env::temp_dir().join("podscope-ui-gpui-tests");
    std::env::set_var("APPDATA", settings);
    cx.update(gpui_kit::init);
    let table: Entity<_> = cx.new(|cx| {
        let model = ResourceTable::new(conn(), Page::Pods, Vec::new(), true);
        let mut table = Part::new(model, |_, _, _| {}, cx);
        let rows = (0..500).map(|n| row("shop", &format!("web-{n:03}")));
        table.send(M::Rows(RowDelta::Replace(rows.collect())), cx);
        table
    });
    let shown = table.clone();
    let window = cx.open_window(size(px(1200.0), px(800.0)), |window, cx| {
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
