//! Uses what surrounds the pages, in a window without a screen.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Root, WindowExt};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    point, px, size, App, AppContext, Entity, MouseButton, MouseDownEvent, MouseUpEvent,
    PlatformInput, TestAppContext, VisualTestContext, Window, WindowHandle,
};
use podscope_core::interface::Interface;
use podscope_core::k8s::{ContextInfo, Contexts};
use podscope_core::main_window::{Dialog, MainWindow, WindowMessage as W};
use podscope_core::notice::{Running, BUSY};
use podscope_core::page::Page;
use podscope_core::palette::page_key;
use podscope_core::processes::{ProcessMessage, Processes};
use podscope_core::update_view::{State, UpdateMessage as U};
use podscope_core::updates::made_up;
use podscope_kube::portforward::ForwardInfo;

use crate::frame::{may_close, Frame, Main};
use crate::tests::open_frame;
use crate::theme;

/// The window and what the tests look at.
pub struct Opened {
    pub window: WindowHandle<Root>,
    pub frame: Entity<Frame>,
    pub main: Main,
}

impl Opened {
    pub fn new(cx: &mut TestAppContext) -> Self {
        let context = ContextInfo {
            name: "test".into(),
            namespace: None,
            server: None,
            source: None,
            file: PathBuf::new(),
        };
        let (window, frame) = open_frame(vec![context.clone()], cx);
        let main = cx.update(|cx| frame.read(cx).main());
        let all = Self {
            window,
            frame,
            main,
        };
        // The window reads the kubeconfig at its start. The one of the tests is
        // not there, so the cluster is gone once that is done.
        let start = Instant::now();
        while all.see(cx, |main| !main.contexts.is_empty()) {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::yield_now();
            cx.run_until_parked();
        }
        let list = vec![context];
        let contexts = Contexts {
            list,
            ..Contexts::default()
        };
        all.send(cx, W::Contexts(contexts));
        all
    }

    /// Does something in the window and waits for what comes of it.
    pub fn act<R>(
        &self,
        cx: &mut TestAppContext,
        act: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        let act = |_, window: &mut Window, cx: &mut App| {
            window.render_frame(cx);
            act(window, cx)
        };
        let result = cx.update_window(self.window.into(), act).unwrap();
        cx.run_until_parked();
        result
    }

    pub fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    pub fn press(&self, cx: &mut TestAppContext, keys: &str) {
        self.act(cx, |window, cx| window.press(keys, cx));
    }

    pub fn is_there(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        self.act(cx, |window, _| window.try_find(id).is_some())
    }

    pub fn send(&self, cx: &mut TestAppContext, message: W) {
        cx.update(|cx| self.main.update(cx, |main, cx| main.send(message, cx)));
        cx.run_until_parked();
    }

    pub fn see<R>(&self, cx: &mut TestAppContext, see: impl FnOnce(&MainWindow) -> R) -> R {
        cx.update(|cx| see(self.main.read(cx).model()))
    }

    pub fn page(&self, cx: &mut TestAppContext) -> Option<Page> {
        self.see(cx, |main| main.page().cloned())
    }

    pub fn pinned(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.see(cx, MainWindow::pinned)
    }
}

/// Whether the window keeps a press on `id` for itself. Windows takes any other
/// one in a title bar as the start of a move of the window. The control then
/// never sees the button go up, so a click on it does nothing.
pub fn keeps_press(window: &mut Window, cx: &mut App, id: &'static str) -> bool {
    let position = window.find(id).bounds().center();
    let press = PlatformInput::MouseDown(MouseDownEvent {
        position,
        button: MouseButton::Left,
        click_count: 1,
        ..MouseDownEvent::default()
    });
    let is_kept = !window.dispatch_event(press, cx).propagate;
    let release = PlatformInput::MouseUp(MouseUpEvent {
        // Not a click.
        position: point(px(-1.0), px(-1.0)),
        button: MouseButton::Left,
        click_count: 1,
        ..MouseUpEvent::default()
    });
    window.dispatch_event(release, cx);
    is_kept
}

#[gpui_kit::test]
fn a_press_on_a_control_in_the_title_bar_does_not_move_the_window(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    let ids = ["search", "new-window", "split-view", "ask-ai", "theme"];
    for id in ids {
        assert!(
            all.act(cx, |window, cx| keeps_press(window, cx, id)),
            "{id}"
        );
    }
}

#[gpui_kit::test]
fn the_palette_is_used_with_the_keyboard(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    all.click(cx, "search");
    all.act(cx, |window, cx| window.input("replica", cx));
    let labels = all.see(cx, |main| {
        let rows = main.palette_rows().into_iter();
        rows.map(|row| row.item.label).collect::<Vec<_>>()
    });
    assert_eq!(labels, ["Go to ReplicaSets"]);
    all.press(cx, "enter");
    assert_eq!(all.page(cx), Some(Page::ReplicaSets));
    assert!(!all.is_there(cx, "palette-cover"));

    all.press(cx, "ctrl-`");
    assert!(all.is_there(cx, "palette-cover"));
    all.press(cx, "escape");
    assert!(all.see(cx, |main| main.palette.is_none()));
}

