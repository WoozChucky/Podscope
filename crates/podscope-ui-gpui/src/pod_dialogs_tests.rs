//! Uses the dialogs about a Pod in a window without a screen.

use std::sync::Arc;

use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{Entity, TestAppContext, WindowHandle};
use podscope_core::copy_files::{CopyForm, CopyMessage, Found, Question};
use podscope_core::debug_container::{Choices, DebugContainer, DebugForm, DebugMessage};
use podscope_core::dock::DockRequest;
use podscope_core::main_window::WindowMessage as W;
use podscope_core::model::Model;
use podscope_core::object_menu::PodDialog;
use podscope_core::terminal_view::{End, TerminalMessage, TerminalView, NO_SHELL_TEXT};
use podscope_core::test_support::conn;
use podscope_kube::debug::DebugState;
use serde_json::json;

use crate::frame::Frame;
use crate::page_tests::{act, click, is_there};
use crate::part::Part;
use crate::pod_dialogs::{CopyDialog, DebugDialog};
use crate::pod_terminal::PodTerminal;
use crate::tests::open_frame;

struct Test {
    window: WindowHandle<Root>,
    frame: Entity<Frame>,
}

impl Test {
    fn new(cx: &mut TestAppContext) -> Self {
        let (window, frame) = open_frame(Vec::new(), cx);
        Self { window, frame }
    }

    fn debug_form(&self, cx: &mut TestAppContext) -> Entity<Part<DebugForm>> {
        cx.update(|cx| {
            let dialog = self.frame.read(cx).dialog().unwrap();
            let dialog: Entity<DebugDialog> = dialog.downcast().ok().unwrap();
            dialog.read(cx).form()
        })
    }

    fn open_dock(&self, cx: &mut TestAppContext, request: DockRequest) -> Entity<PodTerminal> {
        cx.update(|cx| {
            let main = self.frame.read(cx).main();
            main.update(cx, |main, cx| main.send(W::OpenDock(request), cx));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let main = self.frame.read(cx).main();
            let id = main.read(cx).model().dock.active("test").unwrap().id;
            let dock = self.frame.read(cx).dock();
            dock.read(cx).terminal(id).unwrap()
        })
    }

    fn tell(
        &self,
        cx: &mut TestAppContext,
        terminal: &Entity<PodTerminal>,
        message: impl FnOnce(&TerminalView) -> TerminalMessage,
    ) {
        cx.update(|cx| {
            let part = terminal.read(cx).part();
            part.update(cx, |part, cx| {
                let message = message(part.model());
                part.send(message, cx);
            });
        });
        cx.run_until_parked();
    }
}

fn give<T: Model>(cx: &mut TestAppContext, form: &Entity<Part<T>>, message: T::Message) {
    cx.update(|cx| form.update(cx, |form, cx| form.send(message, cx)));
    cx.run_until_parked();
}

fn see<T: Model, R>(
    cx: &mut TestAppContext,
    form: &Entity<Part<T>>,
    see: impl FnOnce(&T) -> R,
) -> R {
    cx.update(|cx| see(form.read(cx).model()))
}

/// One in the cluster of the window.
fn debug_container() -> DebugContainer {
    let mut conn = conn();
    Arc::make_mut(&mut conn.context).name = "test".into();
    DebugContainer::new(&conn, "shop", "web-1", "debug-abc")
}

/// The dialog for a Pod with two containers.
fn open_debug(test: &Test, cx: &mut TestAppContext) -> Entity<Part<DebugForm>> {
    let dialog = PodDialog::Debug {
        namespace: "shop".into(),
        pod: "web-1".into(),
        container: Some("web".into()),
    };
    cx.update(|cx| Frame::open_dialog(&test.frame.downgrade(), conn(), dialog, cx));
    cx.run_until_parked();
    let form = test.debug_form(cx);
    let pod = json!({"spec": {"containers": [{"name": "side"}, {"name": "web"}]}});
    give(cx, &form, DebugMessage::Loaded(Choices::of(&pod)));
    form
}

