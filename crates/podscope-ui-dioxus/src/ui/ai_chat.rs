//! The "Ask AI" chat drawer and its dialogs, drawn from
//! [`podscope_core::ask_ai`].

use std::rc::Rc;
use std::sync::Arc;

use dioxus::html::events::{MountedEvent, ScrollBehavior};
use dioxus::html::geometry::PixelsVector2D;
use dioxus::prelude::*;
use podscope_core::ask_ai::settings_form::{self, FieldView, SettingsMessage};
use podscope_core::ask_ai::{Around, AskAi, AskMessage as M, Real};
use podscope_core::background_prompts::{self, PromptForm, PromptFormMessage};
use podscope_core::chat::{self, Msg};
use podscope_core::clipboard;

use crate::ai::ProviderKind;
use crate::part::{use_part, Part};
use crate::settings::{BackgroundPrompt, PanelKind, PromptShortcut};
use crate::ui::focus;
use crate::ui::markdown::Markdown;
use crate::ui::resizable_panel::ResizablePanel;
use crate::ui::shell::AssistantIcon;
use crate::ui::text_box::TextBox;

/// A text for a [`TextBox`] that the core keeps too, and can change.
fn use_shared_text(in_core: Memo<String>) -> Signal<String> {
    let mut text = use_signal(|| in_core.peek().clone());
    use_effect(move || {
        let in_core = in_core();
        if *text.peek() != in_core {
            text.set(in_core);
        }
    });
    text
}

