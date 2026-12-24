use std::time::{Duration, Instant};

use podscope_ai::{ProviderKind, Role, WireMessage};

use super::settings_form::{Field, FieldView};
use super::*;
use crate::model::{Inbox, Runner};
use crate::test_support::{calls, conn, says, FakeOutside};
use SettingsMessage as S;

/// The panel with its work, but without a window.
struct Test {
    model: AskAi,
    runner: Runner<AskMessage>,
    inbox: Inbox<AskMessage>,
    outside: Arc<FakeOutside>,
}

fn around(context: &str) -> Around {
    let mut around = Around {
        conn: Some(conn()),
        context: context.into(),
        ..Around::default()
    };
    around.ask.is_open = true;
    around
}

fn request(id: u64, message: &str) -> Option<AskAiRequest> {
    Some(AskAiRequest {
        id,
        message: message.into(),
        instruction: None,
        resource: None,
    })
}

impl Test {
    fn new(replies: impl IntoIterator<Item = Vec<AiEvent>>) -> Self {
        Self::with(FakeOutside::new(replies), around("dev"))
    }

    fn with(outside: Arc<FakeOutside>, around: Around) -> Self {
        let mut model = AskAi::new(outside.clone(), around);
        let (mut runner, inbox) = Runner::new();
        runner.start(&mut model);
        let mut test = Self {
            model,
            runner,
            inbox,
            outside,
        };
        test.wait(|model| !model.is_loading);
        test
    }

    fn send(&mut self, message: AskMessage) {
        self.runner.step(&mut self.model, [message]);
    }

    /// Takes what the work sends until `is_so`.
    fn wait(&mut self, is_so: impl Fn(&AskAi) -> bool) {
        let start = Instant::now();
        while !is_so(&self.model) {
            assert!(start.elapsed() < Duration::from_secs(10), "it never came");
            let batch = futures::executor::block_on(self.inbox.next_batch()).unwrap();
            self.runner.step(&mut self.model, batch);
        }
    }

    fn ask(&mut self, text: &str) {
        self.send(M::Draft(text.into()));
        self.send(M::Send);
    }

    fn agent(&mut self) {
        self.send(M::Mode(ChatMode::Agent));
    }

    /// The conversation in short.
    fn shown(&self) -> Vec<String> {
        let line = |message: &Msg| match message {
            Msg::User { text } => format!("user: {text}"),
            Msg::Assistant { text } => format!("ai: {text}"),
            Msg::ToolCall { name, .. } => chat::call_title(name),
            Msg::ToolResult { name, ok, .. } => chat::result_title(name, *ok),
            Msg::Error { text } => format!("error: {text}"),
        };
        self.model.messages().iter().map(line).collect()
    }

    fn saved(&self, context: &str) -> Vec<WireMessage> {
        let saved = self.outside.conversations.lock().unwrap();
        saved.get(context).cloned().unwrap_or_default()
    }
}

fn search() -> Vec<AiEvent> {
    vec![calls(0, "internet_search", json!({"query": "kubernetes"}))]
}

#[test]
fn a_question_is_answered_with_the_results_of_tools() {
    let mut test = Test::new([
        vec![
            says("Let me "),
            says("look."),
            calls(0, "list_resources", json!({"kind": "pods"})),
            calls(1, "get_events", json!({})),
        ],
        vec![says("All fine.")],
    ]);
    test.ask("  how is it? ");
    assert!(test.model.is_busy() && test.model.draft().is_empty());
    test.wait(|model| !model.is_busy());
    assert_eq!(
        test.shown(),
        [
            "user: how is it?",
            "ai: Let me look.",
            "⚙ list_resources",
            "⚙ get_events",
            "✓ list_resources",
            "✓ get_events",
            "ai: All fine."
        ]
    );
    assert_eq!(
        test.outside.take_log(),
        [
            "reply",
            "read list_resources {\"kind\":\"pods\"}",
            "read get_events {}",
            "reply"
        ],
        "reading from the cluster asks for no permission"
    );
    assert_eq!(test.saved("dev").len(), 5);
}

