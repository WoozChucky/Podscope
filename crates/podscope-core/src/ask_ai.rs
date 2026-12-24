//! The Ask AI panel: the conversation about the cluster in front, the turn that
//! is being answered, the draft and the saved prompts.
//!
//! A turn streams a reply, runs the tools the model asked for, gives it the
//! results and goes on until it asks for none. The tools only read from the
//! cluster. A web search leaves this computer, so it waits for the user's yes.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::Result;
use podscope_ai::{self as ai, AiEvent, ChatMode, ToolCall, ToolSpec};
use podscope_settings::{AiSettings, PromptShortcut};
use serde_json::{json, Value};
use tokio::sync::oneshot;

use crate::chat::{self, Conversation, Msg, TurnCtx, MAX_TOOL_ROUNDS};
use crate::k8s::ClusterConn;
use crate::main_window::Ask;
use crate::model::{Context, Model};
use crate::workspace::{AskAiRequest, AskResource};

mod outside;
pub mod settings_form;

pub use outside::{Change, Outside, Real, Request};
use settings_form::{SettingsForm, SettingsMessage};

/// What to give another program so that it can use the tools of Podscope.
pub fn mcp_config() -> String {
    podscope_tools::mcp_server::client_config_json()
}

/// What the panel has to know of the window around it.
#[derive(Clone, Default, PartialEq)]
pub struct Around {
    pub conn: Option<ClusterConn>,
    /// The cluster in front.
    pub context: String,
    pub namespaces: Vec<String>,
    /// The pages the user went to.
    pub nav_history: Vec<String>,
    pub ask: Ask,
}

pub enum AskMessage {
    /// Something around the panel changed.
    Around(Box<Around>),
    /// The saved conversation of the cluster in front.
    Loaded(u64, Conversation),
    Draft(String),
    /// Ask what the draft says.
    Send,
    /// Stop the answer that is being written.
    Stop,
    /// Progress of the turn with this number.
    Turn(u64, TurnMessage),
    /// Whether the web may be searched.
    AnswerSearch(bool),
    NewChat,
    Mode(ChatMode),
    ToggleSeen,
    DetachResource,

    // Saved prompts
    TogglePrompts,
    InsertPrompt(String),
    RemovePrompt(PromptShortcut),
    /// Ask for a name to save the draft under.
    NameDraft,
    TypeName(String),
    SaveDraft,
    DoNotSaveDraft,

    // Settings
    OpenSettings,
    CloseSettings,
    Settings(SettingsMessage),
    SettingsSaved(Result<Box<AiSettings>, String>),
}

pub enum TurnMessage {
    Text(String),
    Replied(Result<Reply, String>),
    /// The question about the web search is answered or no longer asked.
    SearchAnswered,
    ToolDone(Result<Value>),
}

/// What came with the text of a reply.
#[derive(Default)]
pub struct Reply {
    calls: Vec<ToolCall>,
    provider_content: Option<Vec<Value>>,
    cut_off: bool,
}

/// The entry in the list of background processes. It goes with the turn.
struct Run {
    id: u64,
    cancel: Arc<AtomicBool>,
}

impl Run {
    fn new(cluster: &str, prompt: &str, mode: ChatMode) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let id = ai::register_run(cluster, prompt, mode, cancel.clone());
        Self { id, cancel }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        ai::finish_run(self.id);
    }
}

/// A question of the user that is being answered.
struct Turn {
    run: Run,
    about: Arc<TurnCtx>,
    resolved: Arc<ai::Resolved>,
    model: String,
    tools: Arc<[ToolSpec]>,
    /// Whether the user can be asked for a web search.
    may_search: bool,
    rounds: usize,
    /// The tools that the last reply asked for and that have not run yet.
    calls: VecDeque<ToolCall>,
    /// The one that is running.
    call: Option<ToolCall>,
    question: Option<SearchQuestion>,
}

/// A web search that waits for the user's answer.
struct SearchQuestion {
    query: String,
    answer: oneshot::Sender<bool>,
}

pub struct AskAi {
    outside: Arc<dyn Outside>,
    around: Around,
    conversation: Conversation,
    /// Goes up with each conversation that is shown.
    session: u64,
    is_loading: bool,
    /// What to do once the conversation is there: ask, with or without web
    /// search.
    asks_when_loaded: Option<bool>,
    /// The text of the reply so far.
    streamed: String,
    turn: Option<Turn>,
    draft: String,
    resource: Option<AskResource>,
    /// What a command of the menu tells the model besides the question.
    instruction: Option<String>,
    settings: AiSettings,
    pub shows_seen: bool,
    pub shows_prompts: bool,
    /// The name to save the draft under, while it is being typed.
    pub naming: Option<String>,
    pub form: Option<SettingsForm>,
    last_seed: u64,
    last_background: u64,
    last_prompts: u64,
}