/// The Ask AI drawer. Docked to the right of
/// the main area. It stays mounted while hidden, so an
/// in-flight reply survives closing the drawer.
#[component]
pub fn AiChatDrawer(around: Around, on_close: EventHandler<()>) -> Element {
    let first = around.clone();
    let chat = use_part(|| AskAi::new(Arc::new(Real::default()), first), |_, ()| {});
    use_effect(use_reactive((&around,), move |(around,)| {
        chat.send(M::Around(Box::new(around)));
    }));
    let draft = use_memo(move || chat.read().draft().to_string());
    let input = use_shared_text(draft);

    // Scroll-container handle for the auto-scroll effect (pod-logs pattern).
    let mut view_data = use_signal(|| None::<Rc<MountedData>>);
    let on_view_mount = move |ev: MountedEvent| {
        view_data.set(Some(ev.data()));
    };
    // Keep the newest message in view.
    let newest = use_memo(move || chat.read().newest());
    use_effect(move || {
        newest.read();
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

    let model = chat.read();
    let open_cls = if model.is_open() {
        "chat-drawer"
    } else {
        "chat-drawer chat-hidden"
    };
    let busy = model.is_busy();
    let configured = model.is_configured();
    let connected = model.is_connected();
    let shortcuts = model.prompts();

    rsx! {
        ResizablePanel { kind: PanelKind::Ai, class: open_cls.to_string(),
            div { class: "chat-header",
                div { class: "chat-title",
                    AssistantIcon { size: 17 }
                    span { {chat::TITLE} }
                }
                div { class: "chat-mode",
                    for mode in chat::MODES {
                        button {
                            class: if mode == model.mode() { "chat-mode-btn active" } else { "chat-mode-btn" },
                            title: chat::mode_label(mode).1,
                            onclick: move |_| chat.send(M::Mode(mode)),
                            {chat::mode_label(mode).0}
                        }
                    }
                }
                div { class: "toolbar-spacer" }
                button {
                    class: "chat-icon-btn",
                    title: chat::SEEN_TITLE,
                    onclick: move |_| chat.send(M::ToggleSeen),
                    "ⓘ"
                }
                button {
                    class: "chat-icon-btn",
                    title: chat::SETTINGS_TIP,
                    onclick: move |_| chat.send(M::OpenSettings),
                    "⚙"
                }
                button {
                    class: "chat-icon-btn",
                    title: chat::NEW_CHAT_TIP,
                    disabled: busy,
                    onclick: move |_| chat.send(M::NewChat),
                    "✚"
                }
                button {
                    class: "chat-icon-btn",
                    title: chat::CLOSE_TIP,
                    onclick: move |_| on_close.call(()),
                    "✕"
                }
            }
            if model.shows_seen {
                div { class: "chat-what",
                    div { class: "chat-what-title", {chat::SEEN_TITLE} }
                    for (name, value) in model.seen() {
                        div { class: "chat-what-row",
                            span { class: "chat-what-k", "{name}" }
                            span { "{value}" }
                        }
                    }
                    div { class: "chat-what-note",
                        {chat::TOOLS_NOTE}
                    }
                }
            }
            if let Some(query) = model.search_question() {
                div { class: "modal-backdrop", onclick: move |_| chat.send(M::AnswerSearch(false)) }
                div { class: "modal external-search-confirmation",
                    div { class: "modal-title", {chat::SEARCH_TITLE} }
                    div { class: "modal-text",
                        {chat::SEARCH_NOTE}
                    }
                    div { class: "external-search-query", "{query}" }
                    div { class: "modal-buttons",
                        button {
                            class: "btn",
                            onclick: move |_| chat.send(M::AnswerSearch(false)),
                            {chat::DO_NOT_SEARCH}
                        }
                        button {
                            class: "btn primary",
                            onclick: move |_| chat.send(M::AnswerSearch(true)),
                            {chat::SEARCH}
                        }
                    }
                }
            }
            div { class: "chat-scroll", onmounted: on_view_mount,
                if model.is_empty() {
                    div { class: "chat-welcome",
                        div { class: "chat-welcome-icon", AssistantIcon { size: 44 } }
                        div { class: "chat-welcome-text", {chat::welcome_text(configured)} }
                        if !configured {
                            button {
                                class: "btn primary",
                                onclick: move |_| chat.send(M::OpenSettings),
                                {chat::CONFIGURE}
                            }
                        }
                    }
                }
                for m in model.messages() {
                    {render_msg(m)}
                }
                if busy {
                    div { class: "chat-msg chat-assistant",
                        if model.streamed().is_empty() {
                            div { class: "chat-thinking", {chat::THINKING} }
                        } else {
                            Markdown { text: model.streamed().to_string() }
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
                if let Some(c) = model.resource() {
                    div { class: "chat-chip",
                        span { class: "chat-chip-kind", "{c.kind}" }
                        span { class: "chat-chip-name", "{c.name}" }
                        if let Some(ns) = c.namespace.as_ref() {
                            span { class: "chat-chip-ns", "{ns}" }
                        }
                        button {
                            class: "chat-chip-x",
                            title: chat::DETACH_TIP,
                            onclick: move |_| chat.send(M::DetachResource),
                            "✕"
                        }
                    }
                }
                div { class: "chat-prompt-tools",
                    button {
                        class: "chat-prompt-toggle",
                        title: chat::PROMPTS_TIP,
                        disabled: shortcuts.is_empty(),
                        onclick: move |_| chat.send(M::TogglePrompts),
                        {chat::PROMPTS}
                        if !shortcuts.is_empty() {
                            span { class: "chat-prompt-count", "{shortcuts.len()}" }
                        }
                    }
                    button {
                        class: "chat-prompt-save",
                        title: chat::SAVE_DRAFT_TIP,
                        disabled: !model.can_name_draft(),
                        onclick: move |_| chat.send(M::NameDraft),
                        {chat::SAVE_DRAFT}
                    }
                    if model.shows_prompts {
                        div { class: "chat-prompt-menu",
                            div { class: "chat-prompt-menu-title", {chat::PROMPTS_TITLE} }
                            for shortcut in shortcuts.iter().cloned() {
                                PromptEntry { key: "{shortcut.label}", chat, shortcut }
                            }
                        }
                    }
                }
                div { class: "chat-input-row",
                    TextBox {
                        text: input,
                        label: chat::INPUT_LABEL,
                        class: "chat-textarea",
                        placeholder: chat::INPUT_PLACEHOLDER,
                        disabled: !connected,
                        on_input: move |text| chat.send(M::Draft(text)),
                        on_enter: move |_| chat.send(M::Send),
                    }
                    button {
                        class: "chat-send",
                        title: chat::send_label(busy),
                        disabled: !model.can_send_or_stop(),
                        onclick: move |_| chat.send(if busy { M::Stop } else { M::Send }),
                        if busy { "■" } else { "➤" }
                    }
                }
                div { class: "chat-disclaimer",
                    {chat::DISCLAIMER}
                }
            }
        }
        if let Some(name) = &model.naming {
            div { class: "modal-backdrop", onclick: move |_| chat.send(M::DoNotSaveDraft) }
            div { class: "modal prompt-shortcut-modal",
                div { class: "modal-title", {chat::SAVE_PROMPT_TITLE} }
                div { class: "ai-field",
                    label { {chat::PROMPT_NAME_LABEL} }
                    input {
                        class: "ai-input",
                        value: "{name}",
                        placeholder: chat::PROMPT_NAME_PLACEHOLDER,
                        onmounted: focus,
                        oninput: move |ev: FormEvent| chat.send(M::TypeName(ev.value())),
                    }
                }
                div { class: "modal-text prompt-shortcut-preview",
                    {chat::SAVE_PROMPT_NOTE}
                    pre { {model.draft()} }
                }
                div { class: "modal-buttons",
                    button {
                        class: "btn",
                        onclick: move |_| chat.send(M::DoNotSaveDraft),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        disabled: !model.can_save_draft(),
                        onclick: move |_| chat.send(M::SaveDraft),
                        {chat::SAVE_PROMPT}
                    }
                }
            }
        }
        if model.form.is_some() {
            SettingsModal { chat }
        }
    }
}

/// A saved prompt in the menu.
#[component]
fn PromptEntry(chat: Part<AskAi>, shortcut: PromptShortcut) -> Element {
    let prompt = shortcut.prompt.clone();
    let removed = shortcut.clone();
    rsx! {
        div { class: "chat-prompt-entry",
            button {
                class: "chat-prompt-select",
                title: "{shortcut.prompt}",
                onclick: move |_| chat.send(M::InsertPrompt(prompt.clone())),
                span { class: "chat-prompt-label", "{shortcut.label}" }
                span { class: "chat-prompt-preview", "{shortcut.prompt}" }
            }
            button {
                class: "chat-prompt-remove",
                title: chat::REMOVE_PROMPT_TIP,
                onclick: move |_| chat.send(M::RemovePrompt(removed.clone())),
                "✕"
            }
        }
    }
}

/// Composer for prompts that run in the background. The model runs in the
/// hidden Ask AI host, so progress and cancellation appear in Processes.
#[component]
pub fn BackgroundPromptModal(
    form: PromptForm,
    shortcuts: Vec<PromptShortcut>,
    commands: Vec<BackgroundPrompt>,
    /// Why nothing can run now.
    problem: Option<&'static str>,
    on_change: EventHandler<PromptFormMessage>,
    on_cancel: EventHandler<()>,
) -> Element {
    use background_prompts as text;
    use PromptFormMessage as P;
    let in_core = use_memo(use_reactive((&form.prompt,), |(prompt,)| prompt));
    let prompt = use_shared_text(in_core);
    let select_shortcuts = shortcuts.clone();
    let selected_prompt = move |ev: FormEvent| {
        let place = ev.value().parse::<usize>().ok();
        if let Some(shortcut) = place.and_then(|place| select_shortcuts.get(place)) {
            on_change.call(P::Insert(shortcut.clone()));
        }
    };
    let select_commands = commands.clone();
    let load_command = move |ev: FormEvent| {
        let mut commands = select_commands.iter();
        let command = commands.find(|item| item.id == ev.value());
        on_change.call(P::Choose(command.cloned()));
    };
    let selected_id = form.id.clone().unwrap_or_default();
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_cancel.call(()) }
        div { class: "modal background-prompt-modal",
            div { class: "modal-title", {text::TITLE} }
            div { class: "modal-text", {text::NOTE} }
            if !commands.is_empty() {
                label { class: "background-prompt-label", {text::COMMANDS_LABEL} }
                select {
                    class: "background-prompt-select",
                    value: "{selected_id}",
                    onchange: load_command,
                    option { value: "", {text::NO_COMMAND} }
                    for command in commands.iter() {
                        option { value: "{command.id}", "{command.label}" }
                    }
                }
            }
            if !shortcuts.is_empty() {
                label { class: "background-prompt-label", {text::SHORTCUTS_LABEL} }
                select {
                    class: "background-prompt-select",
                    value: "",
                    onchange: selected_prompt,
                    option { value: "", {text::NO_SHORTCUT} }
                    for (index, shortcut) in shortcuts.iter().enumerate() {
                        option { value: "{index}", "{shortcut.label}" }
                    }
                }
            }
            label { class: "background-prompt-label", {text::NAME_LABEL} }
            input {
                class: "background-prompt-select",
                placeholder: text::NAME_PLACEHOLDER,
                value: "{form.label}",
                oninput: move |ev: FormEvent| on_change.call(P::Label(ev.value())),
            }
            TextBox {
                text: prompt,
                label: text::PROMPT_LABEL,
                class: "background-prompt-textarea",
                placeholder: text::PROMPT_PLACEHOLDER,
                on_input: move |text| on_change.call(P::Prompt(text)),
            }
            if let Some(problem) = problem {
                div { class: "dialog-error", "{problem}" }
            }
            div { class: "modal-buttons background-prompt-actions",
                if form.id.is_some() {
                    button {
                        class: "btn",
                        onclick: move |_| on_change.call(P::Delete),
                        {text::DELETE}
                    }
                }
                button {
                    class: "btn",
                    disabled: !form.can_save(),
                    onclick: move |_| on_change.call(P::Save { pin: false }),
                    {text::SAVE}
                }
                button {
                    class: "btn",
                    disabled: !form.can_save(),
                    onclick: move |_| on_change.call(P::Save { pin: true }),
                    {text::SAVE_AND_PIN}
                }
                button { class: "btn", onclick: move |_| on_cancel.call(()), "Cancel" }
                button {
                    class: "btn primary",
                    disabled: !form.can_run(problem),
                    onclick: move |_| on_change.call(P::Run),
                    {text::RUN}
                }
            }
        }
    }
}

/// One conversation entry, as rendered.
fn render_msg(m: &Msg) -> Element {
    match m {
        Msg::User { text } => rsx! {
            div { class: "chat-msg chat-user",
                div { class: "chat-role", {chat::USER} }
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
                summary { {chat::call_title(name)} }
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
            rsx! {
                details { class: "{cls}",
                    summary { {chat::result_title(name, *ok)} }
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
/// "Copied" for a moment. Uses the native clipboard (the WebView's own
/// clipboard API needs a permission prompt we'd rather not deal with).
#[component]
fn CopyButton(text: String) -> Element {
    let mut copied = use_signal(|| false);
    rsx! {
        button {
            class: "chat-copy",
            title: {
                if copied() { chat::COPIED } else { chat::COPY_TIP }
            },
            onclick: move |_| {
                if clipboard::copy(text.clone(), false).is_ok() {
                    copied.set(true);
                    spawn(async move {
                        tokio::time::sleep(tokio::time::Duration::from_millis(1500))
                            .await;
                        copied.set(false);
                    });
                }
            },
            {chat::COPY}
        }
    }
}

// ---------------------------------------------------------- settings modal ---

/// One labelled input of the settings modal.
#[component]
fn AiField(view: FieldView, on_change: EventHandler<SettingsMessage>) -> Element {
    let field = view.field;
    let text = use_signal(|| view.value.clone());
    let is_long = view.is_long();
    let on_input = move |value| on_change.call(SettingsMessage::Type(field, value));
    rsx! {
        div { class: "ai-field",
            label { "{view.label}" }
            if is_long {
                TextBox {
                    text,
                    label: view.label,
                    class: "ai-input ai-textarea",
                    placeholder: view.placeholder,
                    rows: 3,
                    on_input,
                }
            } else {
                input {
                    class: "ai-input",
                    r#type: if view.is_secret() { "password" } else { "text" },
                    placeholder: "{view.placeholder}",
                    value: "{view.value}",
                    oninput: move |ev: FormEvent| on_input(ev.value()),
                }
            }
        }
    }
}

/// The AI settings modal.
#[component]
fn SettingsModal(chat: Part<AskAi>) -> Element {
    use settings_form as text;
    use SettingsMessage as S;
    let model = chat.read();
    let Some(form) = &model.form else {
        return rsx! {};
    };
    let mcp_config = crate::mcp_server::client_config_json();
    let on_change = use_callback(move |message| chat.send(M::Settings(message)));
    let provider = form.provider();
    let value = |provider| match provider {
        ProviderKind::Anthropic => "anthropic",
        ProviderKind::OpenAiCompatible => "openai",
    };
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| chat.send(M::CloseSettings) }
        div { class: "modal ai-modal",
            div { class: "modal-title", {text::TITLE} }
            div { class: "modal-text",
                {chat::KEYS_NOTE}
            }
            div { class: "ai-field",
                label { {text::PROVIDER_LABEL} }
                select {
                    class: "ai-input",
                    value: value(provider),
                    onchange: move |ev: FormEvent| {
                        on_change.call(S::Provider(match ev.value().as_str() {
                            "anthropic" => ProviderKind::Anthropic,
                            _ => ProviderKind::OpenAiCompatible,
                        }));
                    },
                    for item in chat::PROVIDERS {
                        option {
                            value: value(item),
                            selected: provider == item,
                            {chat::provider_label(item)}
                        }
                    }
                }
            }
            // The fields of another provider are other fields.
            for view in form.fields() {
                AiField { key: "{provider:?}-{view.field:?}", view, on_change }
            }
            for provider in [provider] {
                details { key: "{provider:?}", class: "ai-advanced",
                    summary { {text::ADVANCED} }
                    for view in form.advanced_fields() {
                        AiField { key: "{provider:?}-{view.field:?}", view, on_change }
                    }
                }
            }
            details { class: "ai-advanced ai-cli-setup",
                summary { {text::CLI_TITLE} }
                div { class: "modal-text",
                    {chat::CLI_NOTE}
                }
                AiField { view: form.cli_field(), on_change }
                if form.asks_to_launch {
                    div { class: "ai-cli-confirm",
                        {form.launch_question()}
                    }
                    div { class: "ai-cli-actions",
                        button {
                            class: "btn",
                            onclick: move |_| on_change.call(S::DoNotLaunch),
                            "Cancel"
                        }
                        button {
                            class: "btn primary",
                            disabled: !form.can_launch(),
                            onclick: move |_| on_change.call(S::Launch),
                            {text::CLI_CONFIRM}
                        }
                    }
                } else {
                    button {
                        class: "btn ai-cli-launch",
                        disabled: !form.can_launch(),
                        onclick: move |_| on_change.call(S::AskToLaunch),
                        {text::CLI_OPEN}
                    }
                }
                if let Some((ok, message)) = &form.launched {
                    div { class: if *ok { "ai-ping ok" } else { "ai-ping err" }, "{message}" }
                }
            }
            div { class: "ai-mcp-setup",
                div { class: "ai-mcp-title", {text::MCP_TITLE} }
                div { class: "modal-text",
                    {chat::MCP_NOTE}
                }
                pre { class: "ai-mcp-config", "{mcp_config}" }
                div { class: "ai-mcp-copy", CopyButton { text: mcp_config.clone() } }
            }
            if let Some((ok, message)) = &form.outcome {
                div { class: if *ok { "ai-ping ok" } else { "ai-ping err" }, "{message}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    onclick: move |_| chat.send(M::CloseSettings),
                    "Cancel"
                }
                button {
                    class: "btn",
                    disabled: form.is_checking,
                    onclick: move |_| on_change.call(S::Check),
                    {form.check_label()}
                }
                button {
                    class: "btn primary",
                    onclick: move |_| on_change.call(S::Save),
                    "Save"
                }
            }
        }
    }
}