#[test]
fn the_web_is_searched_only_after_a_yes() {
    for (approved, mark) in [(true, "✓"), (false, "✗")] {
        let mut test = Test::new([search(), vec![says("Done.")]]);
        test.agent();
        test.ask("look it up");
        test.wait(|model| model.search_question().is_some());
        assert_eq!(test.model.search_question(), Some("kubernetes"));
        // It waits, however long the user takes.
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(test.outside.take_log(), ["reply"]);

        test.send(M::AnswerSearch(approved));
        assert_eq!(test.model.search_question(), None);
        // A second click says nothing about the next search.
        test.send(M::AnswerSearch(true));
        test.wait(|model| !model.is_busy());
        let search = "search {\"query\":\"kubernetes\"}";
        let expected: &[&str] = match approved {
            true => &[search, "reply"],
            false => &["reply"],
        };
        assert_eq!(test.outside.take_log(), expected);
        assert_eq!(test.shown()[2], format!("{mark} internet_search"));
    }
}

#[test]
fn every_search_asks_again() {
    let mut test = Test::new([search(), search(), vec![says("Done.")]]);
    test.agent();
    test.ask("look it up");
    test.wait(|model| model.search_question().is_some());
    test.send(M::AnswerSearch(true));
    test.wait(|model| model.search_question().is_some());
    let log = test.outside.take_log();
    assert_eq!(log, ["reply", "search {\"query\":\"kubernetes\"}", "reply"]);
    test.send(M::AnswerSearch(false));
    test.wait(|model| !model.is_busy());
    assert_eq!(test.outside.take_log(), ["reply"]);
}

#[test]
fn a_run_in_the_background_cannot_search_the_web() {
    let mut test = Test::new([search(), vec![says("Done.")]]);
    test.agent();
    let mut closed = around("dev");
    closed.ask.is_open = false;
    closed.ask.background = request(1, "check");
    test.send(M::Around(Box::new(closed.clone())));
    assert!(test.model.is_busy());
    test.wait(|model| !model.is_busy());
    assert_eq!(test.outside.take_log(), ["reply", "reply"]);
    assert_eq!(test.shown()[2], "✗ internet_search");
    // The same request does not run twice.
    test.send(M::Around(Box::new(closed)));
    assert!(!test.model.is_busy());
}

#[test]
fn only_agents_in_the_open_panel_are_offered_the_web_search() {
    let offers = |mode, may_search| {
        let tools = chat::chat_tools(mode, may_search);
        tools.iter().any(|tool| tool.name == "internet_search")
    };
    assert!(offers(ChatMode::Agent, true));
    assert!(!offers(ChatMode::Agent, false));
    assert!(!offers(ChatMode::Ask, true));
}

#[test]
fn stopping_a_search_question_is_a_no() {
    let mut test = Test::new([search()]);
    test.agent();
    test.ask("look it up");
    test.wait(|model| model.search_question().is_some());
    test.send(M::Stop);
    test.wait(|model| !model.is_busy());
    assert_eq!(test.outside.take_log(), ["reply"]);
    assert_eq!(test.model.search_question(), None);
}

#[test]
fn a_run_is_listed_and_can_be_stopped_from_there() {
    let around = around("a-run-is-listed");
    let mut test = Test::with(FakeOutside::new([]), around);
    test.ask("why?");
    let mine = || {
        let mut runs = ai::list_runs().into_iter();
        runs.find(|run| run.cluster == "a-run-is-listed")
    };
    ai::cancel_run(mine().unwrap().id);
    test.wait(|model| !model.is_busy());
    assert!(mine().is_none());
    assert_eq!(test.shown(), ["user: why?"]);
}

