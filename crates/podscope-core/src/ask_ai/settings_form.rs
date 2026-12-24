//! The AI settings dialog. It edits a copy, which counts once it is saved: the
//! keys in Windows Credential Manager and the rest in settings.json.

use std::sync::Arc;

use podscope_ai::ProviderKind;
use podscope_settings::{AiSettings, ANTHROPIC_MODEL};

use super::{AskAi, AskMessage, Outside};
use crate::chat::{self, number_text, parse_number};
use crate::model::Context;

pub const TITLE: &str = "AI settings";
pub const PROVIDER_LABEL: &str = "Provider";
pub const ADVANCED: &str = "Advanced";
pub const CLI_TITLE: &str = "Launch an AI CLI in Windows Terminal";
pub const CLI_OPEN: &str = "Open in Windows Terminal…";
pub const CLI_CONFIRM: &str = "Confirm launch";
pub const MCP_TITLE: &str = "MCP server — read-only";

const CHECK: &str = "check connection";

/// A field of the dialog. The key, the model and the numbers are those of the
/// provider that is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    BaseUrl,
    ApiKey,
    Model,
    Temperature,
    MaxOutputTokens,
    ContextWindow,
    SystemPrompt,
    CliExecutable,
}

/// A field to draw. It can hold a key, so it cannot be printed for debugging.
#[derive(Clone, PartialEq)]
pub struct FieldView {
    pub field: Field,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub value: String,
}

impl FieldView {
    /// Whether its text must not be seen.
    pub fn is_secret(&self) -> bool {
        self.field == Field::ApiKey
    }

    pub fn is_long(&self) -> bool {
        self.field == Field::SystemPrompt
    }
}

pub enum SettingsMessage {
    Provider(ProviderKind),
    Type(Field, String),
    /// Try whether the provider answers.
    Check,
    Checked(bool, String),
    /// Ask whether to start the AI CLI.
    AskToLaunch,
    DoNotLaunch,
    Launch,
    Launched(bool, String),
    Save,
}

pub struct SettingsForm {
    before: AiSettings,
    draft: AiSettings,
    /// How the check went, or why it was not saved.
    pub outcome: Option<(bool, String)>,
    pub is_checking: bool,
    pub asks_to_launch: bool,
    /// Whether the AI CLI was started.
    pub launched: Option<(bool, String)>,
}

impl SettingsForm {
    pub(super) fn new(settings: AiSettings) -> Self {
        Self {
            before: settings.clone(),
            draft: settings,
            outcome: None,
            is_checking: false,
            asks_to_launch: false,
            launched: None,
        }
    }

    // ------------------------------------------------------- to draw it ---

    pub fn provider(&self) -> ProviderKind {
        self.draft.provider
    }

    /// The fields that every user of this provider needs.
    pub fn fields(&self) -> Vec<FieldView> {
        match self.draft.provider {
            ProviderKind::OpenAiCompatible => vec![
                self.view(Field::BaseUrl, "Base URL", "https://api.openai.com/v1"),
                self.view(Field::ApiKey, "API key", "sk-…"),
                self.view(
                    Field::Model,
                    "Model IDs (comma-separated)",
                    "gpt-4o-mini, o3-mini",
                ),
            ],
            ProviderKind::Anthropic => vec![
                self.view(Field::ApiKey, "API key", "sk-ant-…"),
                self.view(Field::Model, "Model", ANTHROPIC_MODEL),
            ],
        }
    }

    pub fn advanced_fields(&self) -> Vec<FieldView> {
        let default = "provider default";
        let tokens = self.view(Field::MaxOutputTokens, "Max output tokens", default);
        let prompt = "empty = the built-in directive";
        let prompt = self.view(Field::SystemPrompt, "System prompt", prompt);
        match self.draft.provider {
            ProviderKind::OpenAiCompatible => vec![
                self.view(Field::Temperature, "Temperature", default),
                tokens,
                self.view(Field::ContextWindow, "Context window (tokens)", default),
                prompt,
            ],
            ProviderKind::Anthropic => {
                let hint = "leave empty; current models reject it";
                let temperature = self.view(Field::Temperature, "Temperature", hint);
                vec![temperature, tokens, prompt]
            }
        }
    }

    pub fn cli_field(&self) -> FieldView {
        self.view(
            Field::CliExecutable,
            "AI CLI executable",
            "claude.exe or full path",
        )
    }

    pub fn can_launch(&self) -> bool {
        !self.draft.ai_cli_executable.trim().is_empty()
    }

    pub fn launch_question(&self) -> String {
        let executable = self.draft.ai_cli_executable.trim();
        format!("Launch {executable} in Windows Terminal?")
    }

