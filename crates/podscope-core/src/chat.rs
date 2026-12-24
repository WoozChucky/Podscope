//! The Ask AI conversation: messages, prompts and what is attached to them.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{anyhow, Result};
use podscope_ai::ai_prompts::{self, ChatContext, ResourceRef};
use podscope_ai::{self as ai, ChatMode, ProviderKind, Role, ToolCall, WireMessage};
use podscope_settings::{self as settings, AiSettings, PromptShortcut};
use serde_json::{json, Value};

use crate::workspace::AskResource;

// ------------------------------------------------------------- conversation ---

/// One displayed conversation entry. The wire history (with tool-call ids)
/// is kept alongside; this is the render view of it.
#[derive(Clone, PartialEq)]
pub enum Msg {
    User {
        text: String,
    },
    Assistant {
        text: String,
    },
    ToolCall {
        name: String,
        args: String,
    },
    ToolResult {
        name: String,
        ok: bool,
        detail: String,
    },
    Error {
        text: String,
    },
}

/// What is shown, and the history that goes back to the model.
pub type Conversation = (Vec<Msg>, Vec<WireMessage>);

/// Conversations live in `%APPDATA%\podscope\ai\{context}.json`.
fn conv_path(context: &str) -> std::path::PathBuf {
    let mut p = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    p.push("podscope");
    p.push("ai");
    let safe: String = context
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    p.push(format!("{safe}.json"));
    p
}

fn wire_to_json(w: &WireMessage) -> Value {
    json!({
        "role": w.role.as_str(),
        "content": w.content,
        "tool_calls": w.tool_calls.iter().map(|c| json!({
            "id": c.id, "name": c.name, "arguments": c.arguments,
        })).collect::<Vec<_>>(),
        "tool_call_id": w.tool_call_id,
    })
}

