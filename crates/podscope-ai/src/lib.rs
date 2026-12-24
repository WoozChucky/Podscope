//! AI provider configuration and the streaming chat client (Ask AI).
//!
//! Two provider families, both using the user's own credentials:
//! - **OpenAI-compatible**: OpenAI itself, Ollama, LM Studio, vLLM, …
//!   (chat completions, SSE streaming, function calling).
//! - **Anthropic**: the messages API (SSE streaming, tool use).
//!
//! Provider settings can also come from environment variables:
//! `PODSCOPE_AI_API_KEY`, `PODSCOPE_AI_BASE_URL`,
//! `PODSCOPE_AI_ANTHROPIC_BASE_URL`, `PODSCOPE_AI_MODEL`,
//! `PODSCOPE_AI_SYSTEM_PROMPT`.

pub mod ai_cli;
pub mod ai_prompts;

use podscope_settings as settings;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Result};
use futures::StreamExt;
pub use reqwest::Client as HttpClient;
use serde_json::{json, Value};

use crate::settings::AiSettings;

/// One in-flight Ask AI/Agent turn surfaced in the Background Processes panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiRunInfo {
    pub id: u64,
    pub cluster: String,
    pub prompt: String,
    pub mode: ChatMode,
}

struct AiRunEntry {
    info: AiRunInfo,
    cancel: Arc<AtomicBool>,
}

static AI_RUNS: OnceLock<Mutex<HashMap<u64, AiRunEntry>>> = OnceLock::new();
static NEXT_AI_RUN_ID: AtomicU64 = AtomicU64::new(1);

fn ai_runs() -> &'static Mutex<HashMap<u64, AiRunEntry>> {
    AI_RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn register_run(cluster: &str, prompt: &str, mode: ChatMode, cancel: Arc<AtomicBool>) -> u64 {
    let id = NEXT_AI_RUN_ID.fetch_add(1, Ordering::Relaxed);
    let prompt = prompt.trim().replace('\n', " ");
    let prompt = if prompt.chars().count() > 100 {
        format!("{}…", prompt.chars().take(100).collect::<String>())
    } else {
        prompt
    };
    if let Ok(mut runs) = ai_runs().lock() {
        runs.insert(
            id,
            AiRunEntry {
                info: AiRunInfo {
                    id,
                    cluster: cluster.to_string(),
                    prompt,
                    mode,
                },
                cancel,
            },
        );
    }
    id
}

pub fn list_runs() -> Vec<AiRunInfo> {
    ai_runs()
        .lock()
        .map(|runs| runs.values().map(|run| run.info.clone()).collect())
        .unwrap_or_default()
}

pub fn cancel_run(id: u64) {
    if let Ok(runs) = ai_runs().lock() {
        if let Some(run) = runs.get(&id) {
            run.cancel.store(true, Ordering::Relaxed);
        }
    }
}

pub fn finish_run(id: u64) {
    if let Ok(mut runs) = ai_runs().lock() {
        runs.remove(&id);
    }
}

pub const ANTHROPIC_BASE: &str = "https://api.anthropic.com";
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

pub use crate::settings::{ChatMode, ProviderKind};

/// Whether a profile is usable enough to start a chat. Local OpenAI-compatible
/// servers often need no key, so only a model ID is required there.
pub fn is_configured(s: &AiSettings) -> bool {
    match s.provider {
        ProviderKind::OpenAiCompatible => {
            let r = resolve(s);
            !r.models.is_empty()
        }
        ProviderKind::Anthropic => !resolve(s).api_key.is_empty(),
    }
}

/// The provider settings with environment-variable fallbacks applied.
#[derive(Clone, PartialEq)]
pub struct Resolved {
    pub provider: ProviderKind,
    pub base_url: String,
    pub api_key: String,
    pub models: Vec<String>,
    pub temperature: Option<f64>,
    pub max_output_tokens: Option<u32>,
    pub context_window: Option<u32>,
    pub system_prompt: String,
}

fn env_or(val: &str, var: &str) -> String {
    let v = std::env::var(var).unwrap_or_default();
    if v.trim().is_empty() {
        val.to_string()
    } else {
        v
    }
}