#[test]
fn another_cluster_has_its_own_conversation() {
    let outside = FakeOutside::new([vec![calls(0, "get_events", json!({}))]]);
    let old = vec![WireMessage::user("old"), WireMessage::assistant("answer")];
    let mut conversations = outside.conversations.lock().unwrap();
    conversations.insert("prod".into(), old);
    drop(conversations);
    let mut test = Test::with(outside, around("dev"));
    test.ask("why?");
    // The second reply never comes.
    test.wait(|model| model.messages().len() == 3);
    test.model.streamed = "So far".into();
    test.send(M::Draft("next".into()));
    let session = test.model.session;
    let run = test.model.turn.as_ref().unwrap().run.id;

    test.send(M::Around(Box::new(around("prod"))));
    assert!(!test.model.is_busy() && test.model.draft().is_empty());
    assert_eq!(test.saved("dev").last().unwrap().content, "So far");
    // What was still on its way belongs to the other cluster.
    test.send(M::Turn(run, TurnMessage::Text("late".into())));
    test.send(M::Loaded(session, Conversation::default()));
    assert!(test.model.streamed().is_empty() && test.model.is_loading);
    test.wait(|model| !model.is_loading);
    assert_eq!(test.shown(), ["user: old", "ai: answer"]);
}

#[test]
fn a_question_waits_for_the_saved_conversation() {
    let outside = FakeOutside::new([vec![says("Fine.")]]);
    let old = vec![WireMessage::user("old"), WireMessage::assistant("answer")];
    outside
        .conversations
        .lock()
        .unwrap()
        .insert("dev".into(), old);
    // A prompt for the background is what opens the panel for the first time.
    let mut around = around("dev");
    around.ask.background = request(1, "check");
    let mut test = Test::with(outside, around);
    test.wait(|model| !model.is_busy());
    let expected = ["user: old", "ai: answer", "user: check", "ai: Fine."];
    assert_eq!(test.shown(), expected);
    assert_eq!(test.saved("dev").len(), 4);
}

#[test]
fn a_command_of_a_menu_is_filled_in_once() {
    let mut test = Test::new([]);
    let mut asked = around("dev");
    let resource = AskResource {
        kind: "Pod".into(),
        name: "web".into(),
        namespace: None,
    };
    asked.ask.seed = Some(AskAiRequest {
        id: 1,
        message: "How is it?".into(),
        instruction: Some("look closely".into()),
        resource: Some(resource),
    });
    test.send(M::Around(Box::new(asked.clone())));
    assert_eq!(test.model.draft(), "How is it?");
    assert_eq!(test.model.seen()[2].1, "Pod \"web\" (cluster-scoped)");
    test.send(M::Draft("changed".into()));
    test.send(M::Around(Box::new(asked)));
    assert_eq!(test.model.draft(), "changed");
    test.send(M::Send);
    let wire = &test.model.conversation.1;
    assert_eq!(
        (wire[1].role, &*wire[1].content),
        (Role::System, "look closely")
    );
    assert!(test.model.resource().is_some(), "it stays attached");
    test.send(M::DetachResource);
    assert!(test.model.resource().is_none());
}

#[test]
fn nothing_is_asked_without_a_cluster_a_model_or_a_text() {
    let mut test = Test::new([]);
    test.ask("  ");
    let mut alone = around("dev");
    alone.conn = None;
    test.send(M::Around(Box::new(alone)));
    test.ask("why?");
    assert_eq!(test.model.draft(), "why?");
    assert!(!test.model.can_send_or_stop());
    assert!(test.model.is_empty() && test.outside.take_log().is_empty());
}

#[test]
fn a_turn_ends_after_too_many_rounds() {
    let events = || vec![calls(0, "get_events", json!({}))];
    let mut test = Test::new((0..=MAX_TOOL_ROUNDS).map(|_| events()));
    test.ask("why?");
    test.wait(|model| !model.is_busy());
    let last = test.shown().pop().unwrap();
    assert_eq!(last, "error: Stopped after 24 tool rounds.");
}

#[test]
fn a_new_chat_is_empty_also_after_a_restart() {
    let mut test = Test::new([vec![says("Fine.")]]);
    test.ask("why?");
    test.wait(|model| !model.is_busy());
    test.send(M::NewChat);
    assert!(test.model.is_empty() && test.saved("dev").is_empty());
}