const LOAD: &str = "load conversation";
const REPLY: &str = "reply";
const TOOL: &str = "tool";

type Cx = Context<AskAi>;
use AskMessage as M;

impl AskAi {
    pub fn new(outside: Arc<dyn Outside>, around: Around) -> Self {
        Self {
            settings: outside.load_settings(),
            outside,
            around,
            conversation: Conversation::default(),
            session: 0,
            is_loading: false,
            asks_when_loaded: None,
            streamed: String::new(),
            turn: None,
            draft: String::new(),
            resource: None,
            instruction: None,
            shows_seen: false,
            shows_prompts: false,
            naming: None,
            form: None,
            last_seed: 0,
            last_background: 0,
            last_prompts: 0,
        }
    }

    // ------------------------------------------------------- to draw it ---

    pub fn is_open(&self) -> bool {
        self.around.ask.is_open
    }

    pub fn is_connected(&self) -> bool {
        self.around.conn.is_some()
    }

    /// Whether an answer is being written.
    pub fn is_busy(&self) -> bool {
        self.turn.is_some()
    }

    pub fn is_configured(&self) -> bool {
        ai::is_configured(&self.settings)
    }

    /// Whether there is nothing to see yet but what to do here.
    pub fn is_empty(&self) -> bool {
        self.messages().is_empty() && !self.is_busy() && !self.is_loading
    }

    pub fn messages(&self) -> &[Msg] {
        &self.conversation.0
    }

    /// The reply so far.
    pub fn streamed(&self) -> &str {
        &self.streamed
    }

    /// Changes when there is something new at the end of the conversation.
    pub fn newest(&self) -> (u64, bool, usize, usize) {
        let messages = self.messages().len();
        (self.session, self.is_busy(), messages, self.streamed.len())
    }

    pub fn mode(&self) -> ChatMode {
        self.settings.chat_mode
    }

    pub fn draft(&self) -> &str {
        &self.draft
    }

    pub fn resource(&self) -> Option<&AskResource> {
        self.resource.as_ref()
    }

    /// The saved prompts.
    pub fn prompts(&self) -> &[PromptShortcut] {
        &self.settings.prompt_shortcuts
    }

