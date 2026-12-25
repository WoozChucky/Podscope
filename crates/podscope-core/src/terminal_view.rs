//! The view of a shell in a container of one Pod.
//!
//! The shell runs in the background and writes to its screen there. The view
//! keeps a copy of what is to be drawn.

use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{self, UnboundedSender};
use k8s_openapi::api::core::v1::Pod;
use keyboard_types::{Code, Key, Modifiers};
use kube::Api;
use podscope_kube::debug::{self, DebugState};
use podscope_kube::exec::{self, ExecProblem};

use crate::debug_container::DebugContainer;
use crate::k8s::ClusterConn;
use crate::logs::pick_container;
use crate::model::{Context, Model, Out};
use crate::palette;
use crate::selection::{Place, Selection};
use crate::settings::locks::locks;
use crate::terminal::key_bytes;
use crate::terminal_session::{
    self as session, exit_message, fetch_containers, open_shell, TermState, TermView, ToShell,
};

pub const LOADING_TEXT: &str = "Loading containers…";
pub const CONNECTING_TEXT: &str = "Connecting terminal…";
pub const HISTORY_TEXT: &str = "Viewing history — scroll down to follow output";
pub const RESTART_HINT: &str = "Restart the shell session";
/// Why a shell ended that could have changed the cluster.
pub const LOCKED_TEXT: &str = "The shell has ended because the cluster is read-only in Podscope.";
pub const STARTING_TEXT: &str = "Pulling the image and starting the debug container…";
/// Instead of what the container runtime says about it.
pub const NO_SHELL_TEXT: &str = "This container has no /bin/sh.";
/// The button beside that, and its hint.
pub const DEBUG: &str = "Debug…";
pub const DEBUG_HINT: &str = "Look into it from a container that has a shell";

// The names of the work.
const CONTAINERS: &str = "containers";
const SESSION: &str = "session";
const DEBUG_CONTAINER: &str = "debug container";

/// The pause between two looks at a debug container that starts.
const CONTAINER_PAUSE: Duration = Duration::from_secs(1);

pub struct TerminalView {
    conn: ClusterConn,
    namespace: String,
    pod: String,
    /// The container to start in, when the caller knows it.
    initial: Option<String>,
    /// The container that was added for this terminal. It ends when the shell
    /// or this view does.
    debug: Option<DebugContainer>,
    /// Why that one does not run yet.
    delay: Option<String>,
    /// The shortest time between two drawings of new output.
    pause: Duration,

    pub containers: Vec<String>,
    /// Empty for the default container of the Pod.
    pub container: String,
    /// The first shell waits for the containers, so that it starts only once.
    pub is_loaded: bool,

    /// Counts the shells, to leave out late news of an earlier one.
    session: u64,
    screen: Arc<Mutex<TermState>>,
    size: (usize, usize),
    shell: Option<UnboundedSender<ToShell>>,
    /// Why there is no shell any more, or none at all.
    pub ended: Option<String>,
    /// The last shell did not start because the container has none.
    pub has_no_shell: bool,
    view: TermView,
    selection: Option<Selection>,
}

pub enum TerminalMessage {
    PickContainer(String),
    Restart,
    /// What a key stands for, from [`TerminalView::key`].
    Input(Vec<u8>),
    /// Text that was typed, with whatever keys that took.
    Text(String),
    Paste(String),
    /// Into the history, or towards the newest output if it is negative.
    Scroll(isize),
    /// The columns and rows there is room for.
    Resize(usize, usize),
    /// The mouse went down on a cell in view, for the so-many-th time.
    SelectFrom(Place, usize),
    SelectTo(Place),
    ClearSelection,

    Containers(Result<Vec<String>, String>),
    /// How far the debug container of this terminal is.
    Debug(DebugState),
    Connected(u64, UnboundedSender<ToShell>),
    /// There is new output on the screen.
    Output(u64),
    Ended(u64, End, String),
}

/// How a shell ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    /// By itself.
    Exited,
    /// It did not start, because the container has no `/bin/sh`.
    NoShell,
    /// The connection was lost, or there was none.
    Lost,
}

type Cx = Context<TerminalView>;
use TerminalMessage as M;

