//! Uses both sides of the window, without a screen.

use gpui_kit::test::TestWindowExt;
use gpui_kit::{point, px, Role, TestAppContext};
use podscope_core::main_window::WindowMessage as W;
use podscope_core::page::Page;
use podscope_core::resource_table::TableMessage as M;
use podscope_core::test_support::row;
use podscope_core::watch::RowDelta;

use crate::chrome_tests::Opened;
use crate::object_menu::Table;

const LEFT: &str = "side-left";
const RIGHT: &str = "side-right";

/// The tabs on the left and on the right.
fn tabs(all: &Opened, cx: &mut TestAppContext) -> [Vec<Page>; 2] {
    all.see(cx, |main| {
        let tab = main.tab().unwrap();
        [false, true].map(|is_right| tab.tabs_on(is_right).to_vec())
    })
}

/// Whether the right side has the focus.
fn is_right_active(all: &Opened, cx: &mut TestAppContext) -> bool {
    all.see(cx, |main| main.tab().unwrap().is_right_active())
}

fn table(all: &Opened, is_right: bool, cx: &mut TestAppContext) -> Table {
    cx.update(|cx| all.frame.read(cx).table_on(is_right, cx).unwrap())
}

fn click_in(all: &Opened, side: &'static str, id: &'static str, cx: &mut TestAppContext) {
    all.act(cx, |window, cx| window.within(side).click(id, cx));
}

/// Secrets on the left and Pods on the right.
fn open_split(cx: &mut TestAppContext) -> Opened {
    let all = Opened::new(cx);
    all.send(cx, W::ShowPage(Page::Secrets));
    all.send(cx, W::ShowPage(Page::Pods));
    all.click(cx, "split-view");
    assert_eq!(tabs(&all, cx), [vec![Page::Secrets], vec![Page::Pods]]);
    all
}

#[gpui_kit::test]
fn a_side_keeps_its_state_when_the_other_one_changes(cx: &mut TestAppContext) {
    let all = open_split(cx);
    let pods = table(&all, true, cx);
    cx.update(|cx| {
        pods.update(cx, |table, cx| {
            let rows = vec![row("shop", "web-1")];
            table.send(M::Rows(RowDelta::Replace(rows)), cx);
        });
    });
    all.act(cx, |window, cx| {
        // The middle of the row is out of sight.
        let at = point(px(200.0), px(10.0));
        window.within(RIGHT).click_at("shop/web-1", at, cx);
    });
    assert!(all.is_there(cx, "Summary"));

    click_in(&all, LEFT, "title", cx);
    assert!(!is_right_active(&all, cx));
    // The navigator opens pages where the focus is.
    all.send(cx, W::ShowPage(Page::ConfigMaps));
    let both = [vec![Page::Secrets, Page::ConfigMaps], vec![Page::Pods]];
    assert_eq!(tabs(&all, cx), both);
    assert!(all.is_there(cx, "Summary"), "its panel stays open");
    assert!(table(&all, true, cx) == pods);

    // The page in front stays when the sides become one again.
    let config = table(&all, false, cx);
    all.click(cx, "split-view");
    assert_eq!(all.page(cx), Some(Page::ConfigMaps));
    assert!(table(&all, true, cx) == config);
    assert!(!all.is_there(cx, "split-divider"));
}

#[gpui_kit::test]
fn tabs_are_dragged_to_the_other_side_and_to_the_end(cx: &mut TestAppContext) {
    let all = open_split(cx);
    all.send(cx, W::ShowPage(Page::Nodes));
    let nodes = table(&all, true, cx);
    let drag = |cx: &mut TestAppContext, from: &'static str, tab: &'static str, to| {
        all.act(cx, |window, cx| {
            let bounds = |side: &'static str, id: &'static str, window: &mut gpui_kit::Window| {
                window.within(side).find(id).bounds()
            };
            let start = bounds(from, tab, window).center();
            let strip = bounds(to, "page-tabs", window);
            // Beside the tabs.
            let end = point(strip.right() - px(5.0), strip.center().y);
            window.drag(start, end, cx);
        });
    };
    drag(cx, RIGHT, "page-tab-Pods", RIGHT);
    assert_eq!(tabs(&all, cx)[1], [Page::Nodes, Page::Pods]);
    drag(cx, RIGHT, "page-tab-Nodes", LEFT);
    let both = [vec![Page::Secrets, Page::Nodes], vec![Page::Pods]];
    assert_eq!(tabs(&all, cx), both);
    assert!(!is_right_active(&all, cx));
    assert!(table(&all, false, cx) == nodes, "it moves with its state");
    // The last tab stays where it is.
    drag(cx, RIGHT, "page-tab-Pods", LEFT);
    assert_eq!(tabs(&all, cx), both);
}

#[gpui_kit::test]
fn a_side_goes_away_with_its_last_tab(cx: &mut TestAppContext) {
    let all = open_split(cx);
    all.act(cx, |window, cx| {
        window
            .within(LEFT)
            .within("page-tab-Secrets")
            .click("close", cx);
    });
    assert_eq!(tabs(&all, cx), [vec![], vec![Page::Pods]]);
    assert!(!all.is_there(cx, "split-divider"));
}

#[gpui_kit::test]
fn the_menu_of_a_tab_is_for_its_side(cx: &mut TestAppContext) {
    let all = open_split(cx);
    all.act(cx, |window, cx| {
        window.within(LEFT).click("page-tab-Secrets", cx);
    });
    all.send(cx, W::ShowPage(Page::Nodes));
    all.act(cx, |window, cx| {
        window.within(LEFT).right_click("page-tab-Secrets", cx);
    });
    // The menu is about the tab in front.
    assert_eq!(all.page(cx), Some(Page::Secrets));
    // The entries go by their place: all, others, to the right.
    all.act(cx, |window, cx| window.click(1usize, cx));
    assert_eq!(tabs(&all, cx), [vec![Page::Secrets], vec![Page::Pods]]);
}

#[gpui_kit::test]
fn the_divider_is_dragged_and_moved_with_the_keys(cx: &mut TestAppContext) {
    let all = open_split(cx);
    let ratio = |cx: &mut TestAppContext| all.see(cx, |main| main.tabs[0].split_ratio);
    all.act(cx, |window, cx| {
        let divider = window.find("split-divider");
        assert_eq!(divider.role(), Some(Role::Splitter));
        let start = divider.bounds().center();
        let left = window.find(LEFT).bounds().size.width;
        window.drag(start, start - point(left / 2.0, px(0.0)), cx);
    });
    let dragged = ratio(cx);
    assert!((0.24..0.27).contains(&dragged), "{dragged}");
    // Until the divider has the focus the key does nothing to it.
    let mut tries = 0..100;
    while ratio(cx) == dragged {
        tries.next().expect("the keyboard gets to the divider");
        all.press(cx, "tab");
        all.press(cx, "right");
    }
    assert!((ratio(cx) - dragged - 0.05).abs() < 0.001);
    all.act(cx, |window, _| {
        let [left, right] = [LEFT, RIGHT].map(|side| window.find(side).bounds().size.width);
        assert!(left * 2.0 < right);
    });
}