    /// What the AI can see, by name.
    pub fn seen(&self) -> [(&'static str, String); 4] {
        let around = &self.around;
        [
            ("Cluster", around.context.clone()),
            ("Namespaces", chat::seen_namespaces(&around.namespaces)),
            ("Resource", chat::seen_resource(self.resource.as_ref())),
            ("Recent pages", chat::seen_pages(&around.nav_history)),
        ]
    }

    /// The query of the web search that the user has to allow.
    pub fn search_question(&self) -> Option<&str> {
        let question = self.turn.as_ref()?.question.as_ref()?;
        Some(&question.query)
    }

    pub fn can_send_or_stop(&self) -> bool {
        chat::send_enabled(self.is_connected(), &self.draft, self.is_busy())
    }

    pub fn can_name_draft(&self) -> bool {
        !self.draft.trim().is_empty() && !self.is_busy()
    }

    pub fn can_save_draft(&self) -> bool {
        let name = self.naming.as_deref().unwrap_or_default();
        chat::can_save_prompt(name, &self.draft)
    }

    // ------------------------------------------------- the conversation ---

    fn load(&mut self, cx: &mut Cx) {
        self.conversation = Conversation::default();
        self.asks_when_loaded = None;
        self.is_loading = !self.around.context.is_empty();
        if !self.is_loading {
            cx.stop(LOAD);
            return;
        }
        let (outside, context) = (self.outside.clone(), self.around.context.clone());
        let session = self.session;
        cx.start(LOAD, move |out| async move {
            let load = move || outside.load_conversation(&context);
            let conversation = tokio::task::spawn_blocking(load).await;
            out.send(M::Loaded(session, conversation.unwrap_or_default()));
        });
    }

    /// Ends the turn at once. Nothing of it can come any more.
    fn end_session(&mut self, cx: &mut Cx) {
        self.session += 1;
        self.turn = None;
        self.streamed.clear();
        cx.stop(REPLY);
        cx.stop(TOOL);
    }

    fn save_conversation(&self, cx: &mut Cx) {
        let (outside, wire) = (self.outside.clone(), self.conversation.1.clone());
        let context = self.around.context.clone();
        cx.save(move || outside.save_conversation(&context, &wire));
    }

    fn look_around(&mut self, around: Around, cx: &mut Cx) {
        if around.context != self.around.context {
            if self.is_busy() {
                let wire = std::mem::take(&mut self.conversation.1);
                self.conversation.1 = chat::interrupted_history(wire, &self.streamed);
                self.save_conversation(cx);
            }
            self.end_session(cx);
            self.draft.clear();
            self.resource = None;
            self.instruction = None;
            self.around = around;
            self.load(cx);
        } else {
            self.around = around;
        }
        self.take_requests(cx);
    }

    /// Does what the rest of the window asked for since the last time.
    fn take_requests(&mut self, cx: &mut Cx) {
        let ask = self.around.ask.clone();
        if let Some(seed) = ask.seed.filter(|seed| seed.id > self.last_seed) {
            self.last_seed = seed.id;
            let attached = self.resource.take();
            self.fill_in(seed);
            self.resource = self.resource.take().or(attached);
        }
        if ask.show_prompts > self.last_prompts {
            self.last_prompts = ask.show_prompts;
            self.shows_prompts = true;
        }
        let background = ask.background;
        if let Some(request) = background.filter(|request| request.id > self.last_background) {
            self.last_background = request.id;
            self.fill_in(request);
            // Nobody may be there to allow a web search.
            self.ask(false, cx);
        }
    }

    fn fill_in(&mut self, request: AskAiRequest) {
        self.draft = request.message;
        self.resource = request.resource;
        self.instruction = request.instruction;
    }

    // --------------------------------------------------------- the turn ---

    /// Asks what the draft says.
    fn ask(&mut self, may_search: bool, cx: &mut Cx) {
        let text = self.draft.trim().to_string();
        if text.is_empty() || self.is_busy() {
            return;
        }
        let Some(conn) = self.around.conn.clone() else {
            return;
        };
        if self.is_loading {
            self.asks_when_loaded = Some(may_search);
            return;
        }
        self.draft.clear();
        let instruction = self.instruction.take();
        chat::record_user_message(&mut self.conversation, &text, instruction.as_deref());
        let resolved = ai::resolve(&self.settings);
        let Some(model) = resolved.models.first().cloned() else {
            self.conversation.0.push(chat::no_provider_error());
            return;
        };
        let resource = self.resource.clone();
        let mode = self.settings.chat_mode;
        self.turn = Some(Turn {
            run: Run::new(&self.around.context, &text, mode),
            about: Arc::new(TurnCtx {
                client: conn.client,
                discovery: conn.discovery,
                integration_versions: conn.integration_versions,
                settings: self.settings.clone(),
                cluster_id: self.around.context.clone(),
                namespaces: self.around.namespaces.clone(),
                nav_history: self.around.nav_history.clone(),
                resource: resource.map(|r| (r.kind, r.name, r.namespace)),
            }),
            resolved: Arc::new(resolved),
            model,
            tools: chat::chat_tools(mode, may_search).into(),
            may_search,
            rounds: 0,
            calls: VecDeque::new(),
            call: None,
            question: None,
        });
        self.next_reply(cx);
    }

    /// Asks the model for its next reply.
    fn next_reply(&mut self, cx: &mut Cx) {
        let Some(turn) = &mut self.turn else {
            return;
        };
        if turn.run.is_cancelled() {
            return self.finish_turn(cx);
        }
        turn.rounds += 1;
        if turn.rounds > MAX_TOOL_ROUNDS {
            self.conversation.0.push(chat::tool_rounds_error());
            return self.finish_turn(cx);
        }
        let wire = self.conversation.1.clone();
        let request = Request {
            messages: turn.about.request_messages(&turn.resolved, wire),
            resolved: turn.resolved.clone(),
            model: turn.model.clone(),
            tools: turn.tools.clone(),
            cancel: turn.run.cancel.clone(),
        };
        let (id, outside) = (turn.run.id, self.outside.clone());
        cx.start(REPLY, move |out| async move {
            let mut calls = Vec::new();
            let mut reply = Reply::default();
            let mut on_event = |event| match event {
                AiEvent::Text(text) => {
                    out.send(M::Turn(id, TurnMessage::Text(text)));
                }
                AiEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                } => chat::add_tool_call_delta(&mut calls, index, id, name, &arguments),
                AiEvent::Content(blocks) => reply.provider_content = Some(blocks),
                AiEvent::CutOff => reply.cut_off = true,
                AiEvent::Done => {}
            };
            let result = outside.reply(&request, &mut on_event).await;
            reply.calls = chat::finished_tool_calls(&calls, reply.cut_off);
            let result = result.map(|()| reply).map_err(|e| format!("{e:#}"));
            out.send(M::Turn(id, TurnMessage::Replied(result)));
        });
    }