impl TerminalView {
    /// New output is drawn at most once in `pause`.
    pub fn new(
        conn: ClusterConn,
        namespace: &str,
        pod: &str,
        initial: Option<String>,
        pause: Duration,
    ) -> Self {
        Self {
            conn,
            namespace: namespace.to_string(),
            pod: pod.to_string(),
            initial,
            debug: None,
            delay: None,
            pause,
            containers: Vec::new(),
            container: String::new(),
            is_loaded: false,
            session: 0,
            screen: Arc::default(),
            size: (session::COLS, session::ROWS),
            shell: None,
            ended: None,
            has_no_shell: false,
            view: TermView::default(),
            selection: None,
        }
    }

    /// A terminal in a debug container that was added for it.
    pub fn in_debug_container(
        conn: ClusterConn,
        container: DebugContainer,
        pause: Duration,
    ) -> Self {
        let (namespace, pod) = (container.namespace(), container.pod());
        let mut view = Self::new(conn, namespace, pod, None, pause);
        view.container = container.name().to_string();
        view.debug = Some(container);
        view
    }

    // --------------------------------------------------------- to draw it ---

    pub fn view(&self) -> &TermView {
        &self.view
    }

    /// There is nothing to choose between without a second one.
    pub fn has_choice(&self) -> bool {
        self.containers.len() > 1
    }

    pub fn is_connecting(&self) -> bool {
        self.shell.is_none() && self.ended.is_none()
    }

    /// What it waits for, with the reason if that takes longer.
    pub fn waiting_text(&self) -> Option<String> {
        if self.ended.is_some() {
            return None;
        }
        match (self.is_loaded, &self.debug) {
            (true, _) => self.is_connecting().then(|| CONNECTING_TEXT.to_string()),
            (false, None) => Some(LOADING_TEXT.to_string()),
            (false, Some(_)) => Some(match &self.delay {
                Some(delay) => format!("{STARTING_TEXT} {delay}"),
                None => STARTING_TEXT.to_string(),
            }),
        }
    }

    /// Nothing starts again in a debug container that has ended.
    pub fn can_restart(&self) -> bool {
        !self.debug.as_ref().is_some_and(DebugContainer::is_ended)
    }

    /// The columns and rows of the grid.
    pub fn size(&self) -> (usize, usize) {
        self.size
    }

    /// Another shell has another number.
    pub fn session(&self) -> u64 {
        self.session
    }

    /// What a key sends to the shell. `None` leaves it to the window.
    pub fn key(&self, code: Code, key: &Key, modifiers: Modifiers) -> Option<Vec<u8>> {
        if self.ended.is_some() || palette::built_in_shortcut(code, modifiers).is_some() {
            return None;
        }
        key_bytes(
            key,
            modifiers.contains(Modifiers::CONTROL),
            modifiers.contains(Modifiers::ALT),
            modifiers.contains(Modifiers::SHIFT),
        )
    }

    /// The marked columns of a row in view.
    pub fn selected(&self, row: usize) -> Option<Range<usize>> {
        let length = self.view.rows.get(row)?.len();
        self.selection?.columns(self.view.first_row + row, length)
    }

    pub fn selected_text(&self) -> Option<String> {
        let marked = self.selection.filter(|marked| !marked.is_empty())?;
        Some(self.screen().text(&marked))
    }

    // ------------------------------------------------------- to change it ---

    fn screen(&self) -> MutexGuard<'_, TermState> {
        self.screen.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start_session(&mut self, cx: &mut Cx) {
        self.session += 1;
        self.shell = None;
        self.ended = None;
        self.has_no_shell = false;
        self.view = TermView::default();
        self.selection = None;
        let mut screen = TermState::default();
        screen.resize(self.size.0, self.size.1);
        self.screen = Arc::new(Mutex::new(screen));

        let (client, container) = (self.conn.client.clone(), self.container.clone());
        let server = self.conn.server.clone();
        let (namespace, pod) = (self.namespace.clone(), self.pod.clone());
        let (screen, pause, id) = (self.screen.clone(), self.pause, self.session);
        let command = match self.debug {
            Some(_) => debug::shell_command().to_vec(),
            None => vec!["/bin/sh".to_string()],
        };
        cx.start(SESSION, move |out| async move {
            match open_shell(client, &namespace, &pod, container, &command).await {
                Ok(shell) => {
                    let run = run_shell(shell, screen, pause, id, out.clone());
                    tokio::select! {
                        () = run => {}
                        () = until_read_only(&server) => {
                            out.send(M::Ended(id, End::Exited, LOCKED_TEXT.into()));
                        }
                    }
                }
                Err(e) => {
                    out.send(M::Ended(id, End::Lost, e));
                }
            }
        });
    }