/// Split a comma-separated model list, dropping empty entries.
pub fn parse_model_ids(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Apply the environment fallbacks to a profile.
pub fn resolve(s: &AiSettings) -> Resolved {
    match s.provider {
        ProviderKind::OpenAiCompatible => {
            let models = parse_model_ids(&s.openai.model_ids);
            let model = env_or("", "PODSCOPE_AI_MODEL");
            let mut models = models;
            if models.is_empty() && !model.is_empty() {
                models = parse_model_ids(&model);
            }
            Resolved {
                provider: s.provider,
                base_url: env_or(&s.openai.base_url, "PODSCOPE_AI_BASE_URL")
                    .trim()
                    .trim_end_matches('/')
                    .to_string(),
                api_key: env_or(&s.openai.api_key, "PODSCOPE_AI_API_KEY")
                    .trim()
                    .to_string(),
                models,
                temperature: s.openai.temperature,
                max_output_tokens: s.openai.max_output_tokens,
                context_window: s.openai.context_window,
                system_prompt: env_or(&s.openai.system_prompt, "PODSCOPE_AI_SYSTEM_PROMPT"),
            }
        }
        ProviderKind::Anthropic => {
            let model = env_or(&s.anthropic.model, "PODSCOPE_AI_MODEL");
            Resolved {
                provider: s.provider,
                base_url: env_or(ANTHROPIC_BASE, "PODSCOPE_AI_ANTHROPIC_BASE_URL")
                    .trim()
                    .trim_end_matches('/')
                    .to_string(),
                api_key: env_or(&s.anthropic.api_key, "PODSCOPE_AI_API_KEY")
                    .trim()
                    .to_string(),
                models: if model.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![model.trim().to_string()]
                },
                temperature: s.anthropic.temperature,
                max_output_tokens: s.anthropic.max_output_tokens,
                context_window: None,
                system_prompt: env_or(&s.anthropic.system_prompt, "PODSCOPE_AI_SYSTEM_PROMPT"),
            }
        }
    }
}

// ------------------------------------------------------------- wire types ---

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    System,
    User,
    Assistant,
    /// The result of a tool call (sent back to the model).
    Tool,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

/// One tool call the model asked for (arguments arrive as a JSON string,
/// possibly in deltas).
#[derive(Clone, Debug)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// One conversation message in wire form. `tool_calls` is set on assistant
/// messages; `tool_call_id` on tool results.
#[derive(Clone, Debug)]
pub struct WireMessage {
    pub role: Role,
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
    /// The content blocks of an Anthropic reply, exactly as they arrived.
    /// While a tool call is being answered, the API wants the reply back with
    /// its thinking. Later questions must leave it out: thinking is only valid
    /// after the same system prompt, and that one changes with the open page.
    pub provider_content: Option<Vec<Value>>,
}

impl WireMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            provider_content: None,
        }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            provider_content: None,
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            provider_content: None,
        }
    }
    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            provider_content: None,
        }
    }
    pub fn assistant_tools(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
            provider_content: None,
        }
    }
}

/// A tool the agent loop offers the model (shared by both providers; the
/// schemas are wrapped per provider at request time).
#[derive(Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: String,
    pub parameters: Value,
}

/// One event off the streaming response.
#[derive(Clone, Debug)]
pub enum AiEvent {
    /// A slice of assistant text.
    Text(String),
    /// A piece of a tool call: `index` groups the pieces of one call (OpenAI
    /// numbers them; Anthropic uses the content-block index).
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
    /// The whole reply as the provider's own content blocks, for
    /// [`WireMessage::provider_content`].
    Content(Vec<Value>),
    /// The reply reached the output limit and is incomplete.
    CutOff,
    /// The response ended.
    Done,
}

/// Puts the content blocks of a streamed Anthropic reply back together.
#[derive(Default)]
struct ContentBlocks(std::collections::BTreeMap<u64, (Value, String)>);

impl ContentBlocks {
    fn start(&mut self, index: u64, block: &Value) {
        self.0.insert(index, (block.clone(), String::new()));
    }

    fn add(&mut self, index: u64, delta: &Value) {
        let Some((block, input)) = self.0.get_mut(&index) else {
            return;
        };
        for field in ["text", "thinking", "signature"] {
            if let Some(more) = delta[field].as_str() {
                let so_far = block[field].as_str().unwrap_or_default();
                block[field] = json!(format!("{so_far}{more}"));
            }
        }
        if let Some(more) = delta["partial_json"].as_str() {
            input.push_str(more);
        }
    }

    fn finish(self) -> Vec<Value> {
        self.0
            .into_values()
            .map(|(mut block, input)| {
                if let Ok(input) = serde_json::from_str::<Value>(&input) {
                    block["input"] = input;
                }
                block
            })
            // The API does not take back an empty text block.
            .filter(|block| block["type"] != "text" || block["text"] != "")
            .collect()
    }
}