#[gpui_kit::test]
fn the_debug_dialog_asks_for_what_is_needed(cx: &mut TestAppContext) {
    let test = Test::new(cx);
    let form = open_debug(&test, cx);
    assert!(is_there(test.window, cx, "debug-dialog"));
    assert_eq!(see(cx, &form, |form| form.target.clone()), "web");

    act(test.window, cx, |window, cx| {
        window.click("image", cx);
        window.press("ctrl-a", cx);
        window.input("alpine:3", cx);
    });
    click(test.window, cx, "without-root");
    let (image, without_root) = see(cx, &form, |form| (form.image.clone(), form.without_root));
    assert_eq!((image.as_str(), without_root), ("alpine:3", true));

    click(test.window, cx, "cancel");
    assert!(!is_there(test.window, cx, "debug-dialog"));
    cx.update(|cx| assert!(test.frame.read(cx).dialog().is_none()));
}

#[gpui_kit::test]
fn the_debug_dialog_stays_open_with_a_refusal(cx: &mut TestAppContext) {
    let test = Test::new(cx);
    let form = open_debug(&test, cx);
    assert!(!is_there(test.window, cx, "dialog-error-scroll"));
    let refusal = std::io::Error::other("violates PodSecurity \"restricted:latest\"");
    give(cx, &form, DebugMessage::Added(Err(refusal.into())));
    assert!(is_there(test.window, cx, "dialog-error-scroll"));
    assert!(is_there(test.window, cx, "try-without-root"));
}

#[gpui_kit::test]
fn a_debug_container_ends_with_its_tab(cx: &mut TestAppContext) {
    let test = Test::new(cx);
    let form = open_debug(&test, cx);
    let container = debug_container();
    let is_gone = container.test_watch();
    give(cx, &form, DebugMessage::Added(Ok(container)));
    drop(form);
    assert!(!is_there(test.window, cx, "debug-dialog"));

    let (main, id) = cx.update(|cx| {
        let main = test.frame.read(cx).main();
        let id = main.read(cx).model().dock.active("test").unwrap().id;
        (main, id)
    });
    assert!(!is_gone());
    cx.update(|cx| main.update(cx, |main, cx| main.send(W::CloseDockTab(id), cx)));
    cx.run_until_parked();
    assert!(is_gone());
}

#[gpui_kit::test]
fn a_debug_terminal_says_what_it_waits_for(cx: &mut TestAppContext) {
    let test = Test::new(cx);
    let container = debug_container();
    let terminal = test.open_dock(cx, DockRequest::Debug(container));
    let height = |cx: &mut TestAppContext| {
        act(test.window, cx, |window, cx| {
            let text = terminal.read(cx).part().read(cx).model().waiting_text();
            let id = format!("loading-{}", text.unwrap());
            window.find(id).bounds().size.height
        })
    };
    test.tell(cx, &terminal, |_| {
        TerminalMessage::Debug(DebugState::Starting(None))
    });
    let short = height(cx);
    // The reasons of a container runtime are long.
    let why = format!("ErrImagePull: {}", "failed to pull the image ".repeat(20));
    test.tell(cx, &terminal, |_| {
        TerminalMessage::Debug(DebugState::Starting(Some(why)))
    });
    assert!(height(cx) > short);
}

#[gpui_kit::test]
fn a_terminal_without_a_shell_offers_a_debug_container(cx: &mut TestAppContext) {
    let test = Test::new(cx);
    let request = DockRequest::Terminal {
        namespace: "shop".into(),
        pod: "web-1".into(),
        container: Some("web".into()),
    };
    let terminal = test.open_dock(cx, request);
    test.tell(cx, &terminal, |terminal| {
        TerminalMessage::Ended(
            terminal.session(),
            End::NoShell,
            "exec: no such file".into(),
        )
    });
    act(test.window, cx, |window, _| {
        assert_eq!(window.find("no-shell").label(), Some(NO_SHELL_TEXT));
        assert!(window.try_find("terminal-ended").is_none());
    });
    click(test.window, cx, "debug");
    let form = test.debug_form(cx);
    assert_eq!(see(cx, &form, |form| form.pod.clone()), "web-1");
}