    /// Follows the debug container until it runs, or never will.
    fn wait_for_container(&self, container: &DebugContainer, cx: &mut Cx) {
        let pods: Api<Pod> = Api::namespaced(self.conn.client.clone(), &self.namespace);
        let (pod, name) = (self.pod.clone(), container.name().to_string());
        cx.start(DEBUG_CONTAINER, move |out| async move {
            let mut last = None;
            loop {
                let state = match pods.get(&pod).await {
                    Ok(pod) => debug::state(&pod, &name),
                    Err(kube::Error::Api(e)) if e.code == 404 => {
                        DebugState::Ended("The Pod is gone.".into())
                    }
                    // It can still come.
                    Err(e) => DebugState::Starting(Some(format!("{e:#}"))),
                };
                if last.as_ref() != Some(&state) {
                    last = Some(state.clone());
                    let is_waiting = matches!(state, DebugState::Starting(_));
                    if !out.send(M::Debug(state)) || !is_waiting {
                        return;
                    }
                }
                tokio::time::sleep(CONTAINER_PAUSE).await;
            }
        });
    }

    fn send(&self, message: ToShell) {
        // It can have ended by now.
        if let Some(shell) = &self.shell {
            let _ = shell.unbounded_send(message);
        }
    }

    fn input(&self, bytes: Vec<u8>) {
        if self.ended.is_none() && !bytes.is_empty() && !self.conn.is_read_only() {
            self.send(ToShell::Input(bytes));
        }
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        if self.size != (cols, rows) {
            self.size = (cols, rows);
            self.screen().resize(cols, rows);
            self.send(ToShell::Size(cols, rows));
        }
    }

    /// Puts the number of its row in the place of a cell in view.
    fn numbered(&self, place: Place) -> Place {
        Place {
            line: self.view.first_row + place.line,
            ..place
        }
    }
}