fn wire_from_json(v: &Value) -> Option<WireMessage> {
    let role = match v.get("role")?.as_str()? {
        "system" => Role::System,
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "tool" => Role::Tool,
        _ => return None,
    };
    let tool_calls = v
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|c| {
                    Some(ToolCall {
                        id: c.get("id")?.as_str()?.to_string(),
                        name: c.get("name")?.as_str()?.to_string(),
                        arguments: c.get("arguments")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(WireMessage {
        role,
        content: v.get("content")?.as_str()?.to_string(),
        tool_calls,
        tool_call_id: v
            .get("tool_call_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        provider_content: None,
    })
}

/// The render view of a wire history. System messages (directives and the
/// seeded command instructions) stay invisible.
pub(crate) fn msgs_from_wire(wire: &[WireMessage]) -> Vec<Msg> {
    let mut names: std::collections::HashMap<&str, &str> = Default::default();
    for w in wire {
        for c in &w.tool_calls {
            names.insert(c.id.as_str(), c.name.as_str());
        }
    }
    let mut out = Vec::new();
    for w in wire {
        match w.role {
            Role::User => out.push(Msg::User {
                text: w.content.clone(),
            }),
            Role::Assistant => {
                if !w.content.is_empty() {
                    out.push(Msg::Assistant {
                        text: w.content.clone(),
                    });
                }
                for c in &w.tool_calls {
                    out.push(Msg::ToolCall {
                        name: c.name.clone(),
                        args: c.arguments.clone(),
                    });
                }
            }
            Role::Tool => {
                let id = w.tool_call_id.as_deref().unwrap_or("");
                out.push(Msg::ToolResult {
                    name: names.get(id).copied().unwrap_or("tool").to_string(),
                    ok: !w.content.starts_with("Error:"),
                    detail: w.content.clone(),
                });
            }
            Role::System => {}
        }
    }
    out
}

/// Load the persisted conversation for a context (empty when none yet).
pub fn load_conversation(context: &str) -> Conversation {
    let Ok(text) = std::fs::read_to_string(conv_path(context)) else {
        return (Vec::new(), Vec::new());
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return (Vec::new(), Vec::new());
    };
    let Some(arr) = v.get("wire").and_then(Value::as_array) else {
        return (Vec::new(), Vec::new());
    };
    let wire: Vec<WireMessage> = arr.iter().filter_map(wire_from_json).collect();
    let msgs = msgs_from_wire(&wire);
    (msgs, wire)
}

/// Persist the conversation of a context.
pub fn save_conversation(context: &str, wire: &[WireMessage]) {
    let path = conv_path(context);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let v = json!({
        "wire": wire.iter().map(wire_to_json).collect::<Vec<_>>(),
    });
    let _ = std::fs::write(path, v.to_string());
}

/// Give every tool call without a result one. Providers reject a history in
/// which a call was never answered, as happens when a reply is stopped.
pub fn answer_open_calls(wire: &mut Vec<WireMessage>) {
    let Some(last) = wire.iter().rposition(|m| !m.tool_calls.is_empty()) else {
        return;
    };
    let mut end = last + 1;
    while wire.get(end).is_some_and(|m| m.role == Role::Tool) {
        end += 1;
    }
    let open: Vec<WireMessage> = wire[last]
        .tool_calls
        .iter()
        .filter(|call| {
            !wire[last + 1..end]
                .iter()
                .any(|m| m.tool_call_id.as_deref() == Some(call.id.as_str()))
        })
        .map(|call| WireMessage::tool(&call.id, "Error: stopped before this ran."))
        .collect();
    wire.splice(end..end, open);
}

/// The history to keep when a reply ends early: every tool call answered,
/// then the text that had arrived.
pub fn interrupted_history(mut wire: Vec<WireMessage>, streamed: &str) -> Vec<WireMessage> {
    answer_open_calls(&mut wire);
    if !streamed.is_empty() {
        wire.push(WireMessage::assistant(streamed));
    }
    wire
}

// ------------------------------------------------------------------- turn ---

/// A tool call being assembled from streaming deltas.
#[derive(Clone, Default)]
pub struct ToolCallAcc {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// A web search the model asked for, waiting for the user's answer.
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalSearchConfirmation {
    pub query: String,
}

/// Add one streamed piece to the tool call it belongs to.
pub fn add_tool_call_delta(
    calls: &mut Vec<ToolCallAcc>,
    index: usize,
    id: Option<String>,
    name: Option<String>,
    arguments: &str,
) {
    while calls.len() <= index {
        calls.push(ToolCallAcc::default());
    }
    let a = &mut calls[index];
    if let Some(id) = id {
        if a.id.is_empty() {
            a.id = id;
        }
    }
    if let Some(name) = name {
        if a.name.is_empty() {
            a.name = name;
        }
    }
    a.arguments.push_str(arguments);
}

/// The assembled tool calls of a finished reply. Calls without a name are left
/// out; a missing id or missing arguments are filled in. A reply that was
/// `cut_off` at the output limit has none, because the arguments of its last
/// call may be incomplete.
pub fn finished_tool_calls(calls: &[ToolCallAcc], cut_off: bool) -> Vec<ToolCall> {
    if cut_off {
        return Vec::new();
    }
    calls
        .iter()
        .filter(|a| !a.name.is_empty())
        .map(|a| ToolCall {
            id: if a.id.is_empty() {
                format!("call_{}", a.name)
            } else {
                a.id.clone()
            },
            name: a.name.clone(),
            arguments: if a.arguments.trim().is_empty() {
                "{}".to_string()
            } else {
                a.arguments.clone()
            },
        })
        .collect()
}

/// Everything one turn needs beyond the conversation state. It stays the same
/// for the whole turn, wherever the user goes meanwhile: the thinking of a reply
/// is only valid after the system prompt it was made for.
pub struct TurnCtx {
    pub client: kube::Client,
    pub discovery: podscope_kube::discovery::DiscoveryCache,
    pub integration_versions: podscope_integrations::VersionCache,
    pub settings: AiSettings,
    pub cluster_id: String,
    pub namespaces: Vec<String>,
    pub nav_history: Vec<String>,
    /// (kind, name, namespace) of the attached resource chip, if any.
    pub resource: Option<(String, String, Option<String>)>,
}

/// Cap on tool rounds per turn (keeps an agent from looping forever).
pub const MAX_TOOL_ROUNDS: usize = 24;

impl TurnCtx {
    /// The messages of one request: the directive with what the user is
    /// looking at, then as much of the history as fits the context window.
    pub fn request_messages(
        &self,
        resolved: &ai::Resolved,
        wire: Vec<WireMessage>,
    ) -> Vec<WireMessage> {
        let res_ref = self.resource.as_ref().map(|(kind, name, ns)| ResourceRef {
            kind: kind.as_str(),
            name: name.as_str(),
            namespace: ns.as_deref(),
        });
        let ctx = ChatContext {
            cluster_id: &self.cluster_id,
            resource_kind: None,
            resource: res_ref.as_ref(),
            namespaces: &self.namespaces,
            nav_history: &self.nav_history,
        };
        let system =
            ai_prompts::build_system(self.settings.chat_mode, &resolved.system_prompt, &ctx);
        let mut messages = vec![WireMessage::system(system)];
        messages.extend(ai::trim_to_context(wire, resolved.context_window));
        messages
    }
}

/// The tools offered to the model. Internet search only in Agent mode, and
/// only when the caller allows it.
pub fn chat_tools(mode: ChatMode, allow_internet_search: bool) -> Vec<ai::ToolSpec> {
    podscope_tools::ai_tools::tool_specs_for_chat(allow_internet_search && mode == ChatMode::Agent)
        .into_iter()
        .map(|tool| ai::ToolSpec {
            name: tool.name,
            description: tool.description,
            parameters: tool.parameters,
        })
        .collect()
}

/// Record the user message and, for a seeded command, its instruction as a
/// system message right after it.
pub fn record_user_message(conv: &mut Conversation, text: &str, instruction: Option<&str>) {
    for earlier in &mut conv.1 {
        earlier.provider_content = None;
    }
    conv.0.push(Msg::User {
        text: text.to_string(),
    });
    conv.1.push(WireMessage::user(text));
    if let Some(instr) = instruction {
        conv.1.push(WireMessage::system(instr));
    }
}

/// Record a finished assistant reply in both views. `cut_off` says that it
/// reached the output limit.
pub fn record_reply(
    conv: &mut Conversation,
    text: String,
    calls: &[ToolCall],
    provider_content: Option<Vec<Value>>,
    cut_off: bool,
) {
    if !text.is_empty() {
        conv.0.push(Msg::Assistant { text: text.clone() });
    }
    for call in calls {
        conv.0.push(Msg::ToolCall {
            name: call.name.clone(),
            args: call.arguments.clone(),
        });
    }
    if !text.is_empty() || !calls.is_empty() {
        if calls.is_empty() {
            conv.1.push(WireMessage::assistant(text));
        } else {
            let mut reply = WireMessage::assistant_tools(text, calls.to_vec());
            reply.provider_content = provider_content;
            conv.1.push(reply);
        }
    }
    if cut_off {
        conv.0.push(Msg::Error {
            text: "The answer reached the output limit. Ask for a shorter one, or raise \
                   \"Max output tokens\" in the AI settings."
                .to_string(),
        });
    }
}

/// Record the result of a tool call in both views.
pub fn record_tool_result(conv: &mut Conversation, call: &ToolCall, result: Result<Value>) {
    let text = podscope_tools::ai_tools::tool_result_text(&call.name, result);
    let msg = WireMessage::tool(&call.id, text);
    let ok = !msg.content.starts_with("Error:");
    conv.0.push(Msg::ToolResult {
        name: call.name.clone(),
        ok,
        detail: msg.content.clone(),
    });
    conv.1.push(msg);
}

/// The error when no model is set up.
pub fn no_provider_error() -> Msg {
    Msg::Error {
        text: "No AI provider configured. Open the AI settings and add a model.".to_string(),
    }
}

/// The error when a turn used up its tool rounds.
pub fn tool_rounds_error() -> Msg {
    Msg::Error {
        text: format!("Stopped after {MAX_TOOL_ROUNDS} tool rounds."),
    }
}

/// The query of an Internet search call, or why the search cannot run.
pub fn internet_search_query(args: &Value, allowed: bool) -> Result<&str> {
    if !allowed {
        return Err(anyhow!(
            "Internet search is only available in a visible Agent conversation."
        ));
    }
    args.get("query")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Internet search requires a query."))
}

/// Wait for the user's answer to an [`ExternalSearchConfirmation`]. Stopping
/// the run counts as no.
pub async fn wait_for_search_answer(
    mut receiver: tokio::sync::oneshot::Receiver<bool>,
    cancel: &AtomicBool,
) -> bool {
    loop {
        tokio::select! {
            result = &mut receiver => break result.unwrap_or(false),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if cancel.load(Ordering::Relaxed) {
                    break false;
                }
            }
        }
    }
}

/// Run an Internet search the user was asked about. Without a yes, `search` is
/// not even started.
pub async fn answered_internet_search(
    search: impl Future<Output = Result<Value>>,
    approved: bool,
) -> Result<Value> {
    if approved {
        search.await
    } else {
        Err(anyhow!(
            "The user declined the Internet search, or the AI run was stopped."
        ))
    }
}

// ------------------------------------------------------------------ wording ---

pub const TITLE: &str = "Podscope AI";
pub const CLOSE_TIP: &str = "Close";
pub const SETTINGS_TIP: &str = "AI settings";
pub const NEW_CHAT_TIP: &str = "New chat";
pub const SEEN_TITLE: &str = "What the AI can see";
pub const RESIZE_LABEL: &str = "Resize AI panel";

/// Instead of an answer until its first words arrive.
pub const THINKING: &str = "Thinking…";
pub const USER: &str = "You";
pub const CONFIGURE: &str = "Configure AI provider";
pub const COPY: &str = "Copy";
pub const COPY_TIP: &str = "Copy message";
/// For the code in an answer.
pub const COPY_CODE_TIP: &str = "Copy code";
pub const COPIED: &str = "Copied";

pub const SEARCH: &str = "Search the web";
pub const DO_NOT_SEARCH: &str = "Don't search";

pub const INPUT_LABEL: &str = "Message";
pub const INPUT_PLACEHOLDER: &str = "Ask anything";
pub const DETACH_TIP: &str = "Detach resource";

pub const PROMPTS: &str = "Prompts";
pub const PROMPTS_TIP: &str = "Insert a saved prompt";
pub const PROMPTS_TITLE: &str = "Saved prompt shortcuts";
pub const REMOVE_PROMPT_TIP: &str = "Remove prompt shortcut";
pub const SAVE_DRAFT: &str = "Save draft";
pub const SAVE_DRAFT_TIP: &str = "Save the current draft as a prompt shortcut";
pub const SAVE_PROMPT_TITLE: &str = "Save prompt shortcut";
pub const SAVE_PROMPT_NOTE: &str =
    "This saves the current draft so you can insert it into another conversation.";
pub const SAVE_PROMPT: &str = "Save shortcut";
pub const PROMPT_NAME_LABEL: &str = "Shortcut name";
pub const PROMPT_NAME_PLACEHOLDER: &str = "e.g. Investigate this workload";

/// What screen readers call the modes and the messages.
pub const MODE_LABEL: &str = "Mode";
pub const CONVERSATION_LABEL: &str = "Conversation";

pub const MODES: [ChatMode; 2] = [ChatMode::Ask, ChatMode::Agent];

/// The name of a mode and what it is for.
pub fn mode_label(mode: ChatMode) -> (&'static str, &'static str) {
    match mode {
        ChatMode::Ask => ("Ask", "Conversational help about your cluster"),
        ChatMode::Agent => ("Agent", ChatMode::agent_tooltip()),
    }
}

/// The line for a tool that the model called.
pub fn call_title(name: &str) -> String {
    format!("⚙ {name}")
}

/// The line for what a tool returned.
pub fn result_title(name: &str, ok: bool) -> String {
    format!("{} {name}", result_mark(ok))
}

/// The welcome line, or what to do first when no model is set up.
pub fn welcome_text(configured: bool) -> &'static str {
    if configured {
        "Ask about anything in this cluster: a failing pod, a noisy log, or where the money goes."
    } else {
        "No model is connected yet. Add a provider in the AI settings, then ask questions about the cluster you have open. Answers can be wrong, so check them before acting."
    }
}

/// Title of the question before a web search.
pub const SEARCH_TITLE: &str = "Allow Internet search?";

/// What a web search sends, shown above the query.
pub const SEARCH_NOTE: &str = "The query will be sent to DuckDuckGo, and up to five public HTTPS pages from the results may be fetched. This does not send your kubeconfig or cluster credentials.";

/// What the AI's tools can do, shown below what it can see.
pub const TOOLS_NOTE: &str = "The AI can run read-only cluster tools (list/get resources, events, logs, metrics, CRDs) and cost estimates. It cannot change anything.";

/// Shown above the input without a connection.
pub const DISCONNECTED_NOTE: &str = "Cluster disconnected — the AI's tools need a connection.";

/// Shown below the input.
pub const DISCLAIMER: &str = "AI answers can be wrong. Check them before changing anything.";

/// Where the keys of the AI settings go.
pub const KEYS_NOTE: &str = "Bring your own key: conversations go directly to the provider below. Keys are stored in Windows Credential Manager and sent nowhere else.";

/// What launching an AI CLI does.
pub const CLI_NOTE: &str = "This starts the configured executable in a new terminal window only after you confirm. The value is treated as an executable path/name—not a shell command—and additional arguments are not accepted. Save settings to keep this choice.";

/// How to use the MCP client entry.
pub const MCP_NOTE: &str = "Add this stdio entry to an MCP client and restart it. Podscope uses the kubeconfig available to the client process and exposes read-only cluster tools; it does not provide cluster mutations or UI-driving commands.";

/// The namespaces the AI can see.
pub fn seen_namespaces(namespaces: &[String]) -> String {
    if namespaces.is_empty() {
        "none (all namespaces)".to_string()
    } else {
        namespaces.join(", ")
    }
}

/// The attached resource the AI can see.
pub fn seen_resource(resource: Option<&AskResource>) -> String {
    match resource {
        Some(c) => match &c.namespace {
            Some(ns) => format!("{} \"{}\" in \"{}\"", c.kind, c.name, ns),
            None => format!("{} \"{}\" (cluster-scoped)", c.kind, c.name),
        },
        None => "none attached".to_string(),
    }
}

/// The recently opened pages the AI can see.
pub fn seen_pages(nav_history: &[String]) -> String {
    if nav_history.is_empty() {
        "none yet".to_string()
    } else {
        nav_history.join(" → ")
    }
}

/// Whether a tool call has arguments worth showing.
pub fn has_arguments(args: &str) -> bool {
    !args.trim().is_empty() && args.trim() != "{}"
}

/// The mark in front of a tool result.
fn result_mark(ok: bool) -> &'static str {
    if ok {
        "✓"
    } else {
        "✗"
    }
}

/// What the send button does: it stops a reply that is being written.
pub fn send_label(busy: bool) -> &'static str {
    if busy {
        "Stop generating"
    } else {
        "Send"
    }
}

/// Whether the send button can be used, for sending or for stopping.
pub fn send_enabled(connected: bool, input: &str, busy: bool) -> bool {
    busy || (connected && !input.trim().is_empty())
}

// ------------------------------------------------------ prompts and settings ---

/// Saved prompt shortcuts beyond this many push out the oldest.
const MAX_PROMPT_SHORTCUTS: usize = 20;

/// Change the saved AI settings and return them. They are read again first,
/// because other parts of the app save them too.
pub fn change_ai_settings(change: impl FnOnce(&mut AiSettings)) -> AiSettings {
    let mut next = settings::load_ai();
    change(&mut next);
    settings::save_ai(&next);
    next
}

/// Whether a prompt can be saved under a name: both need text.
pub fn can_save_prompt(label: &str, prompt: &str) -> bool {
    !label.trim().is_empty() && !prompt.trim().is_empty()
}

/// Add a prompt shortcut. It replaces the one of the same name.
pub fn add_prompt_shortcut(shortcuts: &mut Vec<PromptShortcut>, label: String, prompt: String) {
    shortcuts.retain(|shortcut| shortcut.label != label);
    shortcuts.push(PromptShortcut { label, prompt });
    if shortcuts.len() > MAX_PROMPT_SHORTCUTS {
        shortcuts.remove(0);
    }
}

/// Remove the prompt shortcut with this name and text.
pub fn remove_prompt_shortcut(shortcuts: &mut Vec<PromptShortcut>, label: &str, prompt: &str) {
    shortcuts.retain(|shortcut| shortcut.label != label || shortcut.prompt != prompt);
}

/// The name of a provider family in the AI settings.
pub fn provider_label(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::OpenAiCompatible => "OpenAI-compatible (OpenAI, Ollama, LM Studio, vLLM…)",
        ProviderKind::Anthropic => "Anthropic",
    }
}

