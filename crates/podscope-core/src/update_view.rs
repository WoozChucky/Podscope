//! What is told about a new version of Podscope.

use crate::updates::{self, Available};

/// How far looking for an update, or installing it, is.
#[derive(Clone, Default)]
pub enum State {
    #[default]
    Unknown,
    Checking,
    UpToDate,
    Available(Available),
    /// With the percentage that is here, once the size is known.
    Downloading(Available, Option<u64>),
    /// What went wrong, and the update to try again with.
    Failed(String, Option<Available>),
}

/// Why an update does not start while a cluster is being changed.
pub const BUSY: &str = "A change to a cluster is still running. Try again when it is done.";

/// The setting to look for updates without being asked.
pub const CHECK_ON_START: &str = "Look for updates on GitHub when Podscope starts";

/// Whether to look for an update when Podscope starts.
pub fn is_checked_on_start() -> bool {
    updates::unsupported().is_none() && podscope_settings::load_updates().check_on_start
}

/// Looks for a new version. Returns what came of it.
pub async fn check() -> State {
    match updates::check().await {
        Ok(Some(update)) => State::Available(update),
        Ok(None) => State::UpToDate,
        Err(e) => State::Failed(format!("{e:#}"), None),
    }
}

impl State {
    /// Whether a check or a download is running, so that no other may start.
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading(..))
    }

    /// The update that was found, whatever happened to it since.
    pub fn found(&self) -> Option<&Available> {
        match self {
            Self::Available(update)
            | Self::Downloading(update, _)
            | Self::Failed(_, Some(update)) => Some(update),
            Self::Unknown | Self::Checking | Self::UpToDate | Self::Failed(_, None) => None,
        }
    }

    /// Whether to tell about the update without being asked: one was found, and
    /// the user did not put it off or skip it.
    pub fn is_wanted(&self) -> bool {
        let Self::Available(update) = self else {
            return false;
        };
        let settings = podscope_settings::load_updates();
        updates::is_wanted(&update.version, &settings, &updates::today())
    }

    /// The title of the card in the corner, if there is something to tell.
    pub fn card_title(&self) -> Option<String> {
        self.found()
            .map(|update| format!("Podscope {} is available", update.version))
    }

    /// What the About window says about updates.
    pub fn about_text(&self) -> Option<String> {
        match self {
            Self::Unknown => None,
            Self::Checking => Some("Looking for updates…".to_string()),
            Self::UpToDate => Some("This is the newest version.".to_string()),
            Self::Failed(error, None) => Some(error.clone()),
            Self::Available(update)
            | Self::Downloading(update, _)
            | Self::Failed(_, Some(update)) => {
                Some(format!("Podscope {} is available.", update.version))
            }
        }
    }

    /// The version in the status bar. A new one is named there only while the
    /// card about it is open.
    pub fn status_label(&self, is_card_open: bool) -> String {
        match self {
            Self::Available(update) if is_card_open => format!("Update to {}", update.version),
            Self::Downloading(_, Some(percent)) => format!("Updating… {percent}%"),
            Self::Downloading(..) => "Updating…".to_string(),
            _ => format!("Podscope {}", updates::VERSION),
        }
    }
}

/// How far the download is, in words.
pub fn download_text(percent: Option<u64>) -> String {
    match percent {
        Some(100) => "Starting the installer…".to_string(),
        Some(percent) => format!("Downloading… {percent}%"),
        None => "Downloading…".to_string(),
    }
}

/// What installing an update does.
pub fn install_text() -> String {
    format!("You have {}. Podscope closes to install the update and starts again. Terminals and port forwards end.", updates::VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_without_an_update_is_told_only_when_asked() {
        let failed = State::Failed("No network".to_string(), None);
        for (state, about) in [
            (State::Unknown, None),
            (State::Checking, Some("Looking for updates…")),
            (State::UpToDate, Some("This is the newest version.")),
            (failed, Some("No network")),
        ] {
            assert_eq!(state.about_text().as_deref(), about);
            assert_eq!(state.card_title(), None);
            assert_eq!(state.is_busy(), matches!(state, State::Checking));
            assert_eq!(
                state.status_label(true),
                format!("Podscope {}", updates::VERSION)
            );
        }
    }

    #[test]
    fn a_complete_download_starts_the_installer() {
        assert_eq!(download_text(None), "Downloading…");
        assert_eq!(download_text(Some(99)), "Downloading… 99%");
        assert_eq!(download_text(Some(100)), "Starting the installer…");
    }
}