/// Ends when nothing may change the cluster any more, whichever Podscope that
/// was decided in.
///
/// New changes are refused at once when the locks cannot be read. What runs goes
/// on for a while, because another program may only hold the file for a moment.
pub(crate) async fn until_read_only(server: &str) {
    const PATIENCE: Duration = Duration::from_secs(10);
    let mut unknown = None;
    loop {
        match locks().if_known(server) {
            Some(lock) if lock.is_read_only() => return,
            Some(_) => unknown = None,
            None if unknown.get_or_insert_with(Instant::now).elapsed() >= PATIENCE => return,
            None => {}
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Runs a shell to its end. Dropping this ends it too.
async fn run_shell(
    mut shell: kube::api::AttachedProcess,
    screen: Arc<Mutex<TermState>>,
    pause: Duration,
    id: u64,
    out: Out<TerminalMessage>,
) {
    let (sender, queue) = mpsc::unbounded();
    let (input, size) = (shell.stdin(), shell.terminal_size());
    let (output, errors) = (shell.stdout(), shell.stderr());
    let status = shell.take_status();
    out.send(M::Connected(id, sender));

    let feed = |bytes: &[u8]| {
        let mut screen = screen.lock().unwrap_or_else(|e| e.into_inner());
        screen.feed(bytes);
    };
    let show = || {
        out.send(M::Output(id));
    };
    let end = async {
        if let Some(status) = status {
            let status = status.await;
            let end = match exec::outcome(status.as_ref()) {
                Err(ExecProblem::Missing) => End::NoShell,
                Err(ExecProblem::Lost | ExecProblem::NotStarted(_)) => End::Lost,
                Ok(()) | Err(ExecProblem::Code(_)) => End::Exited,
            };
            out.send(M::Ended(id, end, exit_message(status.as_ref())));
        }
    };
    futures::join!(
        end,
        session::read_from_shell(output, pause, feed, show),
        session::read_from_shell(errors, pause, feed, show),
        session::write_to_shell(queue, input, size),
    );
}

impl Model for TerminalView {
    type Message = TerminalMessage;
    /// It asks for nothing.
    type Request = ();

    fn start(&mut self, cx: &mut Cx) {
        if let Some(container) = &self.debug {
            return self.wait_for_container(container, cx);
        }
        let (client, namespace) = (self.conn.client.clone(), self.namespace.clone());
        let (pod, wanted) = (self.pod.clone(), self.initial.clone());
        cx.start(CONTAINERS, move |out| async move {
            let found = fetch_containers(&client, &namespace, &pod, wanted.as_deref()).await;
            out.send(M::Containers(found));
        });
    }

    fn update(&mut self, message: TerminalMessage, cx: &mut Cx) {
        match message {
            M::PickContainer(container) => {
                self.container = container;
                self.start_session(cx);
            }
            M::Restart => {
                // The first one starts when the containers are there.
                if self.is_loaded && self.can_restart() {
                    self.start_session(cx);
                }
            }
            M::Input(bytes) => self.input(bytes),
            M::Text(text) => self.input(text.into_bytes()),
            M::Paste(text) => {
                let bytes = self.screen().paste_bytes(&text);
                self.input(bytes);
            }
            M::Scroll(rows) => {
                let offset = self.screen().scrolled(self.view.offset, rows);
                self.view.offset = offset;
            }
            M::Resize(cols, rows) => self.resize(cols, rows),
            M::SelectFrom(place, clicks) => {
                let place = self.numbered(place);
                let marked = self.screen().marked_by_click(place, clicks);
                self.selection = Some(marked);
            }
            M::SelectTo(place) => {
                let place = self.numbered(place);
                if let Some(selection) = &mut self.selection {
                    selection.to = place;
                }
            }
            M::ClearSelection => self.selection = None,

            M::Containers(found) => {
                // Without them, the shell still starts in the default container.
                if let Ok(containers) = found {
                    let container = pick_container(self.initial.as_ref(), &containers);
                    self.container = container.unwrap_or_default();
                    self.containers = containers;
                }
                self.is_loaded = true;
                self.start_session(cx);
            }
            M::Connected(id, shell) if id == self.session => {
                self.shell = Some(shell);
                self.send(ToShell::Size(self.size.0, self.size.1));
            }
            M::Debug(DebugState::Starting(delay)) => self.delay = delay,
            M::Debug(DebugState::Running) => {
                self.is_loaded = true;
                self.start_session(cx);
            }
            M::Debug(DebugState::Ended(why)) => {
                self.is_loaded = true;
                self.ended = Some(why);
                self.debug.iter().for_each(DebugContainer::end);
            }
            M::Ended(id, end, text) if id == self.session => {
                self.has_no_shell = end == End::NoShell;
                self.ended = Some(match &self.debug {
                    // A lost connection can come back.
                    Some(container) if end == End::Exited => {
                        container.end();
                        let text = text.trim_end_matches('.');
                        format!("{text}. The debug container ends with it.")
                    }
                    _ => text,
                });
            }
            // The screen is read again below. Late news are of an earlier shell.
            M::Output(_) | M::Connected(..) | M::Ended(..) => {}
        }
    }

    fn settle(&mut self) {
        let view = self.screen().view(self.view.offset, self.ended.is_some());
        if view.back_to_live {
            // The rows are others now.
            self.selection = None;
        }
        self.view = view;
    }
}

#[cfg(any(test, feature = "test-support"))]
impl TerminalView {
    /// Connects to a shell that is not there. What it gets comes out of the
    /// receiver.
    pub fn test_shell(&self) -> (TerminalMessage, mpsc::UnboundedReceiver<ToShell>) {
        let (sender, receiver) = mpsc::unbounded();
        (M::Connected(self.session, sender), receiver)
    }

    /// Output, as if it had arrived just now.
    pub fn test_output(&self, bytes: &[u8]) -> TerminalMessage {
        self.screen().feed(bytes);
        M::Output(self.session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::locks::Lock;
    use crate::test_support::conn;

    fn send(view: &mut TerminalView, message: TerminalMessage) -> Vec<&'static str> {
        let mut cx = Cx::default();
        view.update(message, &mut cx);
        view.settle();
        cx.started()
    }

    fn found(names: &[&str]) -> TerminalMessage {
        M::Containers(Ok(names.iter().map(|name| name.to_string()).collect()))
    }

    fn new(initial: Option<&str>) -> TerminalView {
        let initial = initial.map(str::to_string);
        let pause = session::RENDER_INTERVAL;
        let mut view = TerminalView::new(conn(), "shop", "web-1", initial, pause);
        let mut cx = Cx::default();
        view.start(&mut cx);
        assert_eq!(cx.started(), [CONTAINERS]);
        view
    }

    /// A view with a running shell, and what that gets.
    fn connected() -> (TerminalView, mpsc::UnboundedReceiver<ToShell>) {
        let mut view = new(None);
        send(&mut view, found(&["db", "web"]));
        let (connected, mut shell) = view.test_shell();
        send(&mut view, connected);
        let size = ToShell::Size(session::COLS, session::ROWS);
        assert_eq!(shell.try_recv().unwrap(), size);
        (view, shell)
    }

    fn text(view: &TerminalView, row: usize) -> String {
        let text: String = view.view().rows[row].iter().map(|cell| cell.ch).collect();
        text.trim_end().to_string()
    }

    #[tokio::test]
    async fn a_lock_stops_the_keys_at_once_and_then_the_shell() {
        let (mut view, mut shell) = connected();
        view.conn.server = "https://shell.example".into();
        locks().set(&view.conn.server, Lock::ReadOnly).unwrap();
        send(&mut view, M::Text("rm".into()));
        assert!(shell.try_recv().is_err());
        until_read_only(&view.conn.server).await;
    }

    #[test]
    fn the_shell_starts_once_in_the_wanted_container() {
        let mut view = new(Some("web"));
        assert!(!view.is_loaded);
        assert!(send(&mut view, M::Restart).is_empty());
        assert_eq!(send(&mut view, found(&["db", "web"])), [SESSION]);
        assert_eq!(view.container, "web");
        assert!(view.has_choice() && view.is_connecting());

        // Without a list it is the default container.
        let mut view = new(Some("web"));
        assert_eq!(send(&mut view, M::Containers(Err("no".into()))), [SESSION]);
        assert!(view.is_loaded && view.container.is_empty() && !view.has_choice());
    }

    #[test]
    fn keys_text_and_pastes_reach_the_shell() {
        let (mut view, mut shell) = connected();
        let none = Modifiers::empty();
        let interrupt = Key::Character("c".into());
        let bytes = view.key(Code::KeyC, &interrupt, Modifiers::CONTROL);
        send(&mut view, M::Input(bytes.unwrap()));
        send(&mut view, M::Text("é".into()));
        let screen = view.test_output(b"\x1b[?2004h");
        send(&mut view, screen);
        send(&mut view, M::Paste("a\nb".into()));
        let mut typed = Vec::new();
        while let Ok(ToShell::Input(bytes)) = shell.try_recv() {
            typed.push(String::from_utf8(bytes).unwrap());
        }
        assert_eq!(typed, ["\u{3}", "é", "\u{1b}[200~a\rb\u{1b}[201~"]);

        // The palette opens from here too.
        let backquote = Key::Character("`".into());
        assert_eq!(
            view.key(Code::Backquote, &backquote, Modifiers::CONTROL),
            None
        );
        let ended = M::Ended(view.session(), End::Exited, "Process exited (0)".into());
        send(&mut view, ended);
        assert_eq!(view.key(Code::Enter, &Key::Enter, none), None);
        send(&mut view, M::Text("x".into()));
        assert!(shell.try_recv().is_err());
    }

    #[test]
    fn a_restart_leaves_nothing_of_the_last_shell() {
        let (mut view, _shell) = connected();
        let output = view.test_output(b"old");
        send(&mut view, output);
        assert_eq!(text(&view, 0), "old");
        assert!(view.view().cursor.is_some());
        let last = view.session();
        send(
            &mut view,
            M::Ended(last, End::Lost, "Connection closed".into()),
        );
        assert_eq!(view.view().cursor, None);

        assert_eq!(send(&mut view, M::Restart), [SESSION]);
        assert!(view.ended.is_none() && view.is_connecting());
        assert_ne!(view.session(), last);
        assert_eq!(text(&view, 0), "");
        send(&mut view, M::Ended(last, End::Exited, "late".into()));
        assert!(view.ended.is_none());

        let pick = M::PickContainer("web".into());
        assert_eq!(send(&mut view, pick), [SESSION]);
        assert_eq!(view.container, "web");
    }

    #[test]
    fn a_container_without_a_shell_is_known() {
        let (mut view, _shell) = connected();
        let ended = |view: &TerminalView, end| M::Ended(view.session(), end, "why".into());
        let message = ended(&view, End::NoShell);
        send(&mut view, message);
        assert!(view.has_no_shell && view.can_restart());
        send(&mut view, M::PickContainer("web".into()));
        assert!(!view.has_no_shell);
        let message = ended(&view, End::Lost);
        send(&mut view, message);
        assert!(!view.has_no_shell);
    }

    /// A terminal for a debug container that does not run yet.
    fn debugging() -> (TerminalView, DebugContainer) {
        let container = DebugContainer::new(&conn(), "shop", "web-1", "debug-abc");
        let pause = session::RENDER_INTERVAL;
        let mut view = TerminalView::in_debug_container(conn(), container.clone(), pause);
        let mut cx = Cx::default();
        view.start(&mut cx);
        assert_eq!(cx.started(), [DEBUG_CONTAINER]);
        (view, container)
    }

    #[test]
    fn a_debug_container_says_why_it_does_not_start() {
        let (mut view, container) = debugging();
        assert_eq!(view.waiting_text().as_deref(), Some(STARTING_TEXT));
        let delay = Some("ErrImagePull: not found".to_string());
        send(&mut view, M::Debug(DebugState::Starting(delay)));
        let text = view.waiting_text().unwrap();
        assert!(text.ends_with("ErrImagePull: not found"), "{text}");
        assert!(send(&mut view, M::Restart).is_empty());

        // The shell starts when it runs.
        assert_eq!(send(&mut view, M::Debug(DebugState::Running)), [SESSION]);
        assert_eq!(view.waiting_text().as_deref(), Some(CONNECTING_TEXT));
        assert_eq!(view.container, "debug-abc");
        assert!(!container.is_ended());

        let (mut view, container) = debugging();
        send(
            &mut view,
            M::Debug(DebugState::Ended("The Pod is gone.".into())),
        );
        assert_eq!(view.ended.as_deref(), Some("The Pod is gone."));
        assert!(container.is_ended() && view.waiting_text().is_none());
    }

    #[test]
    fn a_debug_container_ends_with_its_shell_but_not_with_the_connection() {
        let (mut view, container) = debugging();
        send(&mut view, M::Debug(DebugState::Running));
        let lost = M::Ended(view.session(), End::Lost, "Connection closed".into());
        send(&mut view, lost);
        assert!(!container.is_ended());
        assert_eq!(send(&mut view, M::Restart), [SESSION]);

        let exited = M::Ended(view.session(), End::Exited, "Process exited (0)".into());
        send(&mut view, exited);
        assert!(container.is_ended() && !view.can_restart());
        assert!(send(&mut view, M::Restart).is_empty());
        let text = view.ended.clone().unwrap();
        assert!(text.starts_with("Process exited (0)."), "{text}");
    }

    #[test]
    fn the_shell_hears_of_a_new_size_once() {
        let (mut view, mut shell) = connected();
        send(&mut view, M::Resize(80, 10));
        send(&mut view, M::Resize(80, 10));
        assert_eq!(shell.try_recv().unwrap(), ToShell::Size(80, 10));
        assert!(shell.try_recv().is_err());
        assert_eq!(view.view().rows.len(), 10);
        // The next one starts with it.
        send(&mut view, M::Restart);
        assert_eq!(view.view().rows[0].len(), 80);
        let (connected, mut shell) = view.test_shell();
        send(&mut view, connected);
        assert_eq!(shell.try_recv().unwrap(), ToShell::Size(80, 10));
    }

    #[test]
    fn the_history_stays_in_view_until_a_program_takes_the_screen() {
        let (mut view, _shell) = connected();
        for n in 0..session::ROWS + 9 {
            let output = view.test_output(format!("line {n}\r\n").as_bytes());
            send(&mut view, output);
        }
        assert_eq!(text(&view, 0), "line 10");
        send(&mut view, M::Scroll(session::SCROLL_STEP));
        assert_eq!((text(&view, 0).as_str(), view.view().offset), ("line 7", 3));
        send(&mut view, M::Scroll(-2));
        assert_eq!(view.view().offset, 1);

        let place = |line, column| Place { line, column };
        send(&mut view, M::SelectFrom(place(0, 5), 1));
        assert_eq!(view.selected_text(), None);
        send(&mut view, M::SelectTo(place(1, 4)));
        assert_eq!(view.selected_text().unwrap(), "9\nline");
        assert_eq!(view.selected(1), Some(0..4));
        // The mark stays on its text when the view moves.
        send(&mut view, M::Scroll(-1));
        assert_eq!(view.selected(0), Some(0..4));
        assert_eq!(view.selected_text().unwrap(), "9\nline");

        send(&mut view, M::Scroll(5));
        let output = view.test_output(b"\x1b[?1049h");
        send(&mut view, output);
        assert_eq!((view.view().offset, view.selected_text()), (0, None));
    }
}