#[test]
fn drafts_are_saved_inserted_and_removed_as_prompts() {
    let mut test = Test::new([]);
    test.send(M::NameDraft);
    assert!(test.model.naming.is_none(), "there is no draft");
    test.send(M::Draft(" check it ".into()));
    test.send(M::NameDraft);
    test.send(M::SaveDraft);
    assert!(test.model.naming.is_some(), "it has no name yet");
    test.send(M::TypeName(" Check ".into()));
    test.send(M::SaveDraft);
    let prompt = PromptShortcut {
        label: "Check".into(),
        prompt: "check it".into(),
    };
    assert_eq!(test.model.prompts(), std::slice::from_ref(&prompt));
    let saved = test.outside.load_settings().prompt_shortcuts;
    assert_eq!(saved, std::slice::from_ref(&prompt));

    test.send(M::TogglePrompts);
    test.send(M::InsertPrompt(prompt.prompt.clone()));
    assert_eq!(test.model.draft(), "check it");
    assert!(!test.model.shows_prompts);
    test.send(M::RemovePrompt(prompt));
    assert!(test.outside.load_settings().prompt_shortcuts.is_empty());
}

#[test]
fn settings_count_once_they_are_saved() {
    let mut test = Test::new([]);
    test.send(M::OpenSettings);
    let fill_in = |field, text: &str| M::Settings(S::Type(field, text.into()));
    test.send(M::Settings(S::Provider(ProviderKind::Anthropic)));
    test.send(fill_in(Field::ApiKey, "made-up-key"));
    test.send(fill_in(Field::MaxOutputTokens, "many"));
    let form = test.model.form.as_ref().unwrap();
    assert_eq!(form.fields().len(), 2);
    assert_eq!(form.advanced_fields()[1].value, "");
    test.send(M::CloseSettings);
    assert!(test.outside.load_settings().anthropic.api_key.is_empty());

    test.send(M::OpenSettings);
    let form = test.model.form.as_ref().unwrap();
    assert_eq!(form.provider(), ProviderKind::OpenAiCompatible);
    test.send(fill_in(Field::ApiKey, "made-up-key"));
    test.send(M::Settings(S::Save));
    test.wait(|model| model.form.is_none());
    assert_eq!(test.model.settings.openai.api_key, "made-up-key");
    assert!(test.model.settings.anthropic.api_key.is_empty());
}

#[test]
fn only_the_key_is_kept_from_sight() {
    let mut form = SettingsForm::new(AiSettings::default());
    for provider in chat::PROVIDERS {
        let outside: Arc<dyn Outside> = FakeOutside::new([]);
        form.update(S::Provider(provider), &outside, &mut Context::default());
        let fields = form.fields().into_iter().chain(form.advanced_fields());
        let secret = fields.filter(FieldView::is_secret).map(|view| view.field);
        assert_eq!(secret.collect::<Vec<_>>(), [Field::ApiKey]);
    }
}

#[test]
fn a_check_is_for_the_fields_as_they_were() {
    let mut test = Test::new([]);
    test.send(M::OpenSettings);
    test.send(M::Settings(S::Check));
    test.wait(|model| model.form.as_ref().unwrap().outcome.is_some());
    test.send(M::Settings(S::Type(
        Field::BaseUrl,
        "http://localhost".into(),
    )));
    assert!(test.model.form.as_ref().unwrap().outcome.is_none());
    // The dialog that asked is gone.
    test.send(M::Settings(S::Checked(true, "late".into())));
    assert!(test.model.form.as_ref().unwrap().outcome.is_none());
}

#[test]
fn an_ai_cli_starts_only_after_the_question() {
    let mut test = Test::new([]);
    test.send(M::OpenSettings);
    test.send(M::Settings(S::AskToLaunch));
    test.send(M::Settings(S::Launch));
    let name = |name: &str| M::Settings(S::Type(Field::CliExecutable, name.into()));
    test.send(name("one.exe"));
    test.send(M::Settings(S::Launch));
    test.send(M::Settings(S::AskToLaunch));
    // The yes would be for another program.
    test.send(name("two.exe"));
    test.send(M::Settings(S::Launch));
    assert!(test.outside.take_log().is_empty());
    test.send(M::Settings(S::AskToLaunch));
    let form = test.model.form.as_ref().unwrap();
    assert_eq!(
        form.launch_question(),
        "Launch two.exe in Windows Terminal?"
    );
    test.send(M::Settings(S::Launch));
    assert_eq!(test.outside.take_log(), ["launch two.exe"]);
    test.wait(|model| model.form.as_ref().unwrap().launched.is_some());
}