#[gpui_kit::test]
fn a_shortcut_is_assigned_and_runs(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    all.press(cx, "ctrl-`");
    all.act(cx, |window, cx| window.input("go to nodes", cx));
    all.act(cx, |window, cx| {
        window.within(("palette", 0usize)).click("shortcut", cx);
    });
    all.press(cx, "ctrl-alt-n");
    all.act(cx, |window, _| {
        let pressed = window.find("shortcut-pressed");
        assert_eq!(pressed.label(), Some("Ctrl+Alt+N"));
    });
    all.click(cx, "save-shortcut");
    assert_eq!(all.page(cx), Some(Page::Pods), "it is not run meanwhile");
    all.press(cx, "escape");
    all.press(cx, "ctrl-alt-n");
    assert_eq!(all.page(cx), Some(Page::Nodes));
}

#[gpui_kit::test]
fn pages_are_pinned_moved_and_removed(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    let (pods, secrets) = (page_key(&Page::Pods), page_key(&Page::Secrets));
    all.click(cx, "hotbar-empty-0");
    assert_eq!(all.pinned(cx), std::slice::from_ref(&pods));

    // From the navigator.
    all.send(cx, W::ToggleGroup("Config".into()));
    let link = all.act(cx, |window, _| {
        let ids = (0..60).map(|place| format!("nav-{place}-Secrets"));
        let mut ids = ids.filter(|id| window.try_find(id.clone()).is_some());
        ids.next().unwrap()
    });
    all.act(cx, |window, cx| window.drag_to(link, "hotbar-empty-1", cx));
    assert_eq!(all.pinned(cx), [pods.clone(), secrets.clone()]);
    assert_eq!(all.page(cx), Some(Page::Pods), "a drag is not a click");

    // And from the palette, which covers the title bar otherwise.
    all.press(cx, "ctrl-`");
    all.act(cx, |window, cx| window.input("go to nodes", cx));
    all.act(cx, |window, cx| {
        window.drag_to(("palette", 0usize), "hotbar-empty-2", cx);
    });
    assert_eq!(all.pinned(cx).last(), Some(&page_key(&Page::Nodes)));
    all.press(cx, "escape");

    all.act(cx, |window, cx| window.drag_to("hotbar-1", "hotbar-0", cx));
    assert_eq!(all.pinned(cx)[0], secrets);
    all.click(cx, "hotbar-0");
    assert_eq!(all.page(cx), Some(Page::Secrets));

    all.act(cx, |window, cx| window.right_click("hotbar-0", cx));
    // The entries of a menu go by their place: Open, Remove from Hotbar.
    all.act(cx, |window, cx| window.click(1usize, cx));
    assert!(!all.pinned(cx).contains(&secrets));
}

#[gpui_kit::test]
fn a_cluster_is_renamed_from_its_menu(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    let name = |cx: &mut TestAppContext| all.see(cx, |main| main.cluster_name("test"));
    all.act(cx, |window, cx| window.right_click("cluster-test", cx));
    all.act(cx, |window, cx| window.click(0usize, cx));
    // The field has the focus.
    all.act(cx, |window, cx| window.input("Alpha", cx));
    assert_eq!(name(cx), "test");
    all.press(cx, "enter");
    assert_eq!(name(cx), "Alpha");
    all.send(cx, W::Color("test".into(), Some("#112233".into())));
    all.click(cx, "reset-color");
    let color = all.see(cx, |main| main.cluster_color("test"));
    assert_eq!(color, podscope_core::clusters::DEFAULT_COLOR);
    all.click(cx, "close-dialog");
    assert!(all.see(cx, |main| main.dialog.is_none()));
}

#[gpui_kit::test]
fn kubeconfigs_are_pasted_or_chosen(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    all.click(cx, "add-kubeconfig");
    all.act(cx, |window, cx| window.click(0usize, cx));
    all.click(cx, "add");
    // Nothing was pasted, which is a mistake that the dialog shows.
    let dialog = all.see(cx, |main| main.dialog.clone());
    assert!(matches!(dialog, Some(Dialog::PasteKubeconfig { .. })));
    all.click(cx, "cancel");
    assert!(all.see(cx, |main| main.dialog.is_none()));

    all.click(cx, "add-kubeconfig");
    all.act(cx, |window, cx| window.click(1usize, cx));
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple && !options.directories);
        None
    });
}

#[gpui_kit::test]
fn the_buttons_of_the_window_stay_in_the_smallest_window(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    let smallest = size(px(900.0), px(560.0));
    VisualTestContext::from_window(all.window.into(), cx).simulate_resize(smallest);
    for tabs in 1..5 {
        let [tools, controls] = all.act(cx, |window, _| {
            ["theme", "window-controls"].map(|id| window.find(id).bounds())
        });
        assert!(
            controls.right() <= smallest.width,
            "{tabs} tabs: {controls:?}"
        );
        assert!(tools.right() <= controls.left(), "{tabs} tabs: {tools:?}");
        all.send(
            cx,
            W::OpenCluster(format!("a-cluster-with-a-long-name-{tabs}")),
        );
    }
}