    pub fn check_label(&self) -> &'static str {
        if self.is_checking {
            "Testing…"
        } else {
            "Test connection"
        }
    }

    fn view(&self, field: Field, label: &'static str, placeholder: &'static str) -> FieldView {
        FieldView {
            field,
            label,
            placeholder,
            value: self.value(field),
        }
    }

    fn value(&self, field: Field) -> String {
        let (openai, anthropic) = (&self.draft.openai, &self.draft.anthropic);
        let is_openai = self.draft.provider == ProviderKind::OpenAiCompatible;
        match field {
            Field::BaseUrl => openai.base_url.clone(),
            Field::ApiKey if is_openai => openai.api_key.clone(),
            Field::ApiKey => anthropic.api_key.clone(),
            Field::Model if is_openai => openai.model_ids.clone(),
            Field::Model => anthropic.model.clone(),
            Field::Temperature if is_openai => number_text(openai.temperature),
            Field::Temperature => number_text(anthropic.temperature),
            Field::MaxOutputTokens if is_openai => number_text(openai.max_output_tokens),
            Field::MaxOutputTokens => number_text(anthropic.max_output_tokens),
            Field::ContextWindow => number_text(openai.context_window),
            Field::SystemPrompt if is_openai => openai.system_prompt.clone(),
            Field::SystemPrompt => anthropic.system_prompt.clone(),
            Field::CliExecutable => self.draft.ai_cli_executable.clone(),
        }
    }

    // ------------------------------------------------------- to change it ---

    fn set(&mut self, field: Field, text: String) {
        let is_openai = self.draft.provider == ProviderKind::OpenAiCompatible;
        let (openai, anthropic) = (&mut self.draft.openai, &mut self.draft.anthropic);
        match field {
            Field::BaseUrl => openai.base_url = text,
            Field::ApiKey if is_openai => openai.api_key = text,
            Field::ApiKey => anthropic.api_key = text,
            Field::Model if is_openai => openai.model_ids = text,
            Field::Model => anthropic.model = text,
            Field::Temperature if is_openai => openai.temperature = parse_number(&text),
            Field::Temperature => anthropic.temperature = parse_number(&text),
            Field::MaxOutputTokens if is_openai => openai.max_output_tokens = parse_number(&text),
            Field::MaxOutputTokens => anthropic.max_output_tokens = parse_number(&text),
            Field::ContextWindow => openai.context_window = parse_number(&text),
            Field::SystemPrompt if is_openai => openai.system_prompt = text,
            Field::SystemPrompt => anthropic.system_prompt = text,
            Field::CliExecutable => self.draft.ai_cli_executable = text,
        }
        match field {
            // The last check was for something else.
            Field::BaseUrl | Field::ApiKey | Field::Model => self.outcome = None,
            // A yes was for another program.
            Field::CliExecutable => {
                self.asks_to_launch = false;
                self.launched = None;
            }
            Field::Temperature
            | Field::MaxOutputTokens
            | Field::ContextWindow
            | Field::SystemPrompt => {}
        }
    }

    pub(super) fn update(
        &mut self,
        message: SettingsMessage,
        outside: &Arc<dyn Outside>,
        cx: &mut Context<AskAi>,
    ) {
        use SettingsMessage as S;
        let outside = outside.clone();
        match message {
            S::Provider(provider) => {
                self.draft.provider = provider;
                self.outcome = None;
            }
            S::Type(field, text) => self.set(field, text),
            S::Check => {
                if self.is_checking {
                    return;
                }
                (self.is_checking, self.outcome) = (true, None);
                let settings = self.draft.clone();
                cx.start(CHECK, move |out| async move {
                    let (ok, text) = outside.check_connection(&settings).await;
                    out.send(AskMessage::Settings(S::Checked(ok, text)));
                });
            }
            S::Checked(ok, text) => {
                // Another dialog than the one that asked does not wait for it.
                if std::mem::take(&mut self.is_checking) {
                    self.outcome = Some((ok, text));
                }
            }
            S::AskToLaunch => {
                self.launched = None;
                self.asks_to_launch = self.can_launch();
            }
            S::DoNotLaunch => self.asks_to_launch = false,
            S::Launch => {
                // Only after the question.
                if !std::mem::take(&mut self.asks_to_launch) {
                    return;
                }
                let executable = self.draft.ai_cli_executable.clone();
                cx.save_then(move || {
                    let result = outside.launch_cli(&executable);
                    let (ok, text) = chat::cli_launch_message(result);
                    AskMessage::Settings(S::Launched(ok, text))
                });
            }
            S::Launched(ok, text) => self.launched = Some((ok, text)),
            S::Save => {
                let (before, draft) = (self.before.clone(), self.draft.clone());
                cx.save_then(move || {
                    AskMessage::SettingsSaved(outside.save_draft(&before, draft).map(Box::new))
                });
            }
        }
    }

    pub(super) fn stop(cx: &mut Context<AskAi>) {
        cx.stop(CHECK);
    }
}
