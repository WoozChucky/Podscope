//! Uses Ask AI in a window without a screen, with a made-up provider.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    point, px, App, ElementId, Role, ScrollDelta, SharedString, TestAppContext, Window,
};
use podscope_core::ask_ai::AskAi;
use podscope_core::chat::provider_label;
use podscope_core::main_window::{Dialog, WindowMessage as W};
use podscope_core::object_menu::Command;
use podscope_core::object_panel::PanelMessage;
use podscope_core::resource_table::TableMessage;
use podscope_core::test_support::{calls, row, says, FakeOutside};
use podscope_core::workspace::{AskResource, AskSeed};
use podscope_settings::{AiSettings, ChatMode, PromptShortcut, ProviderKind};
use serde_json::json;

use crate::ask_ai::{AskPanel, FakeAi};
use crate::chrome_tests::Opened;

/// Each kind of block that an answer can have.
const EVERYTHING: &str = "All **fine**.\n\n# Pods\n1. `web`\n2. *db*\n\n- [x] checked\n- [ ] open\n\n| Pod | Phase |\n|---|---|\n| web | Running |\n| db |\n\n> quoted\n\n---\n```yaml\nkind: Pod\n```\n```\n```\n";

struct Test {
    all: Opened,
    outside: Arc<FakeOutside>,
}

impl Test {
    fn new(outside: Arc<FakeOutside>, cx: &mut TestAppContext) -> Self {
        let all = Opened::new(cx);
        cx.update(|cx| cx.set_global(FakeAi(outside.clone())));
        Self { all, outside }
    }

    /// With the panel open.
    fn open(outside: Arc<FakeOutside>, cx: &mut TestAppContext) -> Self {
        let test = Self::new(outside, cx);
        test.all.click(cx, "ask-ai");
        test.wait(cx, |chat| chat.is_empty() || !chat.messages().is_empty());
        test
    }

    fn panel<R>(&self, cx: &mut TestAppContext, see: impl FnOnce(&AskPanel) -> R) -> R {
        cx.update(|cx| {
            let panel = self.all.frame.read(cx).ask_ai().expect("it was opened");
            see(panel.read(cx))
        })
    }

    fn see<R>(&self, cx: &mut TestAppContext, see: impl FnOnce(&AskAi) -> R) -> R {
        let chat = self.panel(cx, AskPanel::chat);
        cx.update(|cx| see(chat.read(cx).model()))
    }

    /// Waits for the work of the core, which has its own threads.
    fn wait(&self, cx: &mut TestAppContext, is_so: impl Fn(&AskAi) -> bool) {
        let start = Instant::now();
        while !self.see(cx, &is_so) {
            assert!(start.elapsed() < Duration::from_secs(20), "it never came");
            std::thread::yield_now();
            cx.run_until_parked();
        }
    }

    fn typed(&self, cx: &mut TestAppContext) -> String {
        let input = self.panel(cx, AskPanel::input);
        cx.update(|cx| input.read(cx).value().to_string())
    }

