//! Uses the dock in a window without a screen.

use gpui_kit::component::Root;
use gpui_kit::test::{TestEventExt, TestWindowExt};
use gpui_kit::{
    point, px, App, AppContext, Entity, MouseButton, ScrollDelta, TestAppContext, Window,
    WindowHandle,
};
use podscope_core::dock::{DockRequest, DockTabKind};
use podscope_core::log_view::{LogMessage, LogView};
use podscope_core::main_window::WindowMessage as W;
use podscope_core::object_menu::Command;
use podscope_core::object_panel::PanelMessage;
use podscope_core::resource_table::TableMessage;
use podscope_core::terminal_session::ToShell;
use podscope_core::terminal_view::{End, TerminalMessage, TerminalView};
use podscope_core::test_support::row;

use crate::frame::Frame;
use crate::part::Part;
use crate::tests::open_frame;

/// The window with the dock in it.
struct Test<'a> {
    window: WindowHandle<Root>,
    frame: Entity<Frame>,
    cx: &'a mut TestAppContext,
}

impl<'a> Test<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let (window, frame) = open_frame(Vec::new(), cx);
        Self { window, frame, cx }
    }

    fn open(&mut self, kind: DockTabKind) -> u64 {
        let (namespace, name) = ("shop".to_string(), "web-1".to_string());
        self.tell(W::OpenDock(match kind {
            DockTabKind::Logs => DockRequest::Logs {
                namespace,
                pod: name,
                container: None,
            },
            DockTabKind::Terminal => DockRequest::Terminal {
                namespace,
                pod: name,
                container: None,
            },
            DockTabKind::Events => DockRequest::Events {
                namespace,
                kind: "Pod".into(),
                name,
            },
        }));
        self.cx.update(|cx| {
            let main = self.frame.read(cx).main();
            let dock = &main.read(cx).model().dock;
            dock.active("test").unwrap().id
        })
    }

    fn tell(&mut self, message: W) {
        let main = self.cx.update(|cx| self.frame.read(cx).main());
        self.cx
            .update(|cx| main.update(cx, |main, cx| main.send(message, cx)));
        self.cx.run_until_parked();
    }

    /// Does something in the window, and what comes of that.
    fn act<R>(&mut self, act: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let act = |window: &mut Window, cx: &mut App| {
            window.render_frame(cx);
            act(window, cx)
        };
        let window = self.window.into();
        let result = self
            .cx
            .update_window(window, |_, window, cx| act(window, cx));
        self.cx.run_until_parked();
        // What the last frame measured counts for the next one.
        self.cx
            .update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        self.cx.run_until_parked();
        result.unwrap()
    }

    fn click(&mut self, id: &str) {
        let id = id.to_string();
        self.act(|window, cx| window.click(id, cx));
    }

    fn press(&mut self, key: &str) {
        self.act(|window, cx| window.press(key, cx));
    }

    fn is_there(&mut self, id: &str) -> bool {
        let id = id.to_string();
        self.act(|window, _| window.try_find(id).is_some())
    }

    fn logs(&mut self) -> Entity<Part<LogView>> {
        let id = self.open(DockTabKind::Logs);
        self.cx.update(|cx| {
            let dock = self.frame.read(cx).dock();
            let logs = dock.read(cx).logs(id).unwrap();
            logs.read(cx).part()
        })
    }

    /// The logs with these lines, of a Pod with two containers.
    fn logs_with(&mut self, lines: impl Iterator<Item = String>) -> Entity<Part<LogView>> {
        let logs = self.logs();
        self.log(&logs, |logs| logs.test_containers(&["db", "web"]));
        self.log(&logs, |logs| logs.test_lines(lines));
        logs
    }

    /// The logs of a Deployment with these Pods, which have a container each.
    fn workload_logs(&mut self, pods: &[&str]) -> Entity<Part<LogView>> {
        self.tell(W::OpenDock(DockRequest::WorkloadLogs {
            namespace: "shop".into(),
            kind: "Deployment".into(),
            name: "web".into(),
            pods: Default::default(),
        }));
        let logs = self.cx.update(|cx| {
            let frame = self.frame.read(cx);
            let id = frame
                .main()
                .read(cx)
                .model()
                .dock
                .active("test")
                .unwrap()
                .id;
            let logs = frame.dock().read(cx).logs(id).unwrap();
            logs.read(cx).part()
        });
        let pods: Vec<(&str, &[&str])> = pods.iter().map(|pod| (*pod, &["app"][..])).collect();
        self.log(&logs, |logs| logs.test_pods(&pods));
        logs
    }

    fn log(&mut self, logs: &Entity<Part<LogView>>, message: impl FnOnce(&LogView) -> LogMessage) {
        self.act(|_, cx| {
            logs.update(cx, |logs, cx| {
                let message = message(logs.model());
                logs.send(message, cx);
            });
        });
    }

    fn see_logs<R>(&mut self, logs: &Entity<Part<LogView>>, see: impl FnOnce(&LogView) -> R) -> R {
        self.cx.update(|cx| see(logs.read(cx).model()))
    }

    /// A tab with a running shell.
    fn terminal(&mut self) -> Shell {
        let id = self.open(DockTabKind::Terminal);
        let part = self.cx.update(|cx| {
            let dock = self.frame.read(cx).dock();
            let terminal = dock.read(cx).terminal(id).unwrap();
            terminal.read(cx).part()
        });
        self.shell(&part, |_| {
            TerminalMessage::Containers(Ok(vec!["db".into(), "web".into()]))
        });
        let mut got = None;
        self.shell(&part, |terminal| {
            let (connected, receiver) = terminal.test_shell();
            got = Some(receiver);
            connected
        });
        let got = got.unwrap();
        Shell { part, got }
    }

    fn shell(
        &mut self,
        terminal: &Entity<Part<TerminalView>>,
        message: impl FnOnce(&TerminalView) -> TerminalMessage,
    ) {
        self.act(|_, cx| {
            terminal.update(cx, |terminal, cx| {
                let message = message(terminal.model());
                terminal.send(message, cx);
            });
        });
    }

    fn see_shell<R>(&mut self, shell: &Shell, see: impl FnOnce(&TerminalView) -> R) -> R {
        self.cx.update(|cx| see(shell.part.read(cx).model()))
    }

    fn copied(&mut self) -> Option<String> {
        let item = self.cx.read_from_clipboard();
        item.and_then(|item| item.text())
    }
}