pub const PROVIDERS: [ProviderKind; 2] = [ProviderKind::OpenAiCompatible, ProviderKind::Anthropic];

/// The text of an optional number in the AI settings, empty for the default.
pub(crate) fn number_text<T: ToString>(value: Option<T>) -> String {
    value.map(|t| t.to_string()).unwrap_or_default()
}

/// An optional number typed into the AI settings. Anything else means the
/// default.
pub(crate) fn parse_number<T: std::str::FromStr>(text: &str) -> Option<T> {
    text.trim().parse().ok()
}

/// The draft of the settings dialog with what the dialog does not edit taken
/// from the saved settings.
fn merge_draft(saved: AiSettings, draft: AiSettings) -> AiSettings {
    AiSettings {
        chat_mode: saved.chat_mode,
        prompt_shortcuts: saved.prompt_shortcuts,
        background_prompts: saved.background_prompts,
        ..draft
    }
}

/// Save the draft of the settings dialog and its keys, and return what was
/// saved. `before` is what the dialog opened with.
pub fn save_draft(before: &AiSettings, draft: AiSettings) -> Result<AiSettings, String> {
    let s = merge_draft(settings::load_ai(), draft);
    settings::save_ai(&s);
    settings::save_ai_keys(before, &s).map_err(|e| format!("The API key was not saved. {e}"))?;
    Ok(s)
}

