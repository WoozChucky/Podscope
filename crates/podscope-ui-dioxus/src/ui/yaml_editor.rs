//! Modal for creating / editing a resource from raw YAML.

use dioxus::prelude::*;
use podscope_core::example;

use crate::ui::yaml::YamlEditor;

/// A modal with a YAML text area. `initial` pre-fills the editor (the drawer's
/// "Edit YAML" flow); leave it empty for "Create from YAML". Calls `on_apply`
/// with the editor's current text when the user clicks *Apply*.
///
/// The component is mounted fresh each time the modal opens, so `initial` is
/// always in sync with whatever the caller is editing.
#[component]
pub fn YamlEditorModal(
    title: String,
    initial: String,
    /// What can be put in as long as there is no text.
    #[props(default)]
    example: Option<String>,
    /// Why the last attempt to apply failed. The text stays as it is.
    error: Option<String>,
    /// True while the text is being applied.
    busy: bool,
    #[props(default = "Apply".to_string())] apply_label: String,
    on_apply: EventHandler<String>,
    on_cancel: EventHandler<MouseEvent>,
) -> Element {
    // Editor contents live in a signal so *Apply* can read the latest text.
    let mut text = use_signal(|| initial.clone());
    // `Signal` is Copy, so this closure captures its own handle and reads the
    // current contents at click time.
    let on_apply_click = move |_| on_apply.call(text.read().clone());

    rsx! {
        div { class: "modal-backdrop", onclick: on_cancel }
        div { class: "modal modal-wide",
            div { class: "modal-title", "{title}" }
            YamlEditor { text }
            if let Some(example) = example.filter(|_| text.read().is_empty()) {
                div { class: "yaml-example",
                    "{example::HINT}"
                    button {
                        class: "btn",
                        onclick: move |_| text.set(example.clone()),
                        "{example::INSERT}"
                    }
                }
            }
            if let Some(error) = error {
                div { class: "dialog-error", "{error}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    onclick: on_cancel,
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    disabled: busy,
                    onclick: on_apply_click,
                    if busy { "Applying…" } else { "{apply_label}" }
                }
            }
        }
    }
}