struct Shell {
    part: Entity<Part<TerminalView>>,
    got: futures::channel::mpsc::UnboundedReceiver<ToShell>,
}

impl Shell {
    /// What was typed since the last time.
    fn typed(&mut self) -> String {
        let mut typed = Vec::new();
        while let Ok(message) = self.got.try_recv() {
            if let ToShell::Input(bytes) = message {
                typed.extend(bytes);
            }
        }
        String::from_utf8(typed).unwrap()
    }

    fn last_size(&mut self) -> Option<(usize, usize)> {
        let mut last = None;
        while let Ok(message) = self.got.try_recv() {
            if let ToShell::Size(columns, rows) = message {
                last = Some((columns, rows));
            }
        }
        last
    }
}

#[gpui_kit::test]
fn tabs_open_close_and_get_out_of_the_way(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    assert!(!test.is_there("resize-dock"));
    let logs = test.open(DockTabKind::Logs);
    let events = test.open(DockTabKind::Events);
    let (logs, events) = (format!("dock-tab-{logs}"), format!("dock-tab-{events}"));
    test.act(|window, _| {
        assert_eq!(window.find(events.clone()).selected(), Some(true));
        assert_eq!(window.find(logs.clone()).selected(), Some(false));
        assert!(window.try_find("log-lines").is_none());
    });
    test.click(&logs);
    assert!(test.is_there("log-lines"));

    test.click("dock-minimize");
    assert!(!test.is_there("log-lines"));
    test.click("dock-open");
    assert!(test.is_there("log-lines"));

    test.act(|window, cx| window.within(logs.clone()).click("close", cx));
    assert!(!test.is_there(&logs) && test.is_there(&events));
    test.tell(W::DockMenu(podscope_core::dock::DockMenuAction::CloseAll));
    assert!(!test.is_there("resize-dock"));
}

