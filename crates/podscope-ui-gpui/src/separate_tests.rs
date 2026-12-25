//! Takes pages out of the main window and gives them back, without a screen.

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, App, AppContext, TestAppContext, VisualTestContext, Window};
use podscope_core::main_window::WindowMessage as W;
use podscope_core::notice::Running;
use podscope_core::page::Page;
use podscope_settings::Theme;

use crate::chrome_tests::{keeps_press, Opened};
use crate::frame::may_close;
use crate::theme;

/// The window that is not the main one.
fn other(all: &Opened, cx: &mut TestAppContext) -> Option<AnyWindowHandle> {
    let main: AnyWindowHandle = all.window.into();
    let windows = cx.update(|cx| cx.windows());
    windows.into_iter().find(|window| *window != main)
}

fn act<R>(
    window: AnyWindowHandle,
    cx: &mut TestAppContext,
    act: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    let act = |_, window: &mut Window, cx: &mut App| {
        window.render_frame(cx);
        act(window, cx)
    };
    let result = cx.update_window(window, act).unwrap();
    cx.run_until_parked();
    result
}

fn pages(all: &Opened, cx: &mut TestAppContext) -> Vec<Page> {
    all.see(cx, |main| main.tab().unwrap().view_tabs.clone())
}

/// Takes the Pods and the Secrets out of the main window.
fn take_out(cx: &mut TestAppContext) -> (Opened, AnyWindowHandle) {
    let all = Opened::new(cx);
    all.send(cx, W::ShowPage(Page::Secrets));
    all.click(cx, "new-window");
    let window = other(&all, cx).unwrap();
    VisualTestContext::from_window(window, cx).simulate_accessibility_activation();
    assert_eq!(pages(&all, cx), [Page::Overview]);
    (all, window)
}

#[gpui_kit::test]
fn pages_go_to_a_window_of_their_own_and_come_back(cx: &mut TestAppContext) {
    let (all, window) = take_out(cx);
    act(window, cx, |window, cx| {
        assert_eq!(window.find("page-tab-Secrets").selected(), Some(true));
        assert!(window.try_find("search").is_none());
        assert!(keeps_press(window, cx, "restore"));
        window.click("page-tab-Pods", cx);
    });
    act(window, cx, |window, cx| window.click("restore", cx));
    assert!(other(&all, cx).is_none());
    assert_eq!(pages(&all, cx), [Page::Pods, Page::Secrets]);
    assert_eq!(all.page(cx), Some(Page::Pods));
}

#[gpui_kit::test]
fn a_separate_window_closes_with_its_last_tab(cx: &mut TestAppContext) {
    let (all, window) = take_out(cx);
    act(window, cx, |window, cx| {
        window.within("page-tab-Pods").click("close", cx);
    });
    assert!(other(&all, cx).is_some());
    act(window, cx, |window, cx| {
        window.within("page-tab-Secrets").click("close", cx);
    });
    assert!(other(&all, cx).is_none());
    assert_eq!(pages(&all, cx), [Page::Overview]);
}

#[gpui_kit::test]
fn the_main_window_decides_how_clusters_and_colors_look(cx: &mut TestAppContext) {
    let (all, window) = take_out(cx);
    all.send(cx, W::Rename("test".into(), "Alpha".into()));
    act(window, cx, |window, _| {
        assert_eq!(window.find("cluster").label(), Some("Alpha"));
    });
    all.click(cx, "theme");
    assert!(cx.update(|cx| theme::current(cx)) == Theme::Light);
    // Something in the other window does not turn that back.
    act(window, cx, |window, cx| window.click("page-tab-Pods", cx));
    assert!(cx.update(|cx| theme::current(cx)) == Theme::Light);
}

#[gpui_kit::test]
fn a_separate_window_stays_without_the_main_one(cx: &mut TestAppContext) {
    let (all, window) = take_out(cx);
    let main = all.main.downgrade();
    let Opened {
        window: main_window,
        frame,
        main: last,
    } = all;
    cx.update(|_| drop((frame, last)));
    cx.update_window(main_window.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(main.upgrade().is_none());
    // There is nowhere to give the pages back to.
    act(window, cx, |window, cx| window.click("restore", cx));
    act(window, cx, |window, _| {
        assert!(window.try_find("page-tab-Pods").is_some());
    });
}

#[gpui_kit::test]
fn a_split_goes_along(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    all.click(cx, "split-view");
    all.click(cx, "new-window");
    let window = other(&all, cx).unwrap();
    act(window, cx, |window, cx| {
        assert!(window.try_find("split-divider").is_some());
        let tab = window.within("side-left").find("page-tab-Overview");
        assert_eq!(tab.selected(), Some(true));
        window
            .within("side-left")
            .within("page-tab-Overview")
            .click("close", cx);
    });
    act(window, cx, |window, _| {
        assert!(window.try_find("split-divider").is_none());
        assert!(window.try_find("page-tab-Pods").is_some());
    });
}

#[gpui_kit::test]
fn the_last_window_stays_during_a_change_to_a_cluster(cx: &mut TestAppContext) {
    let (all, window) = take_out(cx);
    let _running = Running::new("dev");
    // Podscope goes on in the other window.
    assert!(all.act(cx, may_close));
    assert!(act(window, cx, may_close));
    let main_window = all.window;
    drop(all);
    cx.update_window(main_window.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(!act(window, cx, may_close));
    // It also stays without its last tab.
    for tab in ["page-tab-Pods", "page-tab-Secrets"] {
        act(window, cx, |window, cx| {
            window.within(tab).click("close", cx);
        });
    }
    act(window, cx, |window, _| {
        assert!(window.try_find("page-tab-Secrets").is_none());
    });
}