#[gpui_kit::test]
fn a_new_version_is_told_until_it_is_skipped(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    let (updates, _) = cx.update(|cx| all.frame.read(cx).parts(cx));
    let found = U::Checked(State::Available(made_up("9.0.0", Some("- Faster"))), true);
    cx.update(|cx| updates.update(cx, |updates, cx| updates.send(found, cx)));
    all.act(cx, |window, _| {
        let card = window.find("update-card");
        assert_eq!(card.label(), Some("Podscope 9.0.0 is available"));
    });
    all.click(cx, "notes");
    all.click(cx, "close-update");
    assert!(!all.is_there(cx, "update-card"));

    // The About window still offers it.
    all.click(cx, "version");
    assert!(all.is_there(cx, "install"));
    assert!(!all.is_there(cx, "check-now"));
    all.click(cx, "check-on-start");
    assert!(cx.update(|cx| updates.read(cx).model().check_on_start));
    all.click(cx, "Source code");
    assert_eq!(
        cx.opened_url().as_deref(),
        Some(podscope_core::links::SOURCE)
    );
    all.press(cx, "escape");
    assert!(!cx.update(|cx| updates.read(cx).model().is_about_open));
}

#[gpui_kit::test]
fn background_processes_are_listed_and_stopped(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    let (_, processes) = cx.update(|cx| all.frame.read(cx).parts(cx));
    let count = |cx: &mut TestAppContext| cx.update(|cx| processes.read(cx).model().count());
    let forward = ForwardInfo {
        // No real one has this number.
        id: u64::MAX,
        cluster: "test".into(),
        namespace: "shop".into(),
        pod: "web".into(),
        local_port: 8080,
        pod_port: 80,
    };
    let listed = ProcessMessage::Listed(vec![forward], Vec::new(), Vec::new());
    cx.update(|cx| processes.update(cx, |processes, cx| processes.send(listed, cx)));
    assert_eq!(count(cx), 1);
    all.click(cx, "processes");
    all.act(cx, |window, cx| {
        let row = format!("PortForward-{}", u64::MAX);
        window.within(row).click("stop", cx);
    });
    assert_eq!(count(cx), 0);
    all.act(cx, |window, cx| {
        // Beside the panel.
        window.click_at(
            "process-cover",
            gpui_kit::point(gpui_kit::px(5.0), gpui_kit::px(5.0)),
            cx,
        );
    });
    let is_open = |processes: &Processes| processes.is_open;
    assert!(!cx.update(|cx| is_open(processes.read(cx).model())));
}

#[gpui_kit::test]
fn the_interface_is_chosen_in_the_about_window(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    let (updates, _) = cx.update(|cx| all.frame.read(cx).parts(cx));
    all.click(cx, "version");
    all.act(cx, |window, _| {
        let native = window.find("native");
        assert_eq!(native.label(), Some("Interface: native"));
        assert!(window.try_find("restart").is_none());
    });
    all.click(cx, "web");
    assert!(all.is_there(cx, "restart"));
    all.click(cx, "native");
    assert!(!all.is_there(cx, "restart"), "it runs already");
    all.press(cx, "escape");

    // The palette leads there.
    all.press(cx, "ctrl-`");
    all.act(cx, |window, cx| window.input("interface: web", cx));
    all.press(cx, "enter");
    assert!(all.is_there(cx, "restart"));
    let chosen = cx.update(|cx| updates.read(cx).model().interfaces.clone());
    assert_eq!(chosen.unwrap().chosen, Interface::Web);
}

/// All in one test, because it is so for the whole process.
#[gpui_kit::test]
fn podscope_does_not_end_during_a_change_to_a_cluster(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    all.click(cx, "version");
    all.click(cx, "web");
    let running = Running::new("dev");
    // A restart would panic in a test.
    all.click(cx, "restart");
    all.act(cx, |window, _| {
        assert_eq!(window.find("restart-error").label(), Some(BUSY));
    });
    assert!(!all.act(cx, may_close));
    drop(running);
    // Other tests can be saving something at this moment.
    let start = Instant::now();
    while !all.act(cx, may_close) {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::yield_now();
    }
}

#[gpui_kit::test]
fn a_message_does_not_get_in_the_way_of_the_title_bar(cx: &mut TestAppContext) {
    let all = Opened::new(cx);
    all.act(cx, |window, cx| {
        window.push_notification(Notification::warning("Something happened"), cx);
    });
    // It slides in for less than half a second.
    for _ in 0..15 {
        let before = cx.update(|cx| theme::current(cx));
        all.click(cx, "theme");
        assert!(before != cx.update(|cx| theme::current(cx)), "no click");
        cx.executor().advance_clock(Duration::from_millis(35));
    }
}