#[gpui_kit::test]
fn commands_of_an_object_open_tabs(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    // The page opens when the window hears of a change.
    test.tell(W::MinimizeDock(false));
    let table = test.cx.update(|cx| test.frame.read(cx).table(cx).unwrap());
    let titles = |test: &mut Test| {
        test.cx.update(|cx| {
            let main = test.frame.read(cx).main();
            let tabs = main.read(cx).model().dock.visible("test");
            tabs.iter()
                .map(|tab| (tab.kind, tab.target.clone()))
                .collect::<Vec<_>>()
        })
    };
    for command in [Command::Logs(None), Command::Terminal(None)] {
        let message = PanelMessage::Run {
            group: String::new(),
            kind: "Pod".into(),
            row: row("shop", "web-1"),
            command,
        };
        test.act(|_, cx| {
            table.update(cx, |table, cx| table.send(TableMessage::Panel(message), cx))
        });
    }
    let web = "web-1".to_string();
    assert_eq!(
        titles(&mut test),
        [
            (DockTabKind::Logs, web.clone()),
            (DockTabKind::Terminal, web)
        ]
    );
    assert!(test.is_there("terminal"));
}

#[gpui_kit::test]
fn the_edge_changes_the_height(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    test.open(DockTabKind::Logs);
    let height =
        |test: &mut Test| test.act(|window, _| window.find("resize-dock").numeric_value().unwrap());
    let before = height(&mut test);
    let from = test.act(|window, _| window.find("resize-dock").bounds().center());
    // The window has to be drawn in between to follow the mouse.
    test.act(|window, cx| window.pointer_down(from, MouseButton::Left, cx));
    let to = from - point(px(0.0), px(60.0));
    let left = MouseButton::Left;
    test.act(|window, cx| window.pointer_move(to, Some(left), cx));
    test.act(|window, cx| window.pointer_up(to, left, cx));
    assert_eq!(height(&mut test), before + 60.0);
}

#[gpui_kit::test]
fn only_the_newest_log_lines_are_laid_out(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let logs = test.logs_with((0..100_000).map(|n| format!("line {n}")));
    let last = test.see_logs(&logs, |logs| logs.len()) - 1;
    test.act(|window, _| {
        let line = window.find(("log-line", last));
        assert_eq!(line.label(), Some("line 99999"));
        assert!(window.try_find(("log-line", last - 100)).is_none());
        assert!(window.try_find(("log-line", 1usize)).is_none());
    });
}

#[gpui_kit::test]
fn lines_of_a_workload_start_with_their_pod(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let long = "a-very-long-name-of-a-workload-7d9f8c6b5d-x2k4z";
    let logs = test.workload_logs(&["web-1", long]);
    let of_long = format!("{long}/app");
    test.log(&logs, |logs| {
        logs.test_loaded(&[("web-1/app", &[(2, "b")]), (&of_long, &[(1, "a")])])
    });
    test.act(|window, _| {
        let label = |line: usize| window.find(("log-line", line)).label().map(str::to_string);
        let short = "a-very-long-name-of-…ad-7d9f8c6b5d-x2k4z";
        assert_eq!(label(0), Some(format!("{short} │ a")));
        assert_eq!(label(1).as_deref(), Some("web-1 │ b"));
        // Only a name that is cut needs a hint.
        assert!(window.try_find(("log-pod", 0usize)).is_some());
        assert!(window.try_find(("log-pod", 1usize)).is_none());
        assert!(window.try_find("logs-hint").is_none());
    });
    test.press("tab");
    test.click("log-lines");
    test.press("ctrl-a");
    test.press("ctrl-c");
    let copied = format!("{long} │ a\nweb-1 │ b");
    assert_eq!(test.copied(), Some(copied));
}

