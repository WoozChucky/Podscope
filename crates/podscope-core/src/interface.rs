//! The choice between the web view and the native interface.

use crate::page::Page;
use crate::palette::page_from_key;
use crate::rescue;
pub use crate::settings::Interface;

/// The heading of the choice.
pub const TITLE: &str = "Interface";
/// Beside the name of an interface that gets no new features.
pub const DEPRECATED: &str = "Deprecated";
pub const RESTART: &str = "Restart now";
pub const RESTART_TEXT: &str =
    "Podscope uses it after a restart. A restart ends terminals and port forwards.";

/// The card that tells those who use the web view that it is deprecated.
pub const OFFER_TITLE: &str = "The web view is deprecated";
pub const OFFER_TEXT: &str = "The native interface is now the standard one. It needs less memory, and new features come only there: read-only clusters, a review of YAML changes, logs of whole workloads, debug containers and copying files. The web view still gets fixes.";
pub const OFFER_BACK: &str = "Podscope restarts, which ends terminals and port forwards. To change back, click the version at the bottom right.";
pub const TRY: &str = "Switch to native";
pub const DECLINE: &str = "Keep the web view";
pub const DECLINE_TIP: &str = "Do not show this again. You can still switch in About Podscope";

pub fn label(interface: Interface) -> &'static str {
    match interface {
        Interface::Web => "Interface: web view",
        Interface::Native => "Interface: native",
    }
}

/// What there is to know about an interface before choosing it.
pub fn mark(interface: Interface) -> Option<&'static str> {
    match interface {
        Interface::Web => Some(DEPRECATED),
        Interface::Native => None,
    }
}

/// Its name with what there is to know about it, where that is one text.
pub fn full_label(interface: Interface) -> String {
    let label = label(interface);
    match mark(interface) {
        Some(mark) => format!("{label} ({mark})"),
        None => label.to_string(),
    }
}

/// Whether the user wants `interface`, whatever the command line says.
pub fn is_chosen(interface: Interface) -> bool {
    crate::settings::load_interface() == interface
}

/// What a front end is started with.
#[derive(Clone, Default)]
pub struct Start {
    /// What the first cluster shows, if not the Overview.
    pub page: Option<Page>,
    /// The interface that runs, if this build has another one to choose.
    pub running: Option<Interface>,
    /// Why it is not the one that the user chose, if so.
    pub rescued: Option<String>,
}

/// Decides which interface to start. `asked` is the one named on the command
/// line and `page` is the key of a page. The window must open right after this.
pub fn begin(asked: Option<Interface>, has_both: bool, page: Option<String>) -> (Interface, Start) {
    let mut start = Start {
        page: page.and_then(|key| page_from_key(&key)),
        ..Start::default()
    };
    if !has_both {
        // Only the native interface can be left out of a build.
        return (Interface::Web, start);
    }
    let wanted = asked.unwrap_or_else(crate::settings::load_interface);
    let choice = rescue::begin(wanted, asked.is_some());
    start.running = Some(choice.interface);
    start.rescued = choice.rescued;
    (choice.interface, start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_with_one_interface_offers_no_choice() {
        let (interface, start) = begin(None, false, Some("page:pods".into()));
        assert_eq!((interface, start.running), (Interface::Web, None));
        assert_eq!(start.page, Some(Page::Pods));
    }
}