/// Try the configured provider: whether it worked, and what to say.
pub async fn check_connection(settings: &AiSettings) -> (bool, String) {
    match ai::test_connection(&ai::http_client(), settings).await {
        Ok(()) => (true, "Connection successful".to_string()),
        Err(e) => (false, format!("{e:#}")),
    }
}

/// What to say after launching the AI CLI, and whether it worked.
pub fn cli_launch_message(result: Result<()>) -> (bool, String) {
    match result {
        Ok(()) => (true, "Windows Terminal opened.".to_string()),
        Err(error) => (false, format!("{error:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: "{}".into(),
        }
    }

    #[test]
    fn legacy_conversation_wire_round_trips_tool_calls_and_results() {
        let saved = json!({"wire": [
            {"role":"system", "content":"instructions", "tool_calls":[], "tool_call_id":null},
            {"role":"user", "content":"Inspect pods", "tool_calls":[], "tool_call_id":null},
            {"role":"assistant", "content":"Checking", "tool_calls":[
                {"id":"call-1", "name":"list_resources", "arguments":"{\"kind\":\"pods\"}"}
            ], "tool_call_id":null},
            {"role":"tool", "content":"Error: denied", "tool_calls":[], "tool_call_id":"call-1"}
        ]});
        let wire: Vec<_> = saved["wire"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| wire_from_json(entry).unwrap())
            .collect();
        let encoded: Vec<_> = wire.iter().map(wire_to_json).collect();
        assert_eq!(json!(encoded), saved["wire"]);
        let messages = msgs_from_wire(&wire);
        assert_eq!(messages.len(), 4, "system messages remain hidden");
        assert!(
            matches!(&messages[3], Msg::ToolResult { name, ok: false, detail }
            if name == "list_resources" && detail == "Error: denied")
        );
    }

    #[test]
    fn malformed_conversation_entries_are_ignored() {
        assert!(wire_from_json(&json!({"role":"unexpected", "content":"x"})).is_none());
        assert!(wire_from_json(&json!({"role":"user"})).is_none());
        let old = wire_from_json(&json!({"role":"user", "content":"hello"})).unwrap();
        assert!(old.tool_calls.is_empty());
        assert_eq!(old.tool_call_id, None);
    }

    #[test]
    fn stopped_tool_calls_get_an_answer_in_their_place() {
        let call = |id: &str| ToolCall {
            id: id.into(),
            name: "list_resources".into(),
            arguments: "{}".into(),
        };
        let mut wire = vec![
            WireMessage::user("why?"),
            WireMessage::assistant_tools(String::new(), vec![call("a"), call("b")]),
            WireMessage::tool("a", "done".to_string()),
            WireMessage::user("and now?"),
        ];
        answer_open_calls(&mut wire);
        assert_eq!(wire.len(), 5);
        assert_eq!(wire[3].tool_call_id.as_deref(), Some("b"));
        assert_eq!(wire[4].role, Role::User);
        answer_open_calls(&mut wire);
        assert_eq!(wire.len(), 5, "answered calls are left alone");
    }

    #[test]
    fn conversation_files_have_safe_names() {
        let path = conv_path("arn:aws/eks prod_1.a-b");
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            "arn_aws_eks_prod_1.a-b.json"
        );
    }

    #[test]
    fn an_interrupted_reply_keeps_its_text_after_the_answers() {
        let wire = vec![WireMessage::assistant_tools(
            String::new(),
            vec![call("a", "list_resources")],
        )];
        let kept = interrupted_history(wire.clone(), "So far");
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[1].content, "Error: stopped before this ran.");
        assert_eq!(kept[2].content, "So far");
        assert_eq!(interrupted_history(wire, "").len(), 2);
    }

    #[test]
    fn tool_calls_are_assembled_from_their_pieces() {
        let mut calls = Vec::new();
        add_tool_call_delta(
            &mut calls,
            1,
            Some("b".into()),
            Some("logs".into()),
            "{\"a\"",
        );
        add_tool_call_delta(&mut calls, 1, Some("x".into()), Some("y".into()), ":1}");
        add_tool_call_delta(&mut calls, 2, None, Some("events".into()), " ");
        let done = finished_tool_calls(&calls, false);
        assert_eq!(done.len(), 2, "the call without a name is left out");
        assert_eq!(done[0].id, "b");
        assert_eq!(done[0].name, "logs");
        assert_eq!(done[0].arguments, "{\"a\":1}");
        assert_eq!(done[1].id, "call_events");
        assert_eq!(done[1].arguments, "{}");
        assert!(
            finished_tool_calls(&calls, true).is_empty(),
            "a reply that was cut off runs nothing"
        );
    }

    #[test]
    fn a_turn_is_recorded_in_both_views() {
        let mut conv = Conversation::default();
        record_user_message(&mut conv, "why?", Some("look closely"));
        assert_eq!((conv.0.len(), conv.1.len()), (1, 2));
        assert_eq!(conv.1[1].role, Role::System);

        let calls = [call("a", "list_resources")];
        record_reply(
            &mut conv,
            "Checking".into(),
            &calls,
            Some(vec![json!(1)]),
            false,
        );
        assert_eq!((conv.0.len(), conv.1.len()), (3, 3));
        assert!(conv.1[2].provider_content.is_some());

        record_tool_result(&mut conv, &calls[0], Err(anyhow!("denied")));
        assert!(matches!(
            conv.0.last(),
            Some(Msg::ToolResult { ok: false, .. })
        ));
        assert_eq!(conv.1[3].tool_call_id.as_deref(), Some("a"));

        record_reply(&mut conv, String::new(), &[], None, true);
        assert!(matches!(conv.0.last(), Some(Msg::Error { .. })));
        assert_eq!(conv.1.len(), 4, "an empty reply is not sent back");

        record_user_message(&mut conv, "and now?", None);
        assert!(conv.1[2].provider_content.is_none());
    }

    #[test]
    fn a_search_needs_permission_and_a_query() {
        let args = json!({"query": "kubernetes"});
        assert_eq!(internet_search_query(&args, true).unwrap(), "kubernetes");
        assert!(internet_search_query(&args, false).is_err());
        assert!(internet_search_query(&json!({}), true).is_err());
    }

    #[tokio::test]
    async fn a_search_runs_only_after_a_yes() {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        sender.send(true).unwrap();
        assert!(wait_for_search_answer(receiver, &AtomicBool::new(false)).await);

        let (_sender, receiver) = tokio::sync::oneshot::channel();
        assert!(!wait_for_search_answer(receiver, &AtomicBool::new(true)).await);

        let (sender, receiver) = tokio::sync::oneshot::channel::<bool>();
        drop(sender);
        assert!(!wait_for_search_answer(receiver, &AtomicBool::new(false)).await);
    }

    #[test]
    fn what_the_ai_can_see_is_named() {
        assert_eq!(seen_namespaces(&[]), "none (all namespaces)");
        assert_eq!(seen_namespaces(&["a".into(), "b".into()]), "a, b");
        assert_eq!(seen_pages(&[]), "none yet");
        assert_eq!(seen_pages(&["Pods".into(), "Nodes".into()]), "Pods → Nodes");
        assert_eq!(seen_resource(None), "none attached");
        let mut resource = AskResource {
            kind: "Pod".into(),
            name: "web".into(),
            namespace: Some("shop".into()),
        };
        assert_eq!(seen_resource(Some(&resource)), "Pod \"web\" in \"shop\"");
        resource.namespace = None;
        assert_eq!(
            seen_resource(Some(&resource)),
            "Pod \"web\" (cluster-scoped)"
        );
    }

    #[test]
    fn the_send_button_stops_a_reply_even_without_input() {
        assert!(send_enabled(true, "hi", false));
        assert!(!send_enabled(true, "  ", false));
        assert!(!send_enabled(false, "hi", false));
        assert!(send_enabled(false, "", true));
    }

    #[test]
    fn prompt_shortcuts_replace_their_name_and_drop_the_oldest() {
        let mut shortcuts = Vec::new();
        for i in 0..21 {
            add_prompt_shortcut(&mut shortcuts, format!("p{i}"), "x".into());
        }
        assert_eq!(shortcuts.len(), 20);
        assert_eq!(shortcuts[0].label, "p1");
        add_prompt_shortcut(&mut shortcuts, "p1".into(), "new".into());
        assert_eq!(shortcuts.len(), 20);
        assert_eq!(shortcuts[19].prompt, "new");
        remove_prompt_shortcut(&mut shortcuts, "p1", "x");
        assert_eq!(shortcuts.len(), 20, "another text is another shortcut");
        remove_prompt_shortcut(&mut shortcuts, "p1", "new");
        assert_eq!(shortcuts.len(), 19);
    }

    #[test]
    fn the_settings_dialog_keeps_what_it_does_not_edit() {
        let mut saved = AiSettings {
            ai_cli_executable: "old".into(),
            ..Default::default()
        };
        add_prompt_shortcut(&mut saved.prompt_shortcuts, "p".into(), "x".into());
        let draft = AiSettings {
            ai_cli_executable: "new".into(),
            ..Default::default()
        };
        let merged = merge_draft(saved, draft);
        assert_eq!(merged.ai_cli_executable, "new");
        assert_eq!(merged.prompt_shortcuts.len(), 1);
    }

    #[test]
    fn numbers_that_do_not_parse_mean_the_default() {
        assert_eq!(parse_number::<f64>(" 0.5 "), Some(0.5));
        assert_eq!(parse_number::<u32>("-1"), None);
        assert_eq!(parse_number::<u32>(""), None);
        assert_eq!(number_text(Some(4096)), "4096");
        assert_eq!(number_text(None::<u32>), "");
    }
}
