//! The "Ask AI" chat drawer: profiles with the user's own API key
//! (OpenAI-compatible / Anthropic), Ask and Agent modes, the read-only kube + cost tool loop, the
//! seeded per-resource commands, and per-context conversation persistence.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::anyhow;
use dioxus::html::events::{MountedEvent, ScrollBehavior};
use dioxus::html::geometry::PixelsVector2D;
use dioxus::prelude::*;
use serde_json::{json, Value};

use crate::ai::{self, AiEvent, ChatMode, ProviderKind, Role, ToolCall, WireMessage};
use crate::ai_prompts::{self, ChatContext, ResourceRef};
use crate::app::{AskAiRequest, AskResource};
use crate::k8s::ClusterConn;
use crate::settings::{self, AiSettings, PromptShortcut};
use crate::ui::markdown::Markdown;
use crate::ui::shell::AssistantIcon;
use crate::ui::text_box::TextBox;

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

/// The render view of a wire history (system messages — directives and the
/// seeded command instructions — stay invisible).
fn msgs_from_wire(wire: &[WireMessage]) -> Vec<Msg> {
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
fn load_conversation(context: &str) -> (Vec<Msg>, Vec<WireMessage>) {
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

fn save_conversation(context: &str, wire: &[WireMessage]) {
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
fn answer_open_calls(wire: &mut Vec<WireMessage>) {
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

/// Change the saved AI settings. They are read again first, because other
/// parts of the app save them too.
fn change_ai_settings(mut shown: Signal<AiSettings>, change: impl FnOnce(&mut AiSettings)) {
    let mut next = settings::load_ai();
    change(&mut next);
    settings::save_ai(&next);
    shown.set(next);
}

// ------------------------------------------------------------------- turn ---

/// A tool call being assembled from streaming deltas.
#[derive(Clone, Default)]
struct ToolCallAcc {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Clone, Debug, PartialEq)]
struct ExternalSearchConfirmation {
    query: String,
}

fn answer_external_search(
    mut sender: Signal<Option<tokio::sync::oneshot::Sender<bool>>>,
    mut request: Signal<Option<ExternalSearchConfirmation>>,
    approved: bool,
) {
    if let Some(sender) = sender.write().take() {
        let _ = sender.send(approved);
    }
    request.set(None);
}

/// Everything one turn needs beyond the conversation state.
struct TurnCtx {
    client: kube::Client,
    discovery: crate::discovery::DiscoveryCache,
    integration_versions: podscope_integrations::VersionCache,
    settings: AiSettings,
    cluster_id: String,
    namespaces: Vec<String>,
    nav_history: Vec<String>,
    /// (kind, name, namespace) of the attached resource chip, if any.
    resource: Option<(String, String, Option<String>)>,
}

/// Cap on tool rounds per turn (keeps an agent from looping forever).
const MAX_TOOL_ROUNDS: usize = 24;

/// Run one user turn: stream the reply, execute any tool calls, feed the
/// results back, repeat until the model stops calling tools. Updates the
/// conversation, stream-text, busy and cancel signals as it goes and
/// persists the wire history at the end.
#[allow(clippy::too_many_arguments)]
async fn send_turn(
    turn: TurnCtx,
    user_text: String,
    instruction: Option<String>,
    mut conv: Signal<(Vec<Msg>, Vec<WireMessage>)>,
    mut stream_text: Signal<String>,
    mut busy: Signal<bool>,
    mut cancel: Signal<Option<Arc<AtomicBool>>>,
    mut external_confirmation: Signal<Option<ExternalSearchConfirmation>>,
    mut confirmation_sender: Signal<Option<tokio::sync::oneshot::Sender<bool>>>,
    session: Signal<u64>,
    allow_internet_search: bool,
) {
    let TurnCtx {
        client,
        discovery,
        integration_versions,
        settings: sett,
        cluster_id,
        namespaces,
        nav_history,
        resource,
    } = turn;

    // The signals show another conversation once the session has changed, so
    // this turn must not touch them any more.
    let own_session = *session.peek();
    let left = move || *session.peek() != own_session;

    let cancel_flag = Arc::new(AtomicBool::new(false));
    cancel.set(Some(cancel_flag.clone()));
    busy.set(true);

    // Record the user message and, for a seeded command, its
    // instruction as a system message right after it.
    {
        let mut c = conv.write();
        for earlier in &mut c.1 {
            earlier.provider_content = None;
        }
        c.0.push(Msg::User {
            text: user_text.clone(),
        });
        c.1.push(WireMessage::user(&user_text));
        if let Some(instr) = &instruction {
            c.1.push(WireMessage::system(instr.clone()));
        }
    }

    let resolved = ai::resolve(&sett);
    let Some(model) = resolved.models.first().cloned() else {
        let mut c = conv.write();
        c.0.push(Msg::Error {
            text: "No AI provider configured. Open the AI settings and add a model.".to_string(),
        });
        busy.set(false);
        cancel.set(None);
        return;
    };

    let run_id = ai::register_run(&cluster_id, &user_text, sett.chat_mode, cancel_flag.clone());
    let http = ai::http_client();
    let tools: Vec<ai::ToolSpec> = crate::ai_tools::tool_specs_for_chat(
        allow_internet_search && sett.chat_mode == ChatMode::Agent,
    )
    .into_iter()
    .map(|tool| ai::ToolSpec {
        name: tool.name,
        description: tool.description,
        parameters: tool.parameters,
    })
    .collect();

    let mut rounds = 0usize;
    loop {
        if cancel_flag.load(Ordering::Relaxed) {
            break;
        }
        rounds += 1;
        if rounds > MAX_TOOL_ROUNDS {
            let mut c = conv.write();
            c.0.push(Msg::Error {
                text: format!("Stopped after {MAX_TOOL_ROUNDS} tool rounds."),
            });
            break;
        }

        // The directive + implicit context are rebuilt every round (the
        // user may have navigated while the agent was working).
        let res_ref = resource.as_ref().map(|(kind, name, ns)| ResourceRef {
            kind: kind.as_str(),
            name: name.as_str(),
            namespace: ns.as_deref(),
        });
        let ctx = ChatContext {
            cluster_id: &cluster_id,
            resource_kind: None,
            resource: res_ref.as_ref(),
            namespaces: &namespaces,
            nav_history: &nav_history,
        };
        let system = ai_prompts::build_system(sett.chat_mode, &resolved.system_prompt, &ctx);
        let mut messages = vec![WireMessage::system(system)];
        messages.extend(ai::trim_to_context(
            conv.read().1.clone(),
            resolved.context_window,
        ));

        // Stream one assistant response, collecting text + tool calls.
        let acc = Arc::new(Mutex::new(Vec::<ToolCallAcc>::new()));
        let acc_in = acc.clone();
        let mut provider_content = None;
        let mut cut_off = false;
        let stream_in = stream_text;
        let stream_result = ai::stream_chat(
            &http,
            &resolved,
            &model,
            &messages,
            &tools,
            &cancel_flag,
            |ev| match ev {
                AiEvent::Content(blocks) => provider_content = Some(blocks),
                AiEvent::CutOff => cut_off = true,
                AiEvent::Text(t) if !left() => {
                    let mut s = stream_in;
                    s.set(s() + &t);
                }
                AiEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                } => {
                    if let Ok(mut v) = acc_in.lock() {
                        while v.len() <= index {
                            v.push(ToolCallAcc::default());
                        }
                        let a = &mut v[index];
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
                        a.arguments.push_str(&arguments);
                    }
                }
                AiEvent::Text(_) | AiEvent::Done => {}
            },
        )
        .await;

        if left() {
            ai::finish_run(run_id);
            return;
        }

        let text_acc = stream_text();
        stream_text.set(String::new());

        if let Err(e) = stream_result {
            let mut c = conv.write();
            c.0.push(Msg::Error {
                text: format!("{e:#}"),
            });
            break;
        }

        let mut calls: Vec<ToolCall> = acc
            .lock()
            .map(|v| {
                v.iter()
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
            })
            .unwrap_or_default();

        if cut_off {
            // The arguments of the last call may be incomplete.
            calls.clear();
        }

        // Finalise the assistant turn in both views.
        {
            let mut c = conv.write();
            if !text_acc.is_empty() {
                c.0.push(Msg::Assistant {
                    text: text_acc.clone(),
                });
            }
            for call in &calls {
                c.0.push(Msg::ToolCall {
                    name: call.name.clone(),
                    args: call.arguments.clone(),
                });
            }
            if !text_acc.is_empty() || !calls.is_empty() {
                if calls.is_empty() {
                    c.1.push(WireMessage::assistant(text_acc));
                } else {
                    let mut reply = WireMessage::assistant_tools(text_acc, calls.clone());
                    reply.provider_content = provider_content;
                    c.1.push(reply);
                }
            }
            if cut_off {
                c.0.push(Msg::Error {
                    text: "The answer reached the output limit. Ask for a shorter one, or raise \
                           \"Max output tokens\" in the AI settings."
                        .to_string(),
                });
            }
        }

        if calls.is_empty() || cancel_flag.load(Ordering::Relaxed) {
            break;
        }

        // Execute tool calls in order. External web search pauses for explicit
        // user confirmation before any query leaves this machine.
        for call in &calls {
            if cancel_flag.load(Ordering::Relaxed) {
                break;
            }
            let args: Value = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
            let result = if call.name == "internet_search" {
                if !allow_internet_search {
                    Err(anyhow!(
                        "Internet search is only available in a visible Agent conversation."
                    ))
                } else if let Some(query) = args.get("query").and_then(Value::as_str) {
                    let (sender, receiver) = tokio::sync::oneshot::channel();
                    external_confirmation.set(Some(ExternalSearchConfirmation {
                        query: query.to_string(),
                    }));
                    confirmation_sender.set(Some(sender));
                    let mut receiver = receiver;
                    let approved = loop {
                        tokio::select! {
                            result = &mut receiver => break result.unwrap_or(false),
                            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                                if cancel_flag.load(Ordering::Relaxed) {
                                    break false;
                                }
                            }
                        }
                    };
                    if left() {
                        ai::finish_run(run_id);
                        return;
                    }
                    confirmation_sender.set(None);
                    external_confirmation.set(None);
                    if approved {
                        crate::ai_tools::confirmed_internet_search(&args).await
                    } else {
                        Err(anyhow!(
                            "The user declined the Internet search, or the AI run was stopped."
                        ))
                    }
                } else {
                    Err(anyhow!("Internet search requires a query."))
                }
            } else {
                crate::ai_tools::dispatch_read_only(
                    &client,
                    &discovery,
                    &integration_versions,
                    &call.name,
                    &args,
                )
                .await
            };
            if left() {
                ai::finish_run(run_id);
                return;
            }
            let text = crate::ai_tools::tool_result_text(&call.name, result);
            let msg = WireMessage::tool(&call.id, text);
            let ok = !msg.content.starts_with("Error:");
            let mut c = conv.write();
            c.0.push(Msg::ToolResult {
                name: call.name.clone(),
                ok,
                detail: msg.content.clone(),
            });
            c.1.push(msg);
        }
    }

    answer_open_calls(&mut conv.write().1);
    save_conversation(&cluster_id, &conv.read().1);
    ai::finish_run(run_id);
    busy.set(false);
    cancel.set(None);
}

// ---------------------------------------------------------------- component ---

/// The Ask AI drawer. Docked to the right of
/// the main area. It stays mounted while hidden (`open: false`) so an
/// in-flight reply survives closing the drawer.
#[component]
pub fn AiChatDrawer(
    open: bool,
    conn: Option<ClusterConn>,
    context: String,
    namespaces: Vec<String>,
    nav_history: Vec<String>,
    seed: Option<AskAiRequest>,
    background_request: Option<AskAiRequest>,
    prompt_shortcut_request: u64,
    on_close: EventHandler<()>,
) -> Element {
    // Conversation: render view + the wire history that goes back to the API.
    let mut conv = use_signal(|| (Vec::<Msg>::new(), Vec::<WireMessage>::new()));
    let mut stream_text = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut cancel = use_signal(|| None::<Arc<AtomicBool>>);
    // Changes when the conversation on screen is replaced.
    let mut session = use_signal(|| 0u64);
    let external_confirmation = use_signal(|| None::<ExternalSearchConfirmation>);
    let confirmation_sender = use_signal(|| None::<tokio::sync::oneshot::Sender<bool>>);
    let mut input = use_signal(String::new);
    // The attached resource chip (from a seeded command) + its one-shot
    // instruction, sent as a system message right after the next user turn.
    let mut chip = use_signal(|| None::<AskResource>);
    let mut instruction = use_signal(|| None::<String>);
    let sett = use_signal(settings::load_ai);
    let mut show_settings = use_signal(|| false);
    let mut show_what = use_signal(|| false);
    let mut show_prompts = use_signal(|| false);
    let mut show_save_prompt = use_signal(|| false);
    let mut prompt_label = use_signal(String::new);
    // Guards against re-applying the same seed on every render.
    let mut last_seed = use_signal(|| 0u64);
    let mut last_background_request = use_signal(|| 0u64);
    // The context whose conversation is currently loaded.
    let mut loaded_for = use_signal(String::new);

    // Scroll-container handle for the auto-scroll effect (pod-logs pattern).
    let mut view_data = use_signal(|| None::<Rc<MountedData>>);
    let on_view_mount = move |ev: MountedEvent| {
        view_data.set(Some(ev.data()));
    };

    // Stop the reply that is being written and cut it off from the signals.
    let mut end_session = move || {
        session += 1;
        if let Some(flag) = cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        busy.set(false);
        answer_external_search(confirmation_sender, external_confirmation, false);
        stream_text.set(String::new());
    };

    // Switching cluster tabs swaps the conversation; an in-flight reply
    // belongs to the previous context, so it ends here. `use_reactive` turns
    // the (non-reactive) context prop into an effect dependency so the
    // effect re-runs when the front tab changes.
    use_effect(use_reactive((&context,), move |(ctx,)| {
        if *loaded_for.peek() != ctx {
            if *busy.peek() {
                let mut wire = conv.peek().1.clone();
                answer_open_calls(&mut wire);
                if !stream_text.peek().is_empty() {
                    wire.push(WireMessage::assistant(stream_text.peek().clone()));
                }
                save_conversation(&loaded_for.peek(), &wire);
            }
            end_session();
            let (msgs, wire) = load_conversation(&ctx);
            conv.set((msgs, wire));
            input.set(String::new());
            chip.set(None);
            instruction.set(None);
            loaded_for.set(ctx);
        }
    }));

    // A freshly seeded command pre-fills the input, attaches its resource
    // chip and keeps its instruction for the next send. Reactive on the
    // seed prop so re-running the same command (a new id) re-seeds.
    use_effect(use_reactive((&seed,), move |(s,)| {
        if let Some(s) = s {
            if s.id > last_seed() {
                last_seed.set(s.id);
                input.set(s.message.clone());
                if let Some(r) = s.resource.clone() {
                    chip.set(Some(r));
                }
                instruction.set(s.instruction.clone());
            }
        }
    }));

    use_effect(use_reactive(
        (&prompt_shortcut_request,),
        move |(request,)| {
            if request > 0 {
                show_prompts.set(true);
            }
        },
    ));

    // Keep the newest message in view.
    use_effect(move || {
        let _ = busy();
        let _ = stream_text.read().len();
        let Some(data) = view_data.read().clone() else {
            return;
        };
        spawn(async move {
            if let Ok(size) = data.get_scroll_size().await {
                let _ = data
                    .scroll(
                        PixelsVector2D::new(0.0, size.height),
                        ScrollBehavior::Instant,
                    )
                    .await;
            }
        });
    });

    let set_mode = move |mode: ChatMode| change_ai_settings(sett, |s| s.chat_mode = mode);
    let on_stop = move || {
        if let Some(flag) = cancel() {
            flag.store(true, Ordering::Relaxed);
        }
    };
    let ctx_for_clear = context.clone();
    let on_clear = move |_| {
        end_session();
        conv.set((Vec::new(), Vec::new()));
        save_conversation(&ctx_for_clear, &[]);
    };
    let start_save_prompt = move |_| {
        if input.read().trim().is_empty() {
            return;
        }
        prompt_label.set(String::new());
        show_prompts.set(false);
        show_save_prompt.set(true);
    };
    let cancel_save_prompt = move |_| show_save_prompt.set(false);
    let save_prompt = {
        move |_| {
            let label = prompt_label.read().trim().to_string();
            let prompt = input.read().trim().to_string();
            if label.is_empty() || prompt.is_empty() {
                return;
            }
            change_ai_settings(sett, |s| {
                s.prompt_shortcuts
                    .retain(|shortcut| shortcut.label != label);
                s.prompt_shortcuts.push(PromptShortcut { label, prompt });
                if s.prompt_shortcuts.len() > 20 {
                    s.prompt_shortcuts.remove(0);
                }
            });
            show_save_prompt.set(false);
        }
    };

    // The two send paths (Enter in the textarea, the send button) each need
    // their own owned copy of the non-Copy turn inputs.
    let send_args = SendArgs {
        conn: conn.clone(),
        context: context.clone(),
        namespaces: namespaces.clone(),
        nav_history: nav_history.clone(),
    };
    let sa_enter = send_args.clone();
    let sa_button = send_args.clone();
    let background_send = send_args.clone();
    use_effect(use_reactive((&background_request,), move |(request,)| {
        if let Some(request) = request {
            if request.id > last_background_request() {
                last_background_request.set(request.id);
                input.set(request.message.clone());
                chip.set(request.resource.clone());
                instruction.set(request.instruction.clone());
                background_send.send(
                    input,
                    busy,
                    instruction,
                    chip,
                    sett,
                    conv,
                    stream_text,
                    cancel,
                    external_confirmation,
                    confirmation_sender,
                    session,
                    false,
                );
            }
        }
    }));

    let open_cls = if open {
        "chat-drawer"
    } else {
        "chat-drawer chat-hidden"
    };
    let busy_value = busy();
    let conv_msgs = conv.read().0.clone();
    let streaming = stream_text();
    let chip_value = chip.read().clone();
    let mode = sett.read().chat_mode;
    let configured = ai::is_configured(&sett.read());
    let show_settings_value = show_settings();
    let show_what_value = show_what();
    let external_confirmation_value = external_confirmation.read().clone();
    let connected = conn.is_some();
    let input_value = input();
    let prompt_shortcuts = sett.read().prompt_shortcuts.clone();
    let welcome = welcome_text(configured);
    let pinging_label = if busy_value {
        "Stop generating"
    } else {
        "Send"
    };

    // "What the AI can see" disclosure, precomputed (no printf in rsx).
    let what_namespaces = if namespaces.is_empty() {
        "none (all namespaces)".to_string()
    } else {
        namespaces.join(", ")
    };
    let what_resource = match chip_value.as_ref() {
        Some(c) => match &c.namespace {
            Some(ns) => format!("{} \"{}\" in \"{}\"", c.kind, c.name, ns),
            None => format!("{} \"{}\" (cluster-scoped)", c.kind, c.name),
        },
        None => "none attached".to_string(),
    };
    let what_pages = if nav_history.is_empty() {
        "none yet".to_string()
    } else {
        nav_history.join(" → ")
    };

    rsx! {
        crate::ui::resizable_panel::ResizablePanel { kind: crate::settings::PanelKind::Ai, class: open_cls.to_string(),
            div { class: "chat-header",
                div { class: "chat-title",
                    AssistantIcon { size: 17 }
                    span { "Podscope AI" }
                }
                div { class: "chat-mode",
                    button {
                        class: if mode == ChatMode::Ask { "chat-mode-btn active" } else { "chat-mode-btn" },
                        title: "Conversational help about your cluster",
                        onclick: move |_| set_mode(ChatMode::Ask),
                        "Ask"
                    }
                    button {
                        class: if mode == ChatMode::Agent { "chat-mode-btn active" } else { "chat-mode-btn" },
                        title: ChatMode::agent_tooltip(),
                        onclick: move |_| set_mode(ChatMode::Agent),
                        "Agent"
                    }
                }
                div { class: "toolbar-spacer" }
                button {
                    class: "chat-icon-btn",
                    title: "What the AI can see",
                    onclick: move |_| show_what.toggle(),
                    "ⓘ"
                }
                button {
                    class: "chat-icon-btn",
                    title: "AI settings",
                    onclick: move |_| show_settings.set(true),
                    "⚙"
                }
                button {
                    class: "chat-icon-btn",
                    title: "New chat",
                    disabled: busy_value,
                    onclick: on_clear,
                    "✚"
                }
                button {
                    class: "chat-icon-btn",
                    title: "Close",
                    onclick: move |_| on_close.call(()),
                    "✕"
                }
            }
            if show_what_value {
                div { class: "chat-what",
                    div { class: "chat-what-title", "What the AI can see" }
                    div { class: "chat-what-row",
                        span { class: "chat-what-k", "Cluster" }
                        span { "{context}" }
                    }
                    div { class: "chat-what-row",
                        span { class: "chat-what-k", "Namespaces" }
                        span { "{what_namespaces}" }
                    }
                    div { class: "chat-what-row",
                        span { class: "chat-what-k", "Resource" }
                        span { "{what_resource}" }
                    }
                    div { class: "chat-what-row",
                        span { class: "chat-what-k", "Recent pages" }
                        span { "{what_pages}" }
                    }
                    div { class: "chat-what-note",
                        "The AI can run read-only cluster tools (list/get resources, events, logs, metrics, CRDs) and cost estimates. It cannot change anything."
                    }
                }
            }
            if let Some(request) = external_confirmation_value {
                div { class: "modal-backdrop", onclick: move |_| answer_external_search(confirmation_sender, external_confirmation, false) }
                div { class: "modal external-search-confirmation",
                    div { class: "modal-title", "Allow Internet search?" }
                    div { class: "modal-text",
                        "The query will be sent to DuckDuckGo, and up to five public HTTPS pages from the results may be fetched. This does not send your kubeconfig or cluster credentials."
                    }
                    div { class: "external-search-query", "{request.query}" }
                    div { class: "modal-buttons",
                        button {
                            class: "btn",
                            onclick: move |_| answer_external_search(confirmation_sender, external_confirmation, false),
                            "Don't search"
                        }
                        button {
                            class: "btn primary",
                            onclick: move |_| answer_external_search(confirmation_sender, external_confirmation, true),
                            "Search the web"
                        }
                    }
                }
            }
            div { class: "chat-scroll", onmounted: on_view_mount,
                if conv_msgs.is_empty() && !busy_value {
                    div { class: "chat-welcome",
                        div { class: "chat-welcome-icon", AssistantIcon { size: 44 } }
                        div { class: "chat-welcome-text", "{welcome}" }
                        if !configured {
                            button {
                                class: "btn primary",
                                onclick: move |_| show_settings.set(true),
                                "Configure AI provider"
                            }
                        }
                    }
                }
                for m in conv_msgs {
                    {render_msg(&m)}
                }
                if busy_value {
                    div { class: "chat-msg chat-assistant",
                        if streaming.is_empty() {
                            div { class: "chat-thinking", "Thinking…" }
                        } else {
                            Markdown { text: streaming }
                        }
                    }
                }
            }
            div { class: "chat-input",
                if !connected {
                    div { class: "chat-notice",
                        "Cluster disconnected — the AI's tools need a connection."
                    }
                }
                if let Some(c) = chip_value.as_ref() {
                    div { class: "chat-chip",
                        span { class: "chat-chip-kind", "{c.kind}" }
                        span { class: "chat-chip-name", "{c.name}" }
                        if let Some(ns) = c.namespace.as_ref() {
                            span { class: "chat-chip-ns", "{ns}" }
                        }
                        button {
                            class: "chat-chip-x",
                            title: "Detach resource",
                            onclick: move |_| chip.set(None),
                            "✕"
                        }
                    }
                }
                div { class: "chat-prompt-tools",
                    button {
                        class: "chat-prompt-toggle",
                        title: "Insert a saved prompt",
                        disabled: prompt_shortcuts.is_empty(),
                        onclick: move |_| show_prompts.set(!show_prompts()),
                        "Prompts"
                        if !prompt_shortcuts.is_empty() {
                            span { class: "chat-prompt-count", "{prompt_shortcuts.len()}" }
                        }
                    }
                    button {
                        class: "chat-prompt-save",
                        title: "Save the current draft as a prompt shortcut",
                        disabled: input_value.trim().is_empty() || busy_value,
                        onclick: start_save_prompt,
                        "Save draft"
                    }
                    if show_prompts() {
                        div { class: "chat-prompt-menu",
                            div { class: "chat-prompt-menu-title", "Saved prompt shortcuts" }
                            for shortcut in prompt_shortcuts.clone() {
                                {
                                    let label = shortcut.label.clone();
                                    let prompt = shortcut.prompt.clone();
                                    let remove_label = shortcut.label.clone();
                                    let remove_prompt = shortcut.prompt.clone();
                                    rsx! {
                                        div { key: "{label}", class: "chat-prompt-entry",
                                            button {
                                                class: "chat-prompt-select",
                                                title: "{prompt}",
                                                onclick: move |_| {
                                                    input.set(prompt.clone());
                                                    show_prompts.set(false);
                                                },
                                                span { class: "chat-prompt-label", "{label}" }
                                                span { class: "chat-prompt-preview", "{prompt}" }
                                            }
                                            button {
                                                class: "chat-prompt-remove",
                                                title: "Remove prompt shortcut",
                                                onclick: {
                                                    move |_| {
                                                        change_ai_settings(sett, |s| {
                                                            s.prompt_shortcuts.retain(|shortcut| {
                                                                shortcut.label != remove_label
                                                                    || shortcut.prompt != remove_prompt
                                                            });
                                                        });
                                                    }
                                                },
                                                "✕"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "chat-input-row",
                    TextBox {
                        text: input,
                        label: "Message",
                        class: "chat-textarea",
                        placeholder: "Ask anything",
                        disabled: !connected,
                        on_enter: move |_| {
                            sa_enter.send(
                                input, busy, instruction, chip, sett,
                                conv, stream_text, cancel,
                                external_confirmation, confirmation_sender, session,
                                open,
                            );
                        },
                    }
                    button {
                        class: "chat-send",
                        title: "{pinging_label}",
                        disabled: (!connected || input_value.trim().is_empty()) && !busy_value,
                        onclick: {
                            move |_| {
                                if busy_value {
                                    on_stop();
                                } else {
                                    sa_button.send(
                                        input, busy, instruction, chip, sett,
                                        conv, stream_text, cancel,
                                        external_confirmation, confirmation_sender, session,
                                        open,
                                    );
                                }
                            }
                        },
                        if busy_value { "■" } else { "➤" }
                    }
                }
                div { class: "chat-disclaimer",
                    "AI answers can be wrong. Check them before changing anything."
                }
            }
        }
        if show_save_prompt() {
            div { class: "modal-backdrop", onclick: cancel_save_prompt }
            div { class: "modal prompt-shortcut-modal",
                div { class: "modal-title", "Save prompt shortcut" }
                div { class: "ai-field",
                    label { "Shortcut name" }
                    input {
                        class: "ai-input",
                        value: "{prompt_label()}",
                        placeholder: "e.g. Investigate this workload",
                        autofocus: true,
                        oninput: move |ev: FormEvent| prompt_label.set(ev.value()),
                    }
                }
                div { class: "modal-text prompt-shortcut-preview",
                    "This saves the current draft so you can insert it into another conversation."
                    pre { "{input_value}" }
                }
                div { class: "modal-buttons",
                    button { class: "btn", onclick: cancel_save_prompt, "Cancel" }
                    button {
                        class: "btn primary",
                        disabled: prompt_label().trim().is_empty() || input_value.trim().is_empty(),
                        onclick: save_prompt,
                        "Save shortcut"
                    }
                }
            }
        }
        if show_settings_value {
            SettingsModal {
                initial: sett(),
                on_close: move |_| show_settings.set(false),
                on_save: {
                    let mut sett = sett;
                    move |s: AiSettings| {
                        sett.set(s);
                        show_settings.set(false);
                    }
                },
            }
        }
    }
}

/// Composer for prompts that run in the background. The model runs in the
/// hidden Ask AI host, so progress and cancellation appear in Processes.
#[component]
pub fn BackgroundPromptModal(
    shortcuts: Vec<PromptShortcut>,
    commands: Vec<settings::BackgroundPrompt>,
    enabled: bool,
    disabled_reason: String,
    on_run: EventHandler<String>,
    on_save_command: EventHandler<(Option<String>, String, String, bool)>,
    on_delete_command: EventHandler<String>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut prompt = use_signal(String::new);
    let mut label = use_signal(String::new);
    let mut selected_id = use_signal(|| None::<String>);
    let select_shortcuts = shortcuts.clone();
    let mut prompt_from_select = prompt;
    let selected_prompt = move |ev: FormEvent| {
        if let Ok(index) = ev.value().parse::<usize>() {
            if let Some(shortcut) = select_shortcuts.get(index) {
                prompt_from_select.set(shortcut.prompt.clone());
                label.set(shortcut.label.clone());
                selected_id.set(None);
            }
        }
    };
    let select_commands = commands.clone();
    let load_command = move |ev: FormEvent| {
        if let Some(command) = select_commands.iter().find(|item| item.id == ev.value()) {
            selected_id.set(Some(command.id.clone()));
            label.set(command.label.clone());
            prompt.set(command.prompt.clone());
        } else {
            selected_id.set(None);
        }
    };
    let save = {
        let prompt = prompt;
        let label = label;
        let selected_id = selected_id;
        move |pin: bool| {
            on_save_command.call((
                selected_id.read().clone(),
                label.read().trim().to_string(),
                prompt.read().trim().to_string(),
                pin,
            ));
        }
    };
    let run = {
        let prompt = prompt;
        move |_| on_run.call(prompt.read().trim().to_string())
    };
    let prompt_value = prompt.read().clone();
    let label_value = label.read().clone();
    let selected_id_value = selected_id.read().clone().unwrap_or_default();
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_cancel.call(()) }
        div { class: "modal background-prompt-modal",
            div { class: "modal-title", "Ask AI: Run Prompt in Background" }
            div { class: "modal-text",
                "The answer will appear in Background Processes. You can stop the run from the status bar."
            }
            if !commands.is_empty() {
                label { class: "background-prompt-label", "Saved background commands" }
                select {
                    class: "background-prompt-select",
                    value: "{selected_id_value}",
                    onchange: load_command,
                    option { value: "", "Choose a command to edit…" }
                    for command in commands.iter() {
                        option { value: "{command.id}", "{command.label}" }
                    }
                }
            }
            if !shortcuts.is_empty() {
                label { class: "background-prompt-label", "Insert a saved Ask AI prompt" }
                select {
                    class: "background-prompt-select",
                    value: "",
                    onchange: selected_prompt,
                    option { value: "", "Choose a prompt…" }
                    for (index, shortcut) in shortcuts.iter().enumerate() {
                        option { value: "{index}", "{shortcut.label}" }
                    }
                }
            }
            label { class: "background-prompt-label", "Command name" }
            input {
                class: "background-prompt-select",
                placeholder: "e.g. Check cluster health",
                value: "{label_value}",
                oninput: move |ev: FormEvent| label.set(ev.value()),
            }
            TextBox {
                text: prompt,
                label: "Prompt",
                class: "background-prompt-textarea",
                placeholder: "What should the AI investigate?",
            }
            if !enabled {
                div { class: "dialog-error", "{disabled_reason}" }
            }
            div { class: "modal-buttons background-prompt-actions",
                if let Some(id) = selected_id.read().clone() {
                    button {
                        class: "btn",
                        onclick: {
                            let mut selected_id = selected_id;
                            let mut label = label;
                            let mut prompt = prompt;
                            move |_| {
                                on_delete_command.call(id.clone());
                                selected_id.set(None);
                                label.set(String::new());
                                prompt.set(String::new());
                            }
                        },
                        "Delete command"
                    }
                }
                button {
                    class: "btn",
                    disabled: label_value.trim().is_empty() || prompt_value.trim().is_empty(),
                    onclick: move |_| save(false),
                    "Save command"
                }
                button {
                    class: "btn",
                    disabled: label_value.trim().is_empty() || prompt_value.trim().is_empty(),
                    onclick: move |_| save(true),
                    "Save & Pin"
                }
                button { class: "btn", onclick: move |_| on_cancel.call(()), "Cancel" }
                button {
                    class: "btn primary",
                    disabled: !enabled || prompt_value.trim().is_empty(),
                    onclick: run,
                    "Run in Background"
                }
            }
        }
    }
}

/// The non-Copy inputs a send needs, cloned once per render so both send
/// paths (Enter, button) can own a copy.
#[derive(Clone)]
struct SendArgs {
    conn: Option<ClusterConn>,
    context: String,
    namespaces: Vec<String>,
    nav_history: Vec<String>,
}

impl SendArgs {
    #[allow(clippy::too_many_arguments)]
    fn send(
        &self,
        mut input: Signal<String>,
        busy: Signal<bool>,
        mut instruction: Signal<Option<String>>,
        chip: Signal<Option<AskResource>>,
        sett: Signal<AiSettings>,
        conv: Signal<(Vec<Msg>, Vec<WireMessage>)>,
        stream_text: Signal<String>,
        cancel: Signal<Option<Arc<AtomicBool>>>,
        external_confirmation: Signal<Option<ExternalSearchConfirmation>>,
        confirmation_sender: Signal<Option<tokio::sync::oneshot::Sender<bool>>>,
        session: Signal<u64>,
        allow_internet_search: bool,
    ) {
        let text = input.read().trim().to_string();
        if text.is_empty() || busy() {
            return;
        }
        let Some(conn) = self.conn.clone() else {
            return;
        };
        input.set(String::new());
        let instr = instruction.take();
        let resource = chip.read().clone().map(|c| (c.kind, c.name, c.namespace));
        let turn = TurnCtx {
            client: conn.client,
            discovery: conn.discovery,
            integration_versions: conn.integration_versions,
            settings: sett.read().clone(),
            cluster_id: self.context.clone(),
            namespaces: self.namespaces.clone(),
            nav_history: self.nav_history.clone(),
            resource,
        };
        spawn(send_turn(
            turn,
            text,
            instr,
            conv,
            stream_text,
            busy,
            cancel,
            external_confirmation,
            confirmation_sender,
            session,
            allow_internet_search,
        ));
    }
}

/// The welcome line, or what to do first when no model is set up.
fn welcome_text(configured: bool) -> &'static str {
    if configured {
        "Ask about anything in this cluster: a failing pod, a noisy log, or where the money goes."
    } else {
        "No model is connected yet. Add a provider in the AI settings, then ask questions about the cluster you have open. Answers can be wrong, so check them before acting."
    }
}

/// One conversation entry, as rendered.
fn render_msg(m: &Msg) -> Element {
    match m {
        Msg::User { text } => rsx! {
            div { class: "chat-msg chat-user",
                div { class: "chat-role", "You" }
                div { class: "chat-bubble", "{text}" }
                CopyButton { text: text.clone() }
            }
        },
        Msg::Assistant { text } => rsx! {
            div { class: "chat-msg chat-assistant",
                Markdown { text: text.clone() }
                CopyButton { text: text.clone() }
            }
        },
        Msg::ToolCall { name, args } => rsx! {
            details { class: "chat-tool",
                summary { "⚙ {name}" }
                if !args.trim().is_empty() && args.trim() != "{}" {
                    pre { class: "chat-tool-body", "{args}" }
                }
            }
        },
        Msg::ToolResult { name, ok, detail } => {
            let cls = if *ok {
                "chat-tool chat-tool-ok"
            } else {
                "chat-tool chat-tool-err"
            };
            let mark = if *ok { "✓" } else { "✗" };
            rsx! {
                details { class: "{cls}",
                    summary { "{mark} {name}" }
                    pre { class: "chat-tool-body", "{detail}" }
                }
            }
        }
        Msg::Error { text } => rsx! {
            div { class: "chat-msg chat-error", "{text}" }
        },
    }
}

/// Hover-revealed copy button for a chat message; the tooltip flips to
/// "Copied" for a moment. Uses the native Win32 clipboard via
/// arboard (the WebView's own clipboard API needs a permission prompt we'd
/// rather not deal with).
#[component]
fn CopyButton(text: String) -> Element {
    let mut copied = use_signal(|| false);
    rsx! {
        button {
            class: "chat-copy",
            title: {
                if copied() { "Copied" } else { "Copy message" }
            },
            onclick: move |_| {
                let ok = match arboard::Clipboard::new() {
                    Ok(mut cb) => cb.set_text(text.clone()).is_ok(),
                    Err(_) => false,
                };
                if ok {
                    copied.set(true);
                    spawn(async move {
                        tokio::time::sleep(tokio::time::Duration::from_millis(1500))
                            .await;
                        copied.set(false);
                    });
                }
            },
            "Copy"
        }
    }
}

// ---------------------------------------------------------- settings modal ---

/// One labelled text input in the settings modal.
#[component]
fn AiField(
    label: String,
    value: String,
    placeholder: String,
    secret: bool,
    on_change: EventHandler<String>,
) -> Element {
    rsx! {
        div { class: "ai-field",
            label { "{label}" }
            input {
                class: "ai-input",
                r#type: if secret { "password" } else { "text" },
                placeholder: "{placeholder}",
                value: "{value}",
                oninput: move |ev: FormEvent| on_change.call(ev.value()),
            }
        }
    }
}

/// One labelled textarea (the custom system prompt).
#[component]
fn AiTextArea(
    label: String,
    value: String,
    placeholder: String,
    on_change: EventHandler<String>,
) -> Element {
    let text = use_signal(|| value);
    rsx! {
        div { class: "ai-field",
            label { "{label}" }
            TextBox {
                text,
                label: label.clone(),
                class: "ai-input ai-textarea",
                placeholder,
                rows: 3,
                on_input: on_change,
            }
        }
    }
}

/// The AI settings modal. Edits a draft copy; Save persists it, the keys in
/// Windows Credential Manager and the rest in settings.json, and hands the
/// result back; "Test connection" runs the ping.
#[component]
fn SettingsModal(
    initial: AiSettings,
    on_close: EventHandler<()>,
    on_save: EventHandler<AiSettings>,
) -> Element {
    let before = initial.clone();
    let mut draft = use_signal(move || initial.clone());
    let mut ping = use_signal(|| None::<(bool, String)>);
    let mut pinging = use_signal(|| false);
    let mut cli_confirm = use_signal(|| false);
    let mut cli_status = use_signal(|| None::<(bool, String)>);
    let mcp_config = crate::mcp_server::client_config_json();

    let request_cli_launch = move |_| {
        cli_status.set(None);
        cli_confirm.set(true);
    };
    let launch_cli = move |_| {
        let executable = draft.read().ai_cli_executable.clone();
        match crate::ai_cli::launch_in_terminal(&executable) {
            Ok(()) => cli_status.set(Some((true, "Windows Terminal opened.".to_string()))),
            Err(error) => cli_status.set(Some((false, format!("{error:#}")))),
        }
        cli_confirm.set(false);
    };

    let on_ping = {
        move |_| {
            if pinging() {
                return;
            }
            pinging.set(true);
            ping.set(None);
            let s = draft.read().clone();
            spawn(async move {
                let result = ai::test_connection(&ai::http_client(), &s).await;
                pinging.set(false);
                match result {
                    Ok(()) => ping.set(Some((true, "Connection successful".to_string()))),
                    Err(e) => ping.set(Some((false, format!("{e:#}")))),
                }
            });
        }
    };

    let on_save_click = {
        move |_| {
            // Only what this dialog edits.
            let saved = settings::load_ai();
            let s = AiSettings {
                chat_mode: saved.chat_mode,
                prompt_shortcuts: saved.prompt_shortcuts,
                background_prompts: saved.background_prompts,
                ..draft.read().clone()
            };
            settings::save_ai(&s);
            if let Err(e) = settings::save_ai_keys(&before, &s) {
                ping.set(Some((false, format!("The API key was not saved. {e}"))));
                return;
            }
            on_save.call(s);
        }
    };

    let d = draft();
    let provider = d.provider;
    let provider_value = match provider {
        ProviderKind::Anthropic => "anthropic",
        ProviderKind::OpenAiCompatible => "openai",
    };
    let ping_value = ping();
    let pinging_value = pinging();
    let cli_confirm_value = cli_confirm();
    let cli_status_value = cli_status();

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        div { class: "modal ai-modal",
            div { class: "modal-title", "AI settings" }
            div { class: "modal-text",
                "Bring your own key: conversations go directly to the provider below. Keys are stored in Windows Credential Manager and sent nowhere else."
            }
            div { class: "ai-field",
                label { "Provider" }
                select {
                    class: "ai-input",
                    value: "{provider_value}",
                    onchange: move |ev: FormEvent| {
                        draft.write().provider = match ev.value().as_str() {
                            "anthropic" => ProviderKind::Anthropic,
                            _ => ProviderKind::OpenAiCompatible,
                        };
                        ping.set(None);
                    },
                    option {
                        value: "openai",
                        selected: provider == ProviderKind::OpenAiCompatible,
                        "OpenAI-compatible (OpenAI, Ollama, LM Studio, vLLM…)"
                    }
                    option {
                        value: "anthropic",
                        selected: provider == ProviderKind::Anthropic,
                        "Anthropic"
                    }
                }
            }
            if provider == ProviderKind::OpenAiCompatible {
                AiField {
                    label: "Base URL".to_string(),
                    value: d.openai.base_url.clone(),
                    placeholder: "https://api.openai.com/v1".to_string(),
                    secret: false,
                    on_change: {
                        let mut draft = draft;
                        let mut ping = ping;
                        move |v: String| {
                            draft.write().openai.base_url = v;
                            ping.set(None);
                        }
                    },
                }
                AiField {
                    label: "API key".to_string(),
                    value: d.openai.api_key.clone(),
                    placeholder: "sk-…".to_string(),
                    secret: true,
                    on_change: {
                        let mut draft = draft;
                        let mut ping = ping;
                        move |v: String| {
                            draft.write().openai.api_key = v;
                            ping.set(None);
                        }
                    },
                }
                AiField {
                    label: "Model IDs (comma-separated)".to_string(),
                    value: d.openai.model_ids.clone(),
                    placeholder: "gpt-4o-mini, o3-mini".to_string(),
                    secret: false,
                    on_change: {
                        let mut draft = draft;
                        let mut ping = ping;
                        move |v: String| {
                            draft.write().openai.model_ids = v;
                            ping.set(None);
                        }
                    },
                }
                details { class: "ai-advanced",
                    summary { "Advanced" }
                    AiField {
                        label: "Temperature".to_string(),
                        value: d.openai.temperature.map(|t| t.to_string()).unwrap_or_default(),
                        placeholder: "provider default".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().openai.temperature = v.trim().parse::<f64>().ok();
                            }
                        },
                    }
                    AiField {
                        label: "Max output tokens".to_string(),
                        value: d.openai.max_output_tokens.map(|t| t.to_string()).unwrap_or_default(),
                        placeholder: "provider default".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().openai.max_output_tokens = v.trim().parse::<u32>().ok();
                            }
                        },
                    }
                    AiField {
                        label: "Context window (tokens)".to_string(),
                        value: d.openai.context_window.map(|t| t.to_string()).unwrap_or_default(),
                        placeholder: "provider default".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().openai.context_window = v.trim().parse::<u32>().ok();
                            }
                        },
                    }
                    AiTextArea {
                        label: "System prompt".to_string(),
                        value: d.openai.system_prompt.clone(),
                        placeholder: "empty = the built-in directive".to_string(),
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().openai.system_prompt = v;
                            }
                        },
                    }
                }
            }
            if provider == ProviderKind::Anthropic {
                AiField {
                    label: "API key".to_string(),
                    value: d.anthropic.api_key.clone(),
                    placeholder: "sk-ant-…".to_string(),
                    secret: true,
                    on_change: {
                        let mut draft = draft;
                        let mut ping = ping;
                        move |v: String| {
                            draft.write().anthropic.api_key = v;
                            ping.set(None);
                        }
                    },
                }
                AiField {
                    label: "Model".to_string(),
                    value: d.anthropic.model.clone(),
                    placeholder: settings::ANTHROPIC_MODEL.to_string(),
                    secret: false,
                    on_change: {
                        let mut draft = draft;
                        let mut ping = ping;
                        move |v: String| {
                            draft.write().anthropic.model = v;
                            ping.set(None);
                        }
                    },
                }
                details { class: "ai-advanced",
                    summary { "Advanced" }
                    AiField {
                        label: "Temperature".to_string(),
                        value: d.anthropic.temperature.map(|t| t.to_string()).unwrap_or_default(),
                        placeholder: "leave empty; current models reject it".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().anthropic.temperature = v.trim().parse::<f64>().ok();
                            }
                        },
                    }
                    AiField {
                        label: "Max output tokens".to_string(),
                        value: d.anthropic.max_output_tokens.map(|t| t.to_string()).unwrap_or_default(),
                        placeholder: "provider default".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().anthropic.max_output_tokens = v.trim().parse::<u32>().ok();
                            }
                        },
                    }
                    AiTextArea {
                        label: "System prompt".to_string(),
                        value: d.anthropic.system_prompt.clone(),
                        placeholder: "empty = the built-in directive".to_string(),
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().anthropic.system_prompt = v;
                            }
                        },
                    }
                }
            }
            details { class: "ai-advanced ai-cli-setup",
                summary { "Launch an AI CLI in Windows Terminal" }
                div { class: "modal-text",
                    "This starts the configured executable in a new terminal window only after you confirm. The value is treated as an executable path/name—not a shell command—and additional arguments are not accepted. Save settings to keep this choice."
                }
                AiField {
                    label: "AI CLI executable".to_string(),
                    value: d.ai_cli_executable.clone(),
                    placeholder: "claude.exe or full path".to_string(),
                    secret: false,
                    on_change: {
                        let mut draft = draft;
                        let mut cli_confirm = cli_confirm;
                        let mut cli_status = cli_status;
                        move |value: String| {
                            draft.write().ai_cli_executable = value;
                            cli_confirm.set(false);
                            cli_status.set(None);
                        }
                    },
                }
                if cli_confirm_value {
                    div { class: "ai-cli-confirm",
                        "Launch {d.ai_cli_executable.trim()} in Windows Terminal?"
                    }
                    div { class: "ai-cli-actions",
                        button { class: "btn", onclick: move |_| cli_confirm.set(false), "Cancel" }
                        button {
                            class: "btn primary",
                            disabled: d.ai_cli_executable.trim().is_empty(),
                            onclick: launch_cli,
                            "Confirm launch"
                        }
                    }
                } else {
                    button {
                        class: "btn ai-cli-launch",
                        disabled: d.ai_cli_executable.trim().is_empty(),
                        onclick: request_cli_launch,
                        "Open in Windows Terminal…"
                    }
                }
                if let Some((ok, message)) = cli_status_value {
                    div { class: if ok { "ai-ping ok" } else { "ai-ping err" }, "{message}" }
                }
            }
            div { class: "ai-mcp-setup",
                div { class: "ai-mcp-title", "MCP server — read-only" }
                div { class: "modal-text",
                    "Add this stdio entry to an MCP client and restart it. Podscope uses the kubeconfig available to the client process and exposes read-only cluster tools; it does not provide cluster mutations or UI-driving commands."
                }
                pre { class: "ai-mcp-config", "{mcp_config}" }
                div { class: "ai-mcp-copy", CopyButton { text: mcp_config.clone() } }
            }
            if let Some((ok, msg)) = ping_value {
                div { class: if ok { "ai-ping ok" } else { "ai-ping err" }, "{msg}" }
            }
            div { class: "modal-buttons",
                button { class: "btn", onclick: move |_| on_close.call(()), "Cancel" }
                button {
                    class: "btn",
                    disabled: pinging_value,
                    onclick: on_ping,
                    if pinging_value { "Testing…" } else { "Test connection" }
                }
                button { class: "btn primary", onclick: on_save_click, "Save" }
            }
        }
    }
}

#[cfg(test)]
mod conversation_compatibility_tests {
    use super::{answer_open_calls, msgs_from_wire, wire_from_json, wire_to_json, Msg};
    use super::{Role, ToolCall, WireMessage};
    use serde_json::json;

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
}