/// The dialog for a Pod with two containers.
fn open_copy(test: &Test, cx: &mut TestAppContext) -> Entity<Part<CopyForm>> {
    let dialog = PodDialog::CopyFiles {
        namespace: "shop".into(),
        pod: "web-1".into(),
    };
    cx.update(|cx| Frame::open_dialog(&test.frame.downgrade(), conn(), dialog, cx));
    cx.run_until_parked();
    let form = cx.update(|cx| {
        let dialog = test.frame.read(cx).dialog().unwrap();
        let dialog: Entity<CopyDialog> = dialog.downcast().ok().unwrap();
        dialog.read(cx).form()
    });
    let pod = json!({"spec": {"containers": [{"name": "web"}, {"name": "side"}]}});
    let found = Found::of(&pod, Some("C:\\Downloads".into()));
    give(cx, &form, CopyMessage::Loaded(Ok(found)));
    form
}

#[gpui_kit::test]
fn the_copy_dialog_has_paths_for_both_ways(cx: &mut TestAppContext) {
    let test = Test::new(cx);
    let form = open_copy(&test, cx);
    act(test.window, cx, |window, cx| {
        window.click("path-there", cx);
        window.input("var/log", cx);
    });
    let paths = |cx: &mut TestAppContext| {
        see(cx, &form, |form| {
            let paths = form.paths();
            (paths.there.clone(), paths.here.clone())
        })
    };
    assert_eq!(paths(cx), ("var/log".into(), "C:\\Downloads".into()));
    assert!(is_there(test.window, cx, "choose-folder"));
    assert!(!is_there(test.window, cx, "choose-file"));
    // It has to start with a slash.
    click(test.window, cx, "copy");
    assert!(is_there(test.window, cx, "dialog-error-scroll"));

    click(test.window, cx, "To the Pod");
    assert!(!is_there(test.window, cx, "dialog-error-scroll"));
    assert!(is_there(test.window, cx, "choose-file"));
    assert_eq!(paths(cx), ("/tmp".into(), String::new()));
    // What a chooser gives is shown in the field.
    give(cx, &form, CopyMessage::Here("C:\\notes.txt".into()));
    act(test.window, cx, |window, cx| {
        window.click("path-here", cx);
        window.press("end", cx);
        window.input("2", cx);
    });
    assert_eq!(paths(cx).1, "C:\\notes.txt2");
}

#[gpui_kit::test]
fn the_copy_dialog_asks_before_it_replaces_something(cx: &mut TestAppContext) {
    let test = Test::new(cx);
    let form = open_copy(&test, cx);
    give(cx, &form, CopyMessage::There("/var/log".into()));
    // No folder has this name, so that nothing is copied when it agrees.
    let here = std::env::temp_dir().join("podscope-ui-gpui-no-folder");
    give(cx, &form, CopyMessage::Here(here.display().to_string()));
    let request = see(cx, &form, |form| form.request().unwrap());
    let ask = || {
        let question = Question {
            text: "It exists already.\nThe copy takes its place.".into(),
            agree: "Replace",
            replaces: None,
        };
        CopyMessage::Checked(Box::new(request.clone()), Ok(Some(question)))
    };
    give(cx, &form, ask());
    assert!(is_there(test.window, cx, "copy-question"));
    assert!(!is_there(test.window, cx, "copy"));
    // One step back, not out of the dialog.
    act(test.window, cx, |window, cx| window.press("escape", cx));
    assert!(!is_there(test.window, cx, "copy-question"));
    assert!(is_there(test.window, cx, "path-there"));

    give(cx, &form, ask());
    click(test.window, cx, "agree");
    assert!(!is_there(test.window, cx, "copy-dialog"));
}
