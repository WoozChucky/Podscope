//! The cluster manager: how clusters are shown, and removing them.

use crate::settings::ClusterPref;

/// The icon color to start from when none is set.
pub const DEFAULT_COLOR: &str = "#7aa2f7";

/// The name a cluster is shown with: its own, or else that of its context.
pub fn display_name(context: &str, pref: Option<&ClusterPref>) -> String {
    pref.and_then(|p| p.display_name.clone())
        .unwrap_or_else(|| context.to_string())
}

/// The color a color picker starts with.
pub fn initial_color(color: Option<String>) -> String {
    color
        .filter(|c| is_hex_color(c))
        .unwrap_or_else(|| DEFAULT_COLOR.to_string())
}

/// Everything the remove dialog needs about one context.
#[derive(Clone, PartialEq)]
pub struct RemoveTarget {
    pub context: String,
    /// Human-readable kubeconfig file path shown in the question.
    pub source_label: String,
    /// True when the context lives in the app's own kubeconfigs folder
    /// (pasted kubeconfigs).
    pub internal: bool,
    /// True when this context is the `current-context` of its file.
    pub is_current: bool,
    /// All other context names (the "new current context" dropdown options).
    pub other_contexts: Vec<String>,
}

impl RemoveTarget {
    /// Whether to ask which context takes over as the current one.
    pub fn can_choose_current(&self) -> bool {
        self.is_current && !self.other_contexts.is_empty()
    }

    /// What removing the context means for the user.
    pub fn consequence(&self) -> &'static str {
        if self.internal {
            "This context came from a kubeconfig pasted into Podscope. To use it again, paste it again."
        } else {
            "Other tools that read this file, such as kubectl, will no longer have this context."
        }
    }
}

/// True when the string is a `#rrggbb` hex color (what color pickers
/// produce and the settings keep).
fn is_hex_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_color_validation() {
        assert!(is_hex_color("#7aa2f7"));
        assert!(is_hex_color("#000000"));
        assert!(!is_hex_color("7aa2f7"));
        assert!(!is_hex_color("#7aa2f"));
        assert!(!is_hex_color("#7aa2f77"));
        assert!(!is_hex_color("#ggaaff"));
        assert!(!is_hex_color(""));
    }

    #[test]
    fn an_unusable_color_starts_from_the_default() {
        assert_eq!(initial_color(Some("#112233".into())), "#112233");
        assert_eq!(initial_color(Some("red".into())), DEFAULT_COLOR);
        assert_eq!(initial_color(None), DEFAULT_COLOR);
    }

    #[test]
    fn a_cluster_without_a_name_is_shown_as_its_context() {
        let mut pref = ClusterPref::default();
        assert_eq!(display_name("dev", None), "dev");
        assert_eq!(display_name("dev", Some(&pref)), "dev");
        pref.display_name = Some("Development".to_string());
        assert_eq!(display_name("dev", Some(&pref)), "Development");
    }

    #[test]
    fn only_the_current_context_needs_a_successor() {
        let mut target = RemoveTarget {
            context: "dev".to_string(),
            source_label: "config".to_string(),
            internal: false,
            is_current: true,
            other_contexts: vec!["test".to_string()],
        };
        assert!(target.can_choose_current());
        assert!(target.consequence().contains("kubectl"));
        target.other_contexts.clear();
        assert!(!target.can_choose_current());
        target.internal = true;
        assert!(target.consequence().contains("paste it again"));
    }
}
