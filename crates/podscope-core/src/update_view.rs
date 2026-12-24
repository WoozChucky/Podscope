//! Looks for a new version of Podscope, tells about it and installs it.

use std::sync::Arc;
use std::time::Duration;

use crate::interface::{self, Interface, Start};
use crate::links;
use crate::model::{Context, Model};
use crate::notice::{self, BUSY};
use crate::rescue;
use crate::updates::{self, Available, Progress};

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

/// The setting to look for updates without being asked.
pub const CHECK_ON_START: &str = "Look for updates on GitHub when Podscope starts";

pub const ABOUT: &str = "About Podscope";
/// What the version in the status bar opens.
pub const ABOUT_TIP: &str = "About Podscope: updates, help and feedback";
pub const CHECK_NOW: &str = "Check now";
pub const INSTALL: &str = "Update and restart";
pub const SNOOZE: &str = "Not today";
pub const SNOOZE_TIP: &str = "Say nothing about updates until tomorrow";
pub const SKIP: &str = "Skip this version";
pub const NOTES: &str = "What's new";
pub const CLOSE_CARD: &str = "Close until the next start";

/// What skipping `version` does.
pub fn skip_tip(version: &str) -> String {
    format!("Say nothing until there is a newer version than {version}")
}

/// The version that runs, for the title of the About window.
pub fn about_title() -> String {
    format!("Podscope {}", updates::VERSION)
}

