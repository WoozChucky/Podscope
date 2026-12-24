//! The dialog for prompts that run in the background. The run itself is one of
//! Ask AI, so its progress and the way to stop it are in Processes.

use podscope_settings::{BackgroundPrompt, PromptShortcut};

use crate::chat;
use crate::main_window::WindowMessage;

pub const TITLE: &str = "Ask AI: Run Prompt in Background";
pub const NOTE: &str =
    "The answer will appear in Background Processes. You can stop the run from the status bar.";
pub const COMMANDS_LABEL: &str = "Saved background commands";
pub const NO_COMMAND: &str = "Choose a command to edit…";
pub const SHORTCUTS_LABEL: &str = "Insert a saved Ask AI prompt";
pub const NO_SHORTCUT: &str = "Choose a prompt…";
pub const NAME_LABEL: &str = "Command name";
pub const NAME_PLACEHOLDER: &str = "e.g. Check cluster health";
pub const PROMPT_LABEL: &str = "Prompt";
pub const PROMPT_PLACEHOLDER: &str = "What should the AI investigate?";
pub const DELETE: &str = "Delete command";
pub const SAVE: &str = "Save command";
pub const SAVE_AND_PIN: &str = "Save & Pin";
pub const RUN: &str = "Run in Background";

/// What is typed into the dialog.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PromptForm {
    /// The saved command that is being changed.
    pub id: Option<String>,
    pub label: String,
    pub prompt: String,
}

pub enum PromptFormMessage {
    /// Edit a saved command, or a new one with what is typed so far.
    Choose(Option<BackgroundPrompt>),
    Insert(PromptShortcut),
    Label(String),
    Prompt(String),
    Save {
        pin: bool,
    },
    Delete,
    Run,
}

impl PromptForm {
    pub fn can_save(&self) -> bool {
        chat::can_save_prompt(&self.label, &self.prompt)
    }

    pub fn can_run(&self, problem: Option<&str>) -> bool {
        problem.is_none() && !self.prompt.trim().is_empty()
    }

    /// Changes the form, and says what the window has to do.
    pub(crate) fn update(&mut self, message: PromptFormMessage) -> Option<WindowMessage> {
        match message {
            PromptFormMessage::Choose(None) => self.id = None,
            PromptFormMessage::Choose(Some(command)) => {
                *self = Self {
                    id: Some(command.id),
                    label: command.label,
                    prompt: command.prompt,
                };
            }
            PromptFormMessage::Insert(shortcut) => {
                *self = Self {
                    id: None,
                    label: shortcut.label,
                    prompt: shortcut.prompt,
                };
            }
            PromptFormMessage::Label(text) => self.label = text,
            PromptFormMessage::Prompt(text) => self.prompt = text,
            PromptFormMessage::Save { pin } => {
                return Some(WindowMessage::SavePrompt {
                    id: self.id.clone(),
                    label: self.label.trim().to_string(),
                    prompt: self.prompt.trim().to_string(),
                    pin,
                });
            }
            PromptFormMessage::Delete => {
                let id = self.id.take()?;
                *self = Self::default();
                return Some(WindowMessage::DeletePrompt(id));
            }
            PromptFormMessage::Run => {
                return Some(WindowMessage::RunPrompt(self.prompt.trim().to_string()));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_command_is_changed_and_a_shortcut_starts_a_new_one() {
        let mut form = PromptForm::default();
        assert!(!form.can_save() && !form.can_run(None));
        form.update(PromptFormMessage::Choose(Some(BackgroundPrompt {
            id: "one".into(),
            label: "Health".into(),
            prompt: "check".into(),
        })));
        form.update(PromptFormMessage::Prompt(" check all ".into()));
        let saved = form.update(PromptFormMessage::Save { pin: true });
        assert!(
            matches!(saved, Some(WindowMessage::SavePrompt { id: Some(id), prompt, pin: true, .. })
            if id == "one" && prompt == "check all")
        );
        form.update(PromptFormMessage::Insert(PromptShortcut {
            label: "Why".into(),
            prompt: "why?".into(),
        }));
        assert_eq!(
            (form.id.as_deref(), form.label.as_str()),
            (None, "Why"),
            "the saved command stays as it is"
        );
        assert!(form.can_save() && form.can_run(None) && !form.can_run(Some("no cluster")));
    }

    #[test]
    fn deleting_a_command_empties_the_form() {
        let mut form = PromptForm {
            id: Some("one".into()),
            label: "Health".into(),
            prompt: "check".into(),
        };
        let deleted = form.update(PromptFormMessage::Delete);
        assert!(matches!(deleted, Some(WindowMessage::DeletePrompt(id)) if id == "one"));
        assert_eq!(form, PromptForm::default());
    }
}