// ----------------------------------------------------------------- client ---

/// The shared HTTP client. Streaming responses must not hit a global timeout,
/// so only the connect phase is bounded.
pub fn http_client() -> HttpClient {
    HttpClient::builder()
        .connect_timeout(Duration::from_secs(15))
        .build()
        .expect("reqwest client")
}

/// Turn an HTTP error status into a message that says what to do next.
fn map_status(status: u16, body: &str) -> anyhow::Error {
    match status {
        401 | 403 => anyhow!("The provider rejected the API key. Check it in the AI settings."),
        429 => anyhow!("The provider is rate limiting requests. Try again in a little while."),
        500..=599 => {
            anyhow!(
                "The provider reported a server error. This is usually temporary; try again later."
            )
        }
        _ => {
            let mut msg = format!("AI request failed (HTTP {status})");
            let body = body.trim();
            if !body.is_empty() {
                let short: String = body.chars().take(300).collect();
                msg.push_str(": ");
                msg.push_str(&short);
            }
            anyhow!(msg)
        }
    }
}

/// Take the complete lines out of an SSE buffer. The rest stays, since a chunk
/// can end anywhere, even inside a character.
fn split_lines(buf: &mut Vec<u8>) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(end) = buf.iter().position(|byte| *byte == b'\n') {
        let line: Vec<u8> = buf.drain(..=end).collect();
        let line = String::from_utf8_lossy(&line);
        out.push(line.trim_end_matches(['\r', '\n']).to_string());
    }
    out
}

/// Consume an SSE stream line by line, honouring the cancel flag. The
/// callback sees every line (including keep-alives, which it may ignore).
async fn consume_sse<B: AsRef<[u8]>>(
    stream: &mut (impl futures::Stream<Item = Result<B, reqwest::Error>> + Unpin),
    cancel: &AtomicBool,
    mut on_line: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let bytes = chunk?;
        buf.extend_from_slice(bytes.as_ref());
        for line in split_lines(&mut buf) {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            on_line(&line)?;
        }
    }
    Ok(())
}

/// Send a chat request and stream the reply into `on_event`. Returns when the
/// response ends (or is cancelled — the flag is then already set).
pub async fn stream_chat(
    http: &reqwest::Client,
    r: &Resolved,
    model: &str,
    messages: &[WireMessage],
    tools: &[ToolSpec],
    cancel: &Arc<AtomicBool>,
    on_event: impl FnMut(AiEvent),
) -> Result<()> {
    match r.provider {
        ProviderKind::OpenAiCompatible => {
            stream_openai(http, r, model, messages, tools, cancel, on_event).await
        }
        ProviderKind::Anthropic => {
            stream_anthropic(http, r, model, messages, tools, cancel, on_event).await
        }
    }
}

async fn stream_openai(
    http: &reqwest::Client,
    r: &Resolved,
    model: &str,
    messages: &[WireMessage],
    tools: &[ToolSpec],
    cancel: &Arc<AtomicBool>,
    on_event: impl FnMut(AiEvent),
) -> Result<()> {
    if r.base_url.is_empty() {
        return Err(anyhow!("No API key is set. Add one in the AI settings."));
    }
    let mut body = json!({
        "model": model,
        "messages": openai_messages(messages),
        "stream": true,
    });
    if let Some(t) = r.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(n) = r.max_output_tokens {
        body["max_tokens"] = json!(n);
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools.iter().map(|t| json!({
            "type": "function",
            "function": { "name": t.name, "description": t.description, "parameters": t.parameters },
        })).collect::<Vec<_>>());
    }

    let mut req = http
        .post(format!("{}/chat/completions", r.base_url))
        .json(&body);
    if !r.api_key.is_empty() {
        req = req.bearer_auth(&r.api_key);
    }
    let resp = req.send().await?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(map_status(status, &body));
    }

    let mut stream = resp.bytes_stream();
    let mut on_event = on_event;
    consume_sse(&mut stream, cancel, move |line| {
        let Some(data) = line.strip_prefix("data:") else {
            return Ok(());
        };
        let data = data.trim();
        if data.is_empty() || data.starts_with(':') {
            return Ok(());
        }
        if data == "[DONE]" {
            on_event(AiEvent::Done);
            return Ok(());
        }
        let v: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };
        if let Some(err) = v.get("error") {
            return Err(anyhow!("AI service error: {err}"));
        }
        let Some(choice) = v["choices"].get(0) else {
            return Ok(());
        };
        if choice["finish_reason"] == "length" {
            on_event(AiEvent::CutOff);
        }
        let delta = &choice["delta"];
        if let Some(c) = delta["content"].as_str() {
            if !c.is_empty() {
                on_event(AiEvent::Text(c.to_string()));
            }
        }
        if let Some(tcs) = delta["tool_calls"].as_array() {
            for tc in tcs {
                let index = tc["index"].as_u64().unwrap_or(0) as usize;
                let id = tc["id"].as_str().map(str::to_string);
                let name = tc["function"]["name"].as_str().map(str::to_string);
                let arguments = tc["function"]["arguments"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                if id.is_some() || name.is_some() || !arguments.is_empty() {
                    on_event(AiEvent::ToolCallDelta {
                        index,
                        id,
                        name,
                        arguments,
                    });
                }
            }
        }
        Ok(())
    })
    .await
}