#[gpui_kit::test]
fn one_pod_of_a_workload_can_be_chosen(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let logs = test.workload_logs(&["web-1", "web-2"]);
    test.log(&logs, |logs| {
        logs.test_loaded(&[("web-1/app", &[(1, "a")]), ("web-2/app", &[(2, "b")])])
    });
    test.click("pod");
    // The first entry is for all of them.
    for key in ["down", "down", "down", "enter"] {
        test.press(key);
    }
    let pod = test.see_logs(&logs, |logs| logs.pod().map(str::to_string));
    assert_eq!(pod.as_deref(), Some("web-2"));
    test.log(&logs, |logs| {
        logs.test_loaded(&[("web-2/app", &[(2, "b")])])
    });
    test.act(|window, _| {
        assert_eq!(window.find(("log-line", 0usize)).label(), Some("b"));
    });
    // The view says when it has nothing to show.
    test.log(&logs, |logs| logs.test_pods(&[]));
    test.act(|window, _| {
        let hint = window.find("logs-hint").label().map(str::to_string);
        assert!(hint.unwrap().starts_with("web-2 is gone."));
    });
    // The logs of a Pod have no such choice.
    test.logs();
    assert!(!test.is_there("pod"));
}

#[gpui_kit::test]
fn a_search_shows_its_match(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let logs = test.logs_with((0..5000).map(|n| format!("line {n}")));
    test.click("log-search");
    test.act(|window, cx| window.input("line 7", cx));
    assert!(test.is_there("next-match"));
    test.act(|window, _| {
        assert_eq!(window.find(("log-line", 7usize)).label(), Some("line 7"));
    });
    // The second one is line 70.
    test.press("enter");
    test.act(|window, _| assert!(window.try_find(("log-line", 70usize)).is_some()));

    test.click("filter-lines");
    let shown = test.see_logs(&logs, |logs| logs.len());
    assert_eq!(shown, 111);
    test.press("escape");
    assert_eq!(test.see_logs(&logs, |logs| logs.query.clone()), "");
}

#[gpui_kit::test]
fn marked_log_lines_are_copied(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let logs = test.logs_with(["one two", "\tthree"].map(str::to_string).into_iter());
    let line = test.act(|window, _| window.find(("log-line", 0usize)).bounds());
    test.act(|window, cx| {
        window.click_at(("log-line", 0usize), point(px(2.0), px(5.0)), cx);
        window.double_click("log-lines", cx);
    });
    assert_eq!(line.size.height, px(19.0));
    test.press("ctrl-a");
    test.press("ctrl-c");
    assert_eq!(test.copied().as_deref(), Some("one two\n\tthree"));
    assert!(test.see_logs(&logs, |logs| logs.selected_text().is_some()));
}

#[gpui_kit::test]
fn the_mouse_marks_log_lines(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    test.logs_with(["one", "\ttwo", "three"].map(str::to_string).into_iter());
    let line =
        |test: &mut Test, n: usize| test.act(|window, _| window.find(("log-line", n)).bounds());
    let (first, second) = (line(&mut test, 0), line(&mut test, 1));
    let from = first.origin + point(px(0.0), px(5.0));
    let to = second.origin + point(px(400.0), px(5.0));
    let left = MouseButton::Left;
    test.act(|window, cx| window.pointer_down(from, left, cx));
    test.act(|window, cx| window.pointer_move(to, Some(left), cx));
    test.act(|window, cx| window.pointer_up(to, left, cx));
    // It ended there.
    test.act(|window, cx| window.pointer_move(from, None, cx));
    test.press("ctrl-c");
    assert_eq!(test.copied().as_deref(), Some("one\n\ttwo"));
}