/// Looks for a new version. Returns what came of it.
async fn check() -> State {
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
    fn is_wanted(&self) -> bool {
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

/// The update that was found, for its texts and buttons.
#[derive(Clone, Debug, PartialEq)]
pub enum Offer {
    /// It can be installed. With what went wrong the last time, if anything.
    Ready {
        version: String,
        notes: Option<String>,
        error: Option<String>,
    },
    /// How far its download is, in words.
    Downloading(String),
}

/// The interfaces of this build, to choose from.
#[derive(Clone, Debug, PartialEq)]
pub struct Interfaces {
    pub running: Interface,
    /// The one for the next start.
    pub chosen: Interface,
    /// Why Podscope did not restart.
    pub error: Option<String>,
}

impl Interfaces {
    /// What to say above the button to restart, if one is of use.
    pub fn restart_text(&self) -> Option<&'static str> {
        (self.chosen != self.running).then_some(interface::RESTART_TEXT)
    }
}

/// The About window, the card about a new version, and what they do.
#[derive(Default)]
pub struct Updates {
    pub state: State,
    /// Why this copy cannot update itself, if it cannot.
    pub unsupported: Option<&'static str>,
    pub check_on_start: bool,
    pub is_about_open: bool,
    /// The card in the corner. It is there only while there is an update.
    is_card_open: bool,
    /// If this build has more than one interface.
    pub interfaces: Option<Interfaces>,
    /// Whether the user is still to be asked to try the native interface.
    is_native_offered: bool,
}

/// The card that offers the native interface.
#[derive(Clone, Debug, PartialEq)]
pub struct NativeOffer {
    /// Why Podscope did not restart into it.
    pub error: Option<String>,
}

pub enum UpdateMessage {
    Check,
    /// What came of a check, and whether to tell about it without being asked.
    Checked(State, bool),
    /// Downloads and installs. Ends Podscope unless something goes wrong.
    Install,
    Progress(Option<u64>),
    /// The installer is here and its signature is right.
    Downloaded(Vec<u8>),
    Failed(String),
    Snooze,
    Skip,
    CloseCard,
    About(bool),
    CheckOnStart(bool),
    /// For the next start.
    ChooseInterface(Interface),
    /// Restarts with the interface that is chosen.
    Restart,
    NotRestarted(String),
    /// Restarts with the native interface, now and from then on.
    TryNative,
    DeclineNative,
    OpenLink(&'static str),
}

pub enum UpdateRequest {
    /// Call [`Installer::run`].
    Install(Installer),
    /// Call [`crate::restart::restart_into`] with the page that is open.
    Restart(Interface),
    OpenUrl(&'static str),
}

/// An installer that was downloaded and checked.
pub struct Installer {
    update: Available,
    bytes: Vec<u8>,
}

impl Installer {
    /// Ends this process and starts the new version. Returns what went wrong
    /// otherwise, for [`UpdateMessage::Failed`].
    pub fn run(self) -> Option<String> {
        let result = self.update.install(self.bytes);
        result.err().map(|e| format!("{e:#}"))
    }
}

impl Updates {
    pub fn from_settings(start: &Start) -> Self {
        let interfaces = start.running.map(|running| Interfaces {
            running,
            chosen: podscope_settings::load_interface(),
            error: None,
        });
        // Not after the native one failed, when the web view stands in for it.
        let is_web_wanted = interfaces
            .as_ref()
            .is_some_and(|it| (it.running, it.chosen) == (Interface::Web, Interface::Web));
        Self {
            is_native_offered: is_web_wanted && !podscope_settings::is_native_offer_answered(),
            interfaces,
            unsupported: updates::unsupported(),
            check_on_start: podscope_settings::load_updates().check_on_start,
            ..Self::default()
        }
    }

    /// The title of the card in the corner, if it is there.
    pub fn card_title(&self) -> Option<String> {
        self.state.card_title().filter(|_| self.is_card_open)
    }

    /// The card that offers the native interface, if it is there. A new version
    /// takes its place in the corner and comes first.
    pub fn native_offer(&self) -> Option<NativeOffer> {
        let interfaces = self.interfaces.as_ref()?;
        let is_there = self.is_native_offered && self.card_title().is_none();
        is_there.then(|| NativeOffer {
            error: interfaces.error.clone(),
        })
    }

    /// The version in the status bar.
    pub fn status_label(&self) -> String {
        self.state.status_label(self.is_card_open)
    }

    /// Whether the user can look for updates: this copy can update itself, and
    /// none was found yet.
    pub fn can_check(&self) -> bool {
        self.unsupported.is_none() && self.state.found().is_none()
    }

    /// The update that was found, if any.
    pub fn offer(&self) -> Option<Offer> {
        if let State::Downloading(_, percent) = &self.state {
            return Some(Offer::Downloading(download_text(*percent)));
        }
        let update = self.state.found()?;
        let error = match &self.state {
            State::Failed(error, _) => Some(error.clone()),
            State::Unknown
            | State::Checking
            | State::UpToDate
            | State::Available(_)
            | State::Downloading(..) => None,
        };
        Some(Offer::Ready {
            version: update.version.clone(),
            notes: update.notes.clone(),
            error,
        })
    }

    fn check(&mut self, is_start: bool, cx: &mut Context<Self>) {
        if self.state.is_busy() {
            return;
        }
        self.state = State::Checking;
        cx.start("check", move |out| async move {
            let state = check().await;
            let tell = is_start && state.is_wanted();
            out.send(UpdateMessage::Checked(state, tell));
        });
    }

    fn failed(&mut self, text: String) {
        self.state = State::Failed(text, self.state.found().cloned());
        self.is_card_open = true;
    }

    /// `is_changing` says whether a change to a cluster is running.
    fn install(&mut self, is_changing: bool, cx: &mut Context<Self>) {
        let Some(update) = self.state.found().cloned() else {
            return;
        };
        if self.state.is_busy() {
            return;
        }
        if is_changing {
            return self.failed(BUSY.into());
        }
        self.state = State::Downloading(update.clone(), None);
        cx.start("download", |out| async move {
            let progress = Arc::new(Progress::default());
            let download = update.download(progress.clone());
            tokio::pin!(download);
            let mut ticker = tokio::time::interval(Duration::from_millis(200));
            let installer = loop {
                tokio::select! {
                    result = &mut download => break result,
                    _ = ticker.tick() => {
                        out.send(UpdateMessage::Progress(progress.percent()));
                    }
                }
            };
            out.send(match installer {
                Ok(installer) => UpdateMessage::Downloaded(installer),
                Err(e) => UpdateMessage::Failed(format!("{e:#}")),
            });
        });
    }

    /// `is_changing` says whether a change to a cluster is running.
    fn restart(&mut self, is_changing: bool, cx: &mut Context<Self>) {
        let Some(interfaces) = &mut self.interfaces else {
            return;
        };
        interfaces.error = is_changing.then(|| BUSY.to_string());
        if !is_changing {
            cx.request(UpdateRequest::Restart(interfaces.chosen));
        }
    }

    /// For the next start.
    fn choose(&mut self, interface: Interface, cx: &mut Context<Self>) {
        if let Some(interfaces) = &mut self.interfaces {
            (interfaces.chosen, interfaces.error) = (interface, None);
            cx.save(move || {
                podscope_settings::save_interface(interface);
                rescue::forget(interface);
            });
        }
    }

    /// `is_changing` says whether a change to a cluster is running.
    fn try_native(&mut self, is_changing: bool, cx: &mut Context<Self>) {
        if !is_changing {
            self.choose(Interface::Native, cx);
        }
        self.restart(is_changing, cx);
    }

    fn decline_native(&mut self, cx: &mut Context<Self>) {
        self.is_native_offered = false;
        let running = self.interfaces.as_ref().map(|it| it.running);
        match running {
            // It was tried, but Podscope could not restart.
            Some(running) if !self.is_running_chosen() => self.choose(running, cx),
            _ => cx.save(podscope_settings::answer_native_offer),
        }
    }

    fn is_running_chosen(&self) -> bool {
        let interfaces = self.interfaces.as_ref();
        interfaces.is_none_or(|it| it.chosen == it.running)
    }

    fn downloaded(&mut self, bytes: Vec<u8>, is_changing: bool, cx: &mut Context<Self>) {
        // Something can have been started during the download.
        if is_changing {
            return self.failed(BUSY.into());
        }
        if let Some(update) = self.state.found().cloned() {
            cx.request(UpdateRequest::Install(Installer { update, bytes }));
        }
    }
}

impl Model for Updates {
    type Message = UpdateMessage;
    type Request = UpdateRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.unsupported.is_none() && self.check_on_start {
            self.check(true, cx);
        }
        let running = self.interfaces.as_ref().map(|it| it.running);
        if running == Some(Interface::Native) {
            cx.save(podscope_settings::answer_native_offer);
        }
    }

    fn update(&mut self, message: UpdateMessage, cx: &mut Context<Self>) {
        use UpdateMessage as U;
        match message {
            U::Check => self.check(false, cx),
            U::Checked(state, tell) => {
                self.state = state;
                self.is_card_open |= tell;
            }
            U::Install => self.install(notice::is_running(), cx),
            U::Progress(percent) => {
                if let State::Downloading(_, shown) = &mut self.state {
                    *shown = percent;
                }
            }
            U::Downloaded(installer) => self.downloaded(installer, notice::is_running(), cx),
            U::Failed(text) => self.failed(text),
            U::Snooze => {
                cx.save(|| podscope_settings::snooze_updates(&updates::today()));
                self.is_card_open = false;
            }
            U::Skip => {
                if let Some(version) = self.state.found().map(|update| update.version.clone()) {
                    cx.save(move || podscope_settings::skip_update(&version));
                }
                self.is_card_open = false;
            }
            U::CloseCard => self.is_card_open = false,
            U::About(is_open) => self.is_about_open = is_open,
            U::CheckOnStart(is_on) => {
                self.check_on_start = is_on;
                cx.save(move || podscope_settings::save_check_for_updates(is_on));
            }
            U::ChooseInterface(interface) => {
                self.is_native_offered = false;
                self.choose(interface, cx);
            }
            U::TryNative => self.try_native(notice::is_running(), cx),
            U::DeclineNative => self.decline_native(cx),
            U::Restart => self.restart(notice::is_running(), cx),
            U::NotRestarted(text) => {
                if let Some(interfaces) = &mut self.interfaces {
                    interfaces.error = Some(text);
                }
            }
            U::OpenLink(url) => {
                debug_assert!(links::ABOUT.iter().any(|(_, known)| *known == url));
                cx.request(UpdateRequest::OpenUrl(url));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(model: &mut Updates, message: UpdateMessage) -> Context<Updates> {
        let mut cx = Context::default();
        model.update(message, &mut cx);
        cx
    }

    /// An update was found at the start.
    fn found() -> Updates {
        let mut model = Updates::default();
        let state = State::Available(updates::made_up("9.0.0", None));
        send(&mut model, UpdateMessage::Checked(state, true));
        model
    }

    #[test]
    fn the_start_looks_for_updates_only_if_allowed() {
        let started = |unsupported, check_on_start| {
            let mut model = Updates {
                unsupported,
                check_on_start,
                ..Updates::default()
            };
            let mut cx = Context::default();
            model.start(&mut cx);
            cx.started()
        };
        assert_eq!(started(None, true), ["check"]);
        assert!(started(None, false).is_empty());
        assert!(started(Some("no"), true).is_empty());
    }

    #[test]
    fn one_check_at_a_time_and_the_card_only_without_being_asked() {
        let mut model = Updates::default();
        assert!(model.can_check());
        let check = |model: &mut Updates| send(model, UpdateMessage::Check).started();
        assert_eq!(check(&mut model), ["check"]);
        assert!(check(&mut model).is_empty());
        let state = State::Available(updates::made_up("9.0.0", None));
        send(&mut model, UpdateMessage::Checked(state, false));
        assert_eq!(model.card_title(), None);
        assert!(!model.can_check());
        assert_eq!(model.status_label(), about_title());

        let mut model = found();
        assert_eq!(
            model.card_title().as_deref(),
            Some("Podscope 9.0.0 is available")
        );
        assert_eq!(model.status_label(), "Update to 9.0.0");
        send(&mut model, UpdateMessage::CloseCard);
        assert_eq!(model.card_title(), None);
        assert!(model.offer().is_some(), "the About window still has it");
    }

    #[test]
    fn an_update_downloads_once_and_a_failure_can_be_tried_again() {
        let mut model = found();
        send(&mut model, UpdateMessage::CloseCard);
        let install = |model: &mut Updates| {
            let mut cx = Context::default();
            model.install(false, &mut cx);
            cx.started()
        };
        assert_eq!(install(&mut model), ["download"]);
        assert!(install(&mut model).is_empty());
        send(&mut model, UpdateMessage::Progress(Some(40)));
        assert_eq!(
            model.offer(),
            Some(Offer::Downloading("Downloading… 40%".into()))
        );
        send(&mut model, UpdateMessage::Failed("No network".into()));
        assert!(model.card_title().is_some(), "a failure is told");
        let error = Some("No network".to_string());
        assert_eq!(
            model.offer(),
            Some(Offer::Ready {
                version: "9.0.0".into(),
                notes: None,
                error
            })
        );
    }

    #[test]
    fn a_running_change_to_a_cluster_stops_the_update() {
        let is_busy = |model: &Updates| {
            matches!(&model.state, State::Failed(text, Some(_)) if text == BUSY)
                && model.card_title().is_some()
        };
        let mut cx = Context::default();
        let mut model = found();
        model.install(true, &mut cx);
        assert!(cx.started().is_empty() && is_busy(&model));
        // Also when it was started during the download.
        let update = || updates::made_up("9.0.0", None);
        model.state = State::Downloading(update(), Some(100));
        model.downloaded(Vec::new(), true, &mut cx);
        assert!(cx.take_requests().is_empty() && is_busy(&model));
        model.state = State::Downloading(update(), Some(100));
        model.downloaded(Vec::new(), false, &mut cx);
        assert!(matches!(
            cx.take_requests()[..],
            [UpdateRequest::Install(_)]
        ));
    }

    #[test]
    fn another_interface_is_offered_with_a_restart() {
        let mut model = Updates::default();
        send(
            &mut model,
            UpdateMessage::ChooseInterface(Interface::Native),
        );
        assert_eq!(model.interfaces, None, "there is no choice");

        model.interfaces = Some(Interfaces {
            running: Interface::Web,
            chosen: Interface::Web,
            error: None,
        });
        let interfaces = |model: &Updates| model.interfaces.clone().unwrap();
        assert_eq!(interfaces(&model).restart_text(), None);
        send(
            &mut model,
            UpdateMessage::ChooseInterface(Interface::Native),
        );
        assert!(interfaces(&model).restart_text().is_some());

        let restart = |model: &mut Updates, is_changing| {
            let mut cx = Context::default();
            model.restart(is_changing, &mut cx);
            cx.take_requests()
        };
        assert!(restart(&mut model, true).is_empty());
        assert_eq!(interfaces(&model).error.as_deref(), Some(BUSY));
        let requests = restart(&mut model, false);
        assert!(matches!(
            requests[..],
            [UpdateRequest::Restart(Interface::Native)]
        ));
        assert_eq!(interfaces(&model).error, None);
        send(&mut model, UpdateMessage::NotRestarted("No file".into()));
        assert_eq!(interfaces(&model).error.as_deref(), Some("No file"));
    }

    /// The web view runs and the native interface is offered.
    fn offered() -> Updates {
        Updates {
            interfaces: Some(Interfaces {
                running: Interface::Web,
                chosen: Interface::Web,
                error: None,
            }),
            is_native_offered: true,
            ..Updates::default()
        }
    }

    #[test]
    fn the_native_interface_is_offered_until_the_user_decides() {
        let choose = || UpdateMessage::ChooseInterface(Interface::Web);
        for message in [UpdateMessage::DeclineNative, choose()] {
            let mut model = offered();
            assert_eq!(model.native_offer(), Some(NativeOffer { error: None }));
            let mut cx = send(&mut model, message);
            assert_eq!(model.native_offer(), None);
            assert!(cx.take_requests().is_empty());
        }
        let mut model = offered();
        let state = State::Available(updates::made_up("9.0.0", None));
        send(&mut model, UpdateMessage::Checked(state, true));
        assert_eq!(model.native_offer(), None, "the new version comes first");
        send(&mut model, UpdateMessage::CloseCard);
        assert!(model.native_offer().is_some());
    }

    #[test]
    fn trying_the_native_interface_restarts_unless_something_is_running() {
        let chosen = |model: &Updates| model.interfaces.as_ref().unwrap().chosen;
        let error = |model: &Updates| model.native_offer().unwrap().error;
        let mut model = offered();
        let mut cx = Context::default();
        model.try_native(true, &mut cx);
        assert!(cx.take_requests().is_empty());
        assert_eq!(chosen(&model), Interface::Web, "nothing is chosen yet");
        assert_eq!(error(&model).as_deref(), Some(BUSY));

        model.try_native(false, &mut cx);
        assert!(matches!(
            cx.take_requests()[..],
            [UpdateRequest::Restart(Interface::Native)]
        ));
        assert_eq!(chosen(&model), Interface::Native);
        send(&mut model, UpdateMessage::NotRestarted("No file".into()));
        assert_eq!(error(&model).as_deref(), Some("No file"));
        send(&mut model, UpdateMessage::DeclineNative);
        assert_eq!(chosen(&model), Interface::Web, "as before");
        assert_eq!(model.native_offer(), None);
    }

    #[test]
    fn putting_an_update_off_closes_the_card() {
        for message in [UpdateMessage::Snooze, UpdateMessage::Skip] {
            let mut model = found();
            // What it saves is not run here.
            send(&mut model, message);
            assert_eq!(model.card_title(), None);
            assert!(model.offer().is_some());
        }
    }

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