fn openai_messages(messages: &[WireMessage]) -> Vec<Value> {
    let mut out = Vec::new();
    for m in messages {
        match m.role {
            Role::Tool => out.push(json!({
                "role": "tool",
                "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
                "content": m.content,
            })),
            Role::Assistant if !m.tool_calls.is_empty() => {
                let mut msg = json!({
                    "role": "assistant",
                    "content": if m.content.is_empty() { Value::Null } else { json!(m.content) },
                    "tool_calls": m.tool_calls.iter().map(|tc| json!({
                        "id": tc.id,
                        "type": "function",
                        "function": { "name": tc.name, "arguments": tc.arguments },
                    })).collect::<Vec<_>>(),
                });
                // Keep the key order stable for the server.
                let _ = &mut msg;
                out.push(msg);
            }
            other => out.push(json!({ "role": other.as_str(), "content": m.content })),
        }
    }
    out
}

async fn stream_anthropic(
    http: &reqwest::Client,
    r: &Resolved,
    model: &str,
    messages: &[WireMessage],
    tools: &[ToolSpec],
    cancel: &Arc<AtomicBool>,
    on_event: impl FnMut(AiEvent),
) -> Result<()> {
    if r.api_key.is_empty() {
        return Err(anyhow!("No API key is set. Add one in the AI settings."));
    }
    let (system, msgs) = anthropic_messages(messages);
    let mut body = json!({
        "model": model,
        "max_tokens": r.max_output_tokens.unwrap_or(crate::settings::ANTHROPIC_MAX_OUTPUT),
        "stream": true,
        "messages": msgs,
    });
    if let Some(system) = system {
        body["system"] = json!(system);
    }
    if let Some(t) = r.temperature {
        body["temperature"] = json!(t);
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools
            .iter()
            .map(|t| json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.parameters,
            }))
            .collect::<Vec<_>>());
    }

    let resp = http
        .post(format!("{}/v1/messages", r.base_url))
        .header("x-api-key", &r.api_key)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&body)
        .send()
        .await?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(map_status(status, &body));
    }

    let mut stream = resp.bytes_stream();
    let mut on_event = on_event;
    let mut blocks = ContentBlocks::default();
    consume_sse(&mut stream, cancel, move |line| {
        let Some(data) = line.strip_prefix("data:") else {
            return Ok(());
        };
        let data = data.trim();
        if data.is_empty() || data.starts_with(':') {
            return Ok(());
        }
        let v: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };
        match v["type"].as_str().unwrap_or("") {
            "content_block_start" => {
                let block = &v["content_block"];
                blocks.start(v["index"].as_u64().unwrap_or(0), block);
                if block["type"].as_str() == Some("tool_use") {
                    on_event(AiEvent::ToolCallDelta {
                        index: v["index"].as_u64().unwrap_or(0) as usize,
                        id: block["id"].as_str().map(str::to_string),
                        name: block["name"].as_str().map(str::to_string),
                        arguments: String::new(),
                    });
                }
            }
            "content_block_delta" => {
                let delta = &v["delta"];
                blocks.add(v["index"].as_u64().unwrap_or(0), delta);
                match delta["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        if let Some(t) = delta["text"].as_str() {
                            if !t.is_empty() {
                                on_event(AiEvent::Text(t.to_string()));
                            }
                        }
                    }
                    "input_json_delta" => {
                        on_event(AiEvent::ToolCallDelta {
                            index: v["index"].as_u64().unwrap_or(0) as usize,
                            id: None,
                            name: None,
                            arguments: delta["partial_json"].as_str().unwrap_or("").to_string(),
                        });
                    }
                    _ => {}
                }
            }
            "message_delta" => match v["delta"]["stop_reason"].as_str() {
                Some("max_tokens" | "model_context_window_exceeded") => on_event(AiEvent::CutOff),
                Some("refusal") => return Err(anyhow!("The model declined to answer this.")),
                _ => {}
            },
            "message_stop" => {
                on_event(AiEvent::Content(std::mem::take(&mut blocks).finish()));
                on_event(AiEvent::Done);
            }
            "error" => return Err(anyhow!("AI service error: {}", v["error"])),
            _ => {}
        }
        Ok(())
    })
    .await
}