    /// Types into the text box, like a user who clicked into it.
    fn type_in(&self, cx: &mut TestAppContext, text: &str) {
        let input = self.panel(cx, AskPanel::input);
        self.all.act(cx, |window, cx| {
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        self.all.act(cx, |window, cx| window.input(text, cx));
    }
}

fn is_disabled(window: &Window, id: &'static str) -> bool {
    window.find(id).disabled() == Some(true)
}

fn label(window: &Window, id: &str) -> Option<String> {
    let found = window.try_find(id.to_string())?;
    Some(found.label().unwrap_or_default().to_string())
}

#[gpui_kit::test]
fn a_question_is_sent_with_enter_and_answered(cx: &mut TestAppContext) {
    let replies = [
        vec![
            says("Let me look."),
            calls(0, "list_resources", json!({"kind": "pods"})),
        ],
        vec![says(EVERYTHING)],
    ];
    let test = Test::open(FakeOutside::new(replies), cx);
    test.type_in(cx, "How");
    test.all.press(cx, "shift-enter");
    test.type_in(cx, "is it?");
    assert_eq!(test.typed(cx), "How\nis it?", "Shift+Enter adds a line");
    test.all.press(cx, "enter");
    assert_eq!(test.typed(cx), "");
    test.wait(cx, |chat| !chat.is_busy());

    let session = test.see(cx, |chat| chat.newest().0);
    let message = |place: usize| format!("message-{session}-{place}");
    test.all.act(cx, |window, cx| {
        assert_eq!(label(window, &message(0)).unwrap(), "How\nis it?");
        let call = window.find(message(2));
        assert_eq!(call.role(), Some(Role::Button));
        assert_eq!(call.label(), Some("⚙ list_resources"));
        assert_eq!(label(window, &message(3)).unwrap(), "✓ list_resources");
        assert!(label(window, &message(4)).unwrap().starts_with("All"));
        window.click(message(2), cx);
    });
    // What was open is drawn too.
    test.all.act(cx, |_, _| {});
    assert_eq!(test.outside.take_log().len(), 3);
}

#[gpui_kit::test]
fn answers_and_their_code_are_copied(cx: &mut TestAppContext) {
    let reply = "Try:\n```sh\nkubectl get pods\n```";
    let test = Test::open(FakeOutside::new([vec![says(reply)]]), cx);
    test.type_in(cx, "How?");
    test.all.press(cx, "enter");
    test.wait(cx, |chat| !chat.is_busy());
    let session = test.see(cx, |chat| chat.newest().0);
    let message = ElementId::from(SharedString::from(format!("message-{session}-1")));
    let copied = |cx: &mut TestAppContext, id: ElementId, tip: &str| {
        test.all.act(cx, |window, cx| {
            assert_eq!(window.find(id.clone()).label(), Some(tip));
            window.click(id.clone(), cx);
        });
        test.all.act(cx, |window, _| {
            assert_eq!(window.find(id).label(), Some("Copied"));
        });
        cx.read_from_clipboard().unwrap().text().unwrap()
    };
    let code = ElementId::from((message.clone(), "text"));
    // The text before it is the first block.
    let code = ElementId::from((ElementId::from((code, "1")), "copy"));
    assert_eq!(copied(cx, code, "Copy code"), "kubectl get pods");
    let whole = ElementId::from((message, "copy-message"));
    assert_eq!(copied(cx, whole, "Copy message"), reply);
}

#[gpui_kit::test]
fn a_web_search_waits_for_a_click(cx: &mut TestAppContext) {
    let search = || vec![calls(0, "internet_search", json!({"query": "helm 4"}))];
    let replies = [search(), search(), vec![says("Done.")]];
    let test = Test::open(FakeOutside::new(replies), cx);
    test.all.click(cx, "Agent");
    assert_eq!(test.see(cx, AskAi::mode), ChatMode::Agent);
    test.type_in(cx, "Look it up");
    test.all.press(cx, "enter");
    test.wait(cx, |chat| chat.search_question().is_some());
    // Enter is no yes, and Escape is a no.
    test.all.press(cx, "enter");
    assert!(test.see(cx, |chat| chat.search_question().is_some()));
    test.all.press(cx, "escape");
    test.wait(cx, |chat| chat.messages().len() == 4);
    test.wait(cx, |chat| chat.search_question().is_some());
    assert_eq!(test.outside.take_log(), ["reply", "reply"]);

    // Nobody can answer while the panel is closed.
    test.all.send(cx, W::CloseAsk);
    assert!(!test.all.is_there(cx, "search-web"));
    test.all.click(cx, "ask-ai");
    test.all.click(cx, "search-web");
    test.wait(cx, |chat| !chat.is_busy());
    let log = test.outside.take_log();
    assert_eq!(log, ["search {\"query\":\"helm 4\"}", "reply"]);
}

#[gpui_kit::test]
fn an_answer_goes_on_while_the_panel_is_closed_and_can_be_stopped(cx: &mut TestAppContext) {
    let test = Test::open(FakeOutside::new([]), cx);
    test.type_in(cx, "Why?");
    test.all.click(cx, "ask-ai-send");
    assert!(test.all.is_there(cx, "ask-ai-thinking"));
    test.all.click(cx, "ask-ai-close");
    assert!(!test.all.is_there(cx, "ask-ai-panel"));
    assert!(test.see(cx, AskAi::is_busy));
    test.all.click(cx, "ask-ai");
    test.all.act(cx, |window, _| {
        assert_eq!(window.find("ask-ai-send").label(), Some("Stop generating"));
        assert!(is_disabled(window, "ask-ai-new"));
    });
    test.all.click(cx, "ask-ai-send");
    test.wait(cx, |chat| !chat.is_busy());
    test.all.click(cx, "ask-ai-new");
    assert!(test.see(cx, AskAi::is_empty));
}

#[gpui_kit::test]
fn a_command_of_a_menu_fills_in_the_panel(cx: &mut TestAppContext) {
    let test = Test::new(FakeOutside::new([]), cx);
    let seed = AskSeed {
        message: "Why does it fail?".into(),
        instruction: None,
        resource: Some(AskResource {
            kind: "Pod".into(),
            name: "web".into(),
            namespace: Some("shop".into()),
        }),
    };
    // The table asks its page, which asks the window.
    cx.update(|cx| {
        let table = test.all.frame.read(cx).table(cx).unwrap();
        let asks = PanelMessage::Run {
            group: String::new(),
            kind: "Pod".into(),
            row: row("shop", "web"),
            command: Command::AskAi(seed),
        };
        table.update(cx, |table, cx| table.send(TableMessage::Panel(asks), cx));
    });
    cx.run_until_parked();
    assert_eq!(test.typed(cx), "Why does it fail?");
    test.all.click(cx, "ask-ai-seen");
    assert!(test.all.is_there(cx, "ask-ai-seen-list"));
    test.all.click(cx, "ask-ai-detach");
    assert!(test.see(cx, |chat| chat.resource().is_none()));
}

#[gpui_kit::test]
fn a_draft_becomes_a_prompt_that_can_be_inserted(cx: &mut TestAppContext) {
    let test = Test::open(FakeOutside::new([]), cx);
    test.type_in(cx, "Check the nodes");
    test.all.click(cx, "ask-ai-save-draft");
    test.all.act(cx, |window, cx| window.input("Nodes", cx));
    test.all.click(cx, "save-prompt");
    assert!(!test.all.is_there(cx, "save-prompt-dialog"));
    test.all.send(cx, W::ShowPrompts);
    test.type_in(cx, " now");
    test.all.act(cx, |window, cx| {
        let mut prompt = window.within(("saved-prompt", 0usize));
        prompt.click("insert", cx);
    });
    assert_eq!(test.typed(cx), "Check the nodes");
    test.all.press(cx, "ctrl-shift-p");
    test.all.act(cx, |window, cx| {
        let mut prompt = window.within(("saved-prompt", 0usize));
        prompt.click("remove", cx);
    });
    assert!(test.see(cx, |chat| chat.prompts().is_empty()));
}

#[gpui_kit::test]
fn a_key_is_typed_without_being_seen_and_saved(cx: &mut TestAppContext) {
    let outside = Arc::new(FakeOutside::default());
    let test = Test::open(outside, cx);
    test.all.click(cx, "ask-ai-configure");
    let provider = provider_label(ProviderKind::OpenAiCompatible);
    let field = format!("{provider}-ApiKey");
    let id = field.clone();
    test.all.act(cx, |window, cx| window.click(id, cx));
    test.all
        .act(cx, |window, cx| window.input("made-up-key", cx));
    test.all.act(cx, |window, _| {
        let key = window.find(field);
        assert_eq!(key.label(), Some("API key"));
        assert_eq!(key.role(), Some(Role::PasswordInput));
        assert!(!key.value().unwrap_or_default().contains("made-up"));
    });
    test.all.press(cx, "ctrl-a");
    test.all.press(cx, "ctrl-c");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert!(!copied.unwrap_or_default().contains("made-up"));

    test.all.click(cx, "check-connection");
    test.wait(cx, |chat| chat.form.as_ref().unwrap().outcome.is_some());
    assert!(test.all.is_there(cx, "ai-outcome"));
    test.all.click(cx, "save-ai-settings");
    test.wait(cx, |chat| chat.form.is_none());
    let saved = test.outside.settings.lock().unwrap().openai.api_key.clone();
    assert!(saved == "made-up-key");
}

#[gpui_kit::test]
fn an_ai_cli_is_started_after_a_question(cx: &mut TestAppContext) {
    let outside = FakeOutside::new([]);
    outside.settings.lock().unwrap().ai_cli_executable = "made-up.exe".into();
    let test = Test::open(outside, cx);
    test.all.click(cx, "ask-ai-settings");
    let scroll = |cx: &mut TestAppContext| {
        test.all.act(cx, |window, cx| {
            let down = point(px(0.0), px(-300.0));
            let down = ScrollDelta::Pixels(down);
            window.scroll("ai-settings-body", down, cx);
        });
    };
    scroll(cx);
    test.all.click(cx, "ai-cli");
    scroll(cx);
    test.all.click(cx, "open-cli");
    assert!(test.outside.take_log().is_empty());
    scroll(cx);
    test.all.click(cx, "launch-cli");
    assert_eq!(test.outside.take_log(), ["launch made-up.exe"]);
}

#[gpui_kit::test]
fn a_prompt_runs_in_the_background(cx: &mut TestAppContext) {
    let test = Test::new(FakeOutside::new([vec![says("Fine.")]]), cx);
    let mut settings = AiSettings::default();
    settings.openai.model_ids = "made-up".into();
    settings.prompt_shortcuts = vec![PromptShortcut {
        label: "Nodes".into(),
        prompt: "Check the nodes".into(),
    }];
    test.all.send(cx, W::BackgroundPrompts(Box::new(settings)));
    test.all.act(cx, |window, cx| {
        assert!(is_disabled(window, "run-prompt"));
        window.input("Check it", cx);
    });
    // The chats of the other tests count too, and only one runs at a time.
    let main = test.all.main.clone();
    let alone = |cx: &mut App| main.update(cx, |main, cx| main.send(W::AiRuns(0), cx));
    test.all.act(cx, |window, cx| {
        alone(cx);
        window.render_frame(cx);
        assert!(!is_disabled(window, "run-prompt"));
        assert!(is_disabled(window, "save-command"), "it has no name");
    });
    let typed = test.all.see(cx, |main| match &main.dialog {
        Some(Dialog::BackgroundPrompts { form, .. }) => form.prompt.clone(),
        _ => panic!("the dialog is open"),
    });
    assert_eq!(typed, "Check it");
    // The button first reads the settings of the user, so this goes around it.
    test.all.act(cx, |_, cx| {
        alone(cx);
        main.update(cx, |main, cx| main.send(W::CanRunPrompt(typed, true), cx));
    });
    test.wait(cx, |chat| !chat.is_busy() && !chat.messages().is_empty());
    assert!(!test.all.is_there(cx, "ask-ai-panel"), "it stays closed");
    assert!(!test.all.is_there(cx, "background-prompt-dialog"));
    assert_eq!(test.outside.take_log(), ["reply"]);
}

#[gpui_kit::test]
fn the_panel_is_resized_at_its_edge(cx: &mut TestAppContext) {
    let test = Test::open(FakeOutside::new([]), cx);
    let bounds = |cx: &mut TestAppContext, id: &'static str| {
        test.all.act(cx, |window, _| window.find(id).bounds())
    };
    let before = bounds(cx, "ask-ai-panel").size.width;
    let from = bounds(cx, "resize-ask-ai").center();
    test.all.act(cx, |window, cx| {
        window.drag(from, point(from.x - px(50.0), from.y), cx);
    });
    let after = bounds(cx, "ask-ai-panel").size.width;
    assert_eq!(after - before, px(50.0));
}
