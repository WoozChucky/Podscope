//! The "Ask AI" chat drawer: profiles with the user's own API key
//! (OpenAI-compatible / Anthropic), Ask and Agent modes, the read-only kube + cost tool loop, the
//! seeded per-resource commands, and per-context conversation persistence.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dioxus::html::events::{MountedEvent, ScrollBehavior};
use dioxus::html::geometry::PixelsVector2D;
use dioxus::prelude::*;
use podscope_core::chat::{
    self, Conversation, ExternalSearchConfirmation, Msg, ToolCallAcc, TurnCtx, MAX_TOOL_ROUNDS,
};
use serde_json::{json, Value};

use crate::ai::{self, AiEvent, ChatMode, ProviderKind};
use crate::app::{AskAiRequest, AskResource};
use crate::k8s::ClusterConn;
use crate::settings::{self, AiSettings, PromptShortcut};
use crate::ui::markdown::Markdown;
use crate::ui::shell::AssistantIcon;
use crate::ui::text_box::TextBox;

/// Change the saved AI settings and show the result.
fn change_ai_settings(mut shown: Signal<AiSettings>, change: impl FnOnce(&mut AiSettings)) {
    shown.set(chat::change_ai_settings(change));
}

// ------------------------------------------------------------------- turn ---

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

/// Run one user turn: stream the reply, execute any tool calls, feed the
/// results back, repeat until the model stops calling tools. Updates the
/// conversation, stream-text, busy and cancel signals as it goes and
/// persists the wire history at the end.
#[allow(clippy::too_many_arguments)]
async fn send_turn(
    turn: TurnCtx,
    user_text: String,
    instruction: Option<String>,
    mut conv: Signal<Conversation>,
    mut stream_text: Signal<String>,
    mut busy: Signal<bool>,
    mut cancel: Signal<Option<Arc<AtomicBool>>>,
    mut external_confirmation: Signal<Option<ExternalSearchConfirmation>>,
    mut confirmation_sender: Signal<Option<tokio::sync::oneshot::Sender<bool>>>,
    session: Signal<u64>,
    allow_internet_search: bool,
) {
    // The signals show another conversation once the session has changed, so
    // this turn must not touch them any more.
    let own_session = *session.peek();
    let left = move || *session.peek() != own_session;

    let cancel_flag = Arc::new(AtomicBool::new(false));
    cancel.set(Some(cancel_flag.clone()));
    busy.set(true);

    chat::record_user_message(&mut conv.write(), &user_text, instruction.as_deref());

    let sett = &turn.settings;
    let resolved = ai::resolve(sett);
    let Some(model) = resolved.models.first().cloned() else {
        let mut c = conv.write();
        c.0.push(chat::no_provider_error());
        busy.set(false);
        cancel.set(None);
        return;
    };

    let run_id = ai::register_run(
        &turn.cluster_id,
        &user_text,
        sett.chat_mode,
        cancel_flag.clone(),
    );
    let http = ai::http_client();
    let tools = chat::chat_tools(sett.chat_mode, allow_internet_search);

    let mut rounds = 0usize;
    loop {
        if cancel_flag.load(Ordering::Relaxed) {
            break;
        }
        rounds += 1;
        if rounds > MAX_TOOL_ROUNDS {
            let mut c = conv.write();
            c.0.push(chat::tool_rounds_error());
            break;
        }

        // The directive + implicit context are rebuilt every round (the
        // user may have navigated while the agent was working).
        let messages = turn.request_messages(&resolved, conv.read().1.clone());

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
                        chat::add_tool_call_delta(&mut v, index, id, name, &arguments);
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

        let mut calls = acc
            .lock()
            .map(|v| chat::finished_tool_calls(&v))
            .unwrap_or_default();

        if cut_off {
            // The arguments of the last call may be incomplete.
            calls.clear();
        }

        // Finalise the assistant turn in both views.
        chat::record_reply(
            &mut conv.write(),
            text_acc,
            &calls,
            provider_content,
            cut_off,
        );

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
                match chat::internet_search_query(&args, allow_internet_search) {
                    Ok(query) => {
                        let (sender, receiver) = tokio::sync::oneshot::channel();
                        external_confirmation.set(Some(ExternalSearchConfirmation {
                            query: query.to_string(),
                        }));
                        confirmation_sender.set(Some(sender));
                        let approved = chat::wait_for_search_answer(receiver, &cancel_flag).await;
                        if left() {
                            ai::finish_run(run_id);
                            return;
                        }
                        confirmation_sender.set(None);
                        external_confirmation.set(None);
                        chat::answered_internet_search(&args, approved).await
                    }
                    Err(e) => Err(e),
                }
            } else {
                crate::ai_tools::dispatch_read_only(
                    &turn.client,
                    &turn.discovery,
                    &turn.integration_versions,
                    &call.name,
                    &args,
                )
                .await
            };
            if left() {
                ai::finish_run(run_id);
                return;
            }
            chat::record_tool_result(&mut conv.write(), call, result);
        }
    }

    chat::answer_open_calls(&mut conv.write().1);
    chat::save_conversation(&turn.cluster_id, &conv.read().1);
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
    let mut conv = use_signal(Conversation::default);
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
                let wire = chat::interrupted_history(conv.peek().1.clone(), &stream_text.peek());
                chat::save_conversation(&loaded_for.peek(), &wire);
            }
            end_session();
            conv.set(chat::load_conversation(&ctx));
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
        conv.set(Conversation::default());
        chat::save_conversation(&ctx_for_clear, &[]);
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
            if !chat::can_save_prompt(&label, &prompt) {
                return;
            }
            change_ai_settings(sett, |s| {
                chat::add_prompt_shortcut(&mut s.prompt_shortcuts, label, prompt)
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
    let welcome = chat::welcome_text(configured);
    let pinging_label = chat::send_label(busy_value);

    // "What the AI can see" disclosure, precomputed (no printf in rsx).
    let what_namespaces = chat::seen_namespaces(&namespaces);
    let what_resource = chat::seen_resource(chip_value.as_ref());
    let what_pages = chat::seen_pages(&nav_history);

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
                        {chat::TOOLS_NOTE}
                    }
                }
            }
            if let Some(request) = external_confirmation_value {
                div { class: "modal-backdrop", onclick: move |_| answer_external_search(confirmation_sender, external_confirmation, false) }
                div { class: "modal external-search-confirmation",
                    div { class: "modal-title", {chat::SEARCH_TITLE} }
                    div { class: "modal-text",
                        {chat::SEARCH_NOTE}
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
                        {chat::DISCONNECTED_NOTE}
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
                                                            chat::remove_prompt_shortcut(
                                                                &mut s.prompt_shortcuts,
                                                                &remove_label,
                                                                &remove_prompt,
                                                            );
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
                        disabled: !chat::send_enabled(connected, &input_value, busy_value),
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
                    {chat::DISCLAIMER}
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
                        disabled: !chat::can_save_prompt(&prompt_label(), &input_value),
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
                    disabled: !chat::can_save_prompt(&label_value, &prompt_value),
                    onclick: move |_| save(false),
                    "Save command"
                }
                button {
                    class: "btn",
                    disabled: !chat::can_save_prompt(&label_value, &prompt_value),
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
        conv: Signal<Conversation>,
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
                if chat::has_arguments(args) {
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
            let mark = chat::result_mark(*ok);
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
        let result = crate::ai_cli::launch_in_terminal(&executable);
        cli_status.set(Some(chat::cli_launch_message(result)));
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
                let result = chat::check_connection(&s).await;
                pinging.set(false);
                ping.set(Some(result));
            });
        }
    };

    let on_save_click = {
        move |_| {
            let draft = draft.read().clone();
            match chat::save_draft(&before, draft) {
                Ok(saved) => on_save.call(saved),
                Err(e) => ping.set(Some((false, e))),
            }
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
                {chat::KEYS_NOTE}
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
                        {chat::provider_label(ProviderKind::OpenAiCompatible)}
                    }
                    option {
                        value: "anthropic",
                        selected: provider == ProviderKind::Anthropic,
                        {chat::provider_label(ProviderKind::Anthropic)}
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
                        value: chat::number_text(d.openai.temperature),
                        placeholder: "provider default".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().openai.temperature = chat::parse_number(&v);
                            }
                        },
                    }
                    AiField {
                        label: "Max output tokens".to_string(),
                        value: chat::number_text(d.openai.max_output_tokens),
                        placeholder: "provider default".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().openai.max_output_tokens = chat::parse_number(&v);
                            }
                        },
                    }
                    AiField {
                        label: "Context window (tokens)".to_string(),
                        value: chat::number_text(d.openai.context_window),
                        placeholder: "provider default".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().openai.context_window = chat::parse_number(&v);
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
                        value: chat::number_text(d.anthropic.temperature),
                        placeholder: "leave empty; current models reject it".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().anthropic.temperature = chat::parse_number(&v);
                            }
                        },
                    }
                    AiField {
                        label: "Max output tokens".to_string(),
                        value: chat::number_text(d.anthropic.max_output_tokens),
                        placeholder: "provider default".to_string(),
                        secret: false,
                        on_change: {
                            let mut draft = draft;
                            move |v: String| {
                                draft.write().anthropic.max_output_tokens = chat::parse_number(&v);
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
                    {chat::CLI_NOTE}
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
                    {chat::MCP_NOTE}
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