/// Convert wire messages to Anthropic's shape: system messages become the
/// top-level `system`, assistant tool calls become `tool_use` content blocks,
/// and consecutive tool results merge into one user message.
fn anthropic_messages(messages: &[WireMessage]) -> (Option<String>, Vec<Value>) {
    let mut system_parts: Vec<String> = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    // The role of the message currently being built (for merging).
    let mut cur_role: Option<&'static str> = None;

    for m in messages {
        match m.role {
            Role::System => system_parts.push(m.content.clone()),
            Role::Tool => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content,
                });
                if cur_role == Some("user") {
                    // Append to the existing user message's content array.
                    if let Some(last) = out.last_mut() {
                        if let Some(arr) = last.get_mut("content").and_then(|c| c.as_array_mut()) {
                            arr.push(block);
                            continue;
                        }
                    }
                }
                if cur_role != Some("user") {
                    cur_role = Some("user");
                    out.push(json!({ "role": "user", "content": [block] }));
                }
            }
            Role::Assistant if m.provider_content.is_some() => {
                cur_role = Some("assistant");
                out.push(json!({ "role": "assistant", "content": m.provider_content }));
            }
            Role::Assistant if !m.tool_calls.is_empty() => {
                cur_role = Some("assistant");
                let mut content: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    content.push(json!({ "type": "text", "text": m.content }));
                }
                for tc in &m.tool_calls {
                    let input: Value =
                        serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                    content.push(json!({
                        "type": "tool_use",
                        "id": tc.id,
                        "name": tc.name,
                        "input": input,
                    }));
                }
                out.push(json!({ "role": "assistant", "content": content }));
            }
            other => {
                let role = other.as_str();
                if cur_role == Some(role) {
                    // Merge consecutive same-role plain messages.
                    if let Some(last) = out.last_mut() {
                        if let Some(txt) = last
                            .get_mut("content")
                            .and_then(|c| c.as_str().map(str::to_string))
                        {
                            *last = json!({ "role": role, "content": format!("{txt}\n\n{}", m.content) });
                            continue;
                        }
                    }
                }
                cur_role = Some(role);
                out.push(json!({ "role": role, "content": m.content }));
            }
        }
    }

    let system = if system_parts.is_empty() {
        None
    } else {
        Some(system_parts.join("\n\n"))
    };
    (system, out)
}

// ------------------------------------------------------------- test ping ---

/// Test connection: a cheap authenticated GET that proves the key and the base
/// URL work.
pub async fn test_connection(http: &reqwest::Client, s: &AiSettings) -> Result<()> {
    let r = resolve(s);
    match r.provider {
        ProviderKind::OpenAiCompatible => {
            if r.models.is_empty() {
                return Err(anyhow!("Add a model ID first, then test the connection."));
            }
            if r.base_url.is_empty() {
                return Err(anyhow!("Add a base URL first, then test the connection."));
            }
            let mut req = http.get(format!("{}/models", r.base_url));
            if !r.api_key.is_empty() {
                req = req.bearer_auth(&r.api_key);
            }
            let resp = tokio::time::timeout(Duration::from_secs(15), req.send())
                .await
                .map_err(|_| anyhow!("The connection timed out. Please check the Base URL."))??;
            let status = resp.status().as_u16();
            if resp.status().is_success() {
                return Ok(());
            }
            let body = resp.text().await.unwrap_or_default();
            Err(map_status(status, &body))
        }
        ProviderKind::Anthropic => {
            if r.api_key.is_empty() {
                return Err(anyhow!("No API key is set. Add one in the AI settings."));
            }
            let resp = tokio::time::timeout(
                Duration::from_secs(15),
                http.get(format!("{}/v1/models", r.base_url))
                    .header("x-api-key", &r.api_key)
                    .header("anthropic-version", ANTHROPIC_VERSION)
                    .send(),
            )
            .await
            .map_err(|_| anyhow!("The connection timed out. Please try again."))??;
            let status = resp.status().as_u16();
            if resp.status().is_success() {
                return Ok(());
            }
            let body = resp.text().await.unwrap_or_default();
            Err(map_status(status, &body))
        }
    }
}