    fn replied(&mut self, reply: Result<Reply, String>, cx: &mut Cx) {
        let text = std::mem::take(&mut self.streamed);
        let reply = match reply {
            Ok(reply) => reply,
            Err(text) => {
                self.conversation.0.push(Msg::Error { text });
                return self.finish_turn(cx);
            }
        };
        chat::record_reply(
            &mut self.conversation,
            text,
            &reply.calls,
            reply.provider_content,
            reply.cut_off,
        );
        if reply.calls.is_empty() {
            return self.finish_turn(cx);
        }
        if let Some(turn) = &mut self.turn {
            turn.calls = reply.calls.into();
        }
        self.next_tool(cx);
    }

    /// Runs the next tool that the model asked for, or gives it the results.
    fn next_tool(&mut self, cx: &mut Cx) {
        while let Some(turn) = &mut self.turn {
            if turn.run.is_cancelled() {
                return self.finish_turn(cx);
            }
            let Some(call) = turn.calls.pop_front() else {
                return self.next_reply(cx);
            };
            let args = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
            if call.name != "internet_search" {
                return turn.read(call, args, &self.outside, cx);
            }
            match chat::internet_search_query(&args, turn.may_search).map(str::to_string) {
                Ok(query) => return turn.ask_to_search(call, query, args, &self.outside, cx),
                Err(e) => chat::record_tool_result(&mut self.conversation, &call, Err(e)),
            }
        }
    }

    fn tool_done(&mut self, result: Result<Value>, cx: &mut Cx) {
        let call = self.turn.as_mut().and_then(|turn| turn.call.take());
        if let Some(call) = call {
            chat::record_tool_result(&mut self.conversation, &call, result);
            self.next_tool(cx);
        }
    }

    fn finish_turn(&mut self, cx: &mut Cx) {
        chat::answer_open_calls(&mut self.conversation.1);
        self.save_conversation(cx);
        self.turn = None;
    }

    fn turn_message(&mut self, id: u64, message: TurnMessage, cx: &mut Cx) {
        // Something of a turn that has ended can still be on its way.
        let Some(turn) = self.turn.as_mut().filter(|turn| turn.run.id == id) else {
            return;
        };
        match message {
            TurnMessage::Text(text) => self.streamed.push_str(&text),
            TurnMessage::Replied(reply) => self.replied(reply, cx),
            TurnMessage::SearchAnswered => turn.question = None,
            TurnMessage::ToolDone(result) => self.tool_done(result, cx),
        }
    }

    // -------------------------------------------- prompts and settings ---

    /// Changes the settings here and where they are saved.
    fn change_settings(&mut self, change: impl Fn(&mut AiSettings) + 'static, cx: &mut Cx) {
        change(&mut self.settings);
        let outside = self.outside.clone();
        cx.save(move || outside.change_settings(Box::new(change)));
    }

    fn save_draft(&mut self, cx: &mut Cx) {
        if !self.can_save_draft() {
            return;
        }
        let name = self.naming.take().unwrap_or_default().trim().to_string();
        let prompt = self.draft.trim().to_string();
        let add = move |settings: &mut AiSettings| {
            let shortcuts = &mut settings.prompt_shortcuts;
            chat::add_prompt_shortcut(shortcuts, name.clone(), prompt.clone());
        };
        self.change_settings(add, cx);
    }

    fn settings_saved(&mut self, saved: Result<Box<AiSettings>, String>, cx: &mut Cx) {
        match saved {
            Ok(settings) => {
                self.settings = *settings;
                self.close_settings(cx);
            }
            Err(text) => {
                if let Some(form) = &mut self.form {
                    form.outcome = Some((false, text));
                }
            }
        }
    }