#[gpui_kit::test]
fn a_log_is_saved_where_the_user_says(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let logs = test.logs_with(["one", "two"].map(str::to_string).into_iter());
    test.log(&logs, |_| LogMessage::DownloadShown);
    assert!(test.cx.did_prompt_for_new_path());
    let path = std::env::temp_dir().join(format!("podscope-dock-{}.log", std::process::id()));
    test.cx.simulate_new_path_selection(|_| Some(path.clone()));
    test.cx.run_until_parked();
    let text = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    assert_eq!(text.unwrap().trim_end(), "one\ntwo");
}

#[gpui_kit::test]
fn keys_go_to_the_shell(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let mut shell = test.terminal();
    // It has the keyboard without a click.
    test.act(|window, cx| window.input("ls é", cx));
    assert_eq!(shell.typed(), "ls é");
    for (key, bytes) in [
        ("enter", "\r"),
        ("tab", "\t"),
        ("backspace", "\u{7f}"),
        ("up", "\u{1b}[A"),
        ("escape", "\u{1b}"),
        ("ctrl-c", "\u{3}"),
        ("ctrl-v", "\u{16}"),
        ("alt-b", "\u{1b}b"),
    ] {
        test.press(key);
        assert_eq!(shell.typed(), bytes, "{key}");
    }
}

#[gpui_kit::test]
fn text_is_copied_from_and_pasted_into_a_shell(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let mut shell = test.terminal();
    let part = shell.part.clone();
    test.shell(&part, |terminal| terminal.test_output(b"web-1 ready"));
    test.act(|window, cx| {
        let options = gpui_kit::test::ClickOptions::new()
            .with_offset(point(px(15.0), px(12.0)))
            .with_count(2);
        window.click_with_options("terminal", options, cx);
    });
    test.press("ctrl-c");
    assert_eq!(test.copied().as_deref(), Some("web-1"));
    assert_eq!(shell.typed(), "");
    // Nothing is marked any more, so it stops the program again.
    test.press("ctrl-c");
    assert_eq!(shell.typed(), "\u{3}");
    test.press("ctrl-shift-v");
    assert_eq!(shell.typed(), "web-1");
}

#[gpui_kit::test]
fn the_shell_knows_its_size_and_scrolls(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let mut shell = test.terminal();
    let (columns, rows) = shell.last_size().unwrap();
    assert_eq!(
        test.see_shell(&shell, |shell| shell.view().rows.len()),
        rows
    );
    test.tell(W::DockHeight(480.0));
    test.act(|_, _| {});
    let taller = shell.last_size().unwrap();
    assert_eq!(taller.0, columns);
    assert!(taller.1 > rows);

    let part = shell.part.clone();
    let lines: String = (0..100).map(|n| format!("{n}\r\n")).collect();
    test.shell(&part, |terminal| terminal.test_output(lines.as_bytes()));
    assert!(!test.is_there("terminal-history"));
    let up = ScrollDelta::Lines(point(0.0, 3.0));
    test.act(|window, cx| window.scroll("terminal", up, cx));
    assert_eq!(test.see_shell(&shell, |shell| shell.view().offset), 3);
    // Saying so leaves the size as it is, which would go back to the end.
    assert!(test.is_there("terminal-history"));
    assert_eq!(shell.last_size(), None);
}

#[gpui_kit::test]
fn an_ended_shell_starts_again(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let mut shell = test.terminal();
    let part = shell.part.clone();
    test.shell(&part, |terminal| {
        TerminalMessage::Ended(terminal.session(), End::Exited, "Process exited (0)".into())
    });
    assert!(test.is_there("terminal-ended"));
    test.press("a");
    assert_eq!(shell.typed(), "");
    test.click("restart");
    test.shell(&part, |terminal| {
        let (connected, got) = terminal.test_shell();
        shell.got = got;
        connected
    });
    // The new one took the keyboard from the button.
    test.act(|window, cx| window.input("ls", cx));
    assert_eq!(shell.typed(), "ls");
}