// ---------------------------------------------------------- context trim ---

/// Drop the oldest messages until the conversation fits the context window
/// (rough estimate: 4 characters per token). System messages and tool-call
/// groups are kept whole. `None` disables trimming.
pub fn trim_to_context(
    messages: Vec<WireMessage>,
    context_window: Option<u32>,
) -> Vec<WireMessage> {
    let Some(window) = context_window else {
        return messages;
    };
    let budget = (window as usize) * 4;
    let total: usize = messages.iter().map(|m| m.content.chars().count()).sum();
    if total <= budget {
        return messages;
    }
    // Keep the tail that fits; never start on a tool result (its assistant
    // message would be gone).
    let mut kept: Vec<WireMessage> = Vec::new();
    let mut used = 0usize;
    for m in messages.iter().rev() {
        let len = m.content.chars().count() + 8;
        if used + len > budget && !kept.is_empty() {
            break;
        }
        used += len;
        kept.push(m.clone());
    }
    kept.reverse();
    while kept.first().map(|m| m.role == Role::Tool) == Some(true) {
        kept.remove(0);
    }
    kept
}

#[cfg(test)]
mod run_tests {
    use super::*;

    #[test]
    fn anthropic_reply_goes_back_as_it_came() {
        let mut blocks = ContentBlocks::default();
        blocks.start(
            0,
            &json!({"type": "thinking", "thinking": "", "signature": ""}),
        );
        blocks.add(0, &json!({"type": "thinking_delta", "thinking": ""}));
        blocks.add(0, &json!({"type": "signature_delta", "signature": "abc"}));
        blocks.start(1, &json!({"type": "redacted_thinking", "data": "xyz"}));
        blocks.start(2, &json!({"type": "text", "text": ""}));
        blocks.start(
            3,
            &json!({"type": "tool_use", "id": "t1", "name": "f", "input": {}}),
        );
        blocks.add(
            3,
            &json!({"type": "input_json_delta", "partial_json": "{\"a\""}),
        );
        blocks.add(
            3,
            &json!({"type": "input_json_delta", "partial_json": ":1}"}),
        );
        let content = json!([
            {"type": "thinking", "thinking": "", "signature": "abc"},
            {"type": "redacted_thinking", "data": "xyz"},
            {"type": "tool_use", "id": "t1", "name": "f", "input": {"a": 1}},
        ]);

        let call = ToolCall {
            id: "t1".into(),
            name: "f".into(),
            arguments: "{\"a\":1}".into(),
        };
        let mut reply = WireMessage::assistant_tools("", vec![call]);
        reply.provider_content = Some(blocks.finish());
        let mut wire = vec![
            WireMessage::user("why?"),
            reply,
            WireMessage::tool("t1", "done"),
        ];
        let (_, messages) = anthropic_messages(&wire);
        assert_eq!(messages[1]["content"], content);
        assert_eq!(messages[2]["content"][0]["tool_use_id"], "t1");

        wire[1].provider_content = None;
        let (_, messages) = anthropic_messages(&wire);
        assert_eq!(messages[1]["content"], json!([content[2]]));
    }

    #[test]
    fn characters_may_be_split_between_chunks() {
        let text = "data: caf\u{e9}\r\n".as_bytes();
        let mut buf = text[..10].to_vec();
        assert!(split_lines(&mut buf).is_empty());
        buf.extend_from_slice(&text[10..]);
        assert_eq!(split_lines(&mut buf), ["data: caf\u{e9}"]);
        assert!(buf.is_empty());
    }

    #[test]
    fn background_run_registry_supports_stop_and_cleanup() {
        let cancel = Arc::new(AtomicBool::new(false));
        let id = register_run(
            "kind-dev",
            "Check the Deployment health",
            ChatMode::Agent,
            cancel.clone(),
        );
        let run = list_runs().into_iter().find(|run| run.id == id).unwrap();
        assert_eq!(run.cluster, "kind-dev");
        assert_eq!(run.prompt, "Check the Deployment health");
        assert_eq!(run.mode, ChatMode::Agent);

        cancel_run(id);
        assert!(cancel.load(Ordering::Relaxed));
        finish_run(id);
        assert!(!list_runs().iter().any(|run| run.id == id));
    }
}