    fn close_settings(&mut self, cx: &mut Cx) {
        self.form = None;
        SettingsForm::stop(cx);
    }
}

impl Turn {
    /// Runs a tool that reads from the cluster. Those need no yes.
    fn read(&mut self, call: ToolCall, args: Value, outside: &Arc<dyn Outside>, cx: &mut Cx) {
        let (id, about, outside) = (self.run.id, self.about.clone(), outside.clone());
        let tool = call.name.clone();
        self.call = Some(call);
        cx.start(TOOL, move |out| async move {
            let result = outside.read(&about, &tool, &args).await;
            out.send(M::Turn(id, TurnMessage::ToolDone(result)));
        });
    }

    /// Asks the user whether to search the web, and searches after a yes.
    fn ask_to_search(
        &mut self,
        call: ToolCall,
        query: String,
        args: Value,
        outside: &Arc<dyn Outside>,
        cx: &mut Cx,
    ) {
        let (answer, answered) = oneshot::channel();
        self.question = Some(SearchQuestion { query, answer });
        self.call = Some(call);
        let (id, cancel, outside) = (self.run.id, self.run.cancel.clone(), outside.clone());
        cx.start(TOOL, move |out| async move {
            let approved = chat::wait_for_search_answer(answered, &cancel).await;
            out.send(M::Turn(id, TurnMessage::SearchAnswered));
            let result = chat::answered_internet_search(outside.search(&args), approved).await;
            out.send(M::Turn(id, TurnMessage::ToolDone(result)));
        });
    }
}

impl Model for AskAi {
    type Message = AskMessage;
    type Request = ();

    fn start(&mut self, cx: &mut Cx) {
        self.load(cx);
        self.take_requests(cx);
    }

    fn update(&mut self, message: AskMessage, cx: &mut Cx) {
        match message {
            M::Around(around) => self.look_around(*around, cx),
            M::Loaded(session, conversation) => {
                if session != self.session || !self.is_loading {
                    return;
                }
                self.conversation = conversation;
                self.is_loading = false;
                if let Some(may_search) = self.asks_when_loaded.take() {
                    self.ask(may_search, cx);
                }
            }
            M::Draft(text) => self.draft = text,
            M::Send => self.ask(self.is_open(), cx),
            M::Stop => {
                if let Some(turn) = &self.turn {
                    turn.run.cancel.store(true, Ordering::Relaxed);
                }
            }
            M::Turn(id, message) => self.turn_message(id, message, cx),
            M::AnswerSearch(approved) => {
                let turn = self.turn.as_mut();
                if let Some(question) = turn.and_then(|turn| turn.question.take()) {
                    let _ = question.answer.send(approved);
                }
            }
            M::NewChat => {
                self.end_session(cx);
                self.conversation = Conversation::default();
                (self.is_loading, self.asks_when_loaded) = (false, None);
                self.save_conversation(cx);
            }
            M::Mode(mode) => self.change_settings(move |s| s.chat_mode = mode, cx),
            M::ToggleSeen => self.shows_seen = !self.shows_seen,
            M::DetachResource => self.resource = None,

            M::TogglePrompts => self.shows_prompts = !self.shows_prompts,
            M::InsertPrompt(prompt) => {
                self.draft = prompt;
                self.shows_prompts = false;
            }
            M::RemovePrompt(prompt) => {
                let remove = move |settings: &mut AiSettings| {
                    let shortcuts = &mut settings.prompt_shortcuts;
                    chat::remove_prompt_shortcut(shortcuts, &prompt.label, &prompt.prompt);
                };
                self.change_settings(remove, cx);
            }
            M::NameDraft => {
                if !self.draft.trim().is_empty() {
                    self.naming = Some(String::new());
                    self.shows_prompts = false;
                }
            }
            M::TypeName(name) => {
                if let Some(naming) = &mut self.naming {
                    *naming = name;
                }
            }
            M::SaveDraft => self.save_draft(cx),
            M::DoNotSaveDraft => self.naming = None,

            M::OpenSettings => {
                // One that is open keeps what was typed.
                if self.form.is_none() {
                    self.form = Some(SettingsForm::new(self.settings.clone()));
                }
            }
            M::CloseSettings => self.close_settings(cx),
            M::Settings(message) => {
                if let Some(form) = &mut self.form {
                    form.update(message, &self.outside, cx);
                }
            }
            M::SettingsSaved(saved) => self.settings_saved(saved, cx),
        }
    }
}

#[cfg(test)]
mod tests;
