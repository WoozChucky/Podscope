//! The view of the logs of one Pod or of all Pods of a workload: which lines
//! there are, and what is looked for in them.

mod sources;
mod workload;

use futures::StreamExt;
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::LabelSelector;
use k8s_openapi::jiff::Timestamp;
use kube::api::Api;
use kube::Client;
use regex::Regex;

use crate::ansi;
use crate::logs::{self, LogEvent, Match, Piece, Role, SearchState};
use crate::model::{Context, Model, Out};
use crate::selection::{word_at, Place, Selection};
use sources::{Batch, LogPod};
use workload::Workload;

pub use workload::{Loaded, PodChoice};

/// What is asked of the list to choose a container from.
pub const CONTAINER_HINT: &str = "Container (all-container logs are combined in arrival order)";
pub const ALL_CONTAINERS: &str = "All containers";
/// What is asked of the list to choose a Pod from.
pub const POD_HINT: &str = "Pod (the logs of all Pods are combined)";
pub const ALL_PODS: &str = "All Pods";

/// Lines that are read at once from streams that have many.
const BATCH: usize = 1000;

// The names of the work.
const STREAM: &str = "stream";
const DOWNLOAD: &str = "download";

/// Whose logs they are.
enum Of {
    /// The Pod with this name.
    Pod(String),
    Workload(Box<Workload>),
}

/// What is known of a line besides its text.
#[derive(Clone, Copy)]
pub struct About {
    /// Where in the workload it is from.
    source: Option<usize>,
    /// Said by the view, not by a container.
    is_note: bool,
    at: Option<Timestamp>,
    columns: usize,
}

/// A line of one of several Pods.
pub struct Entry {
    /// As it arrived, with its timestamp and the codes that carry the colors.
    raw: String,
    plain: String,
    about: About,
}

pub struct LogView {
    client: Client,
    namespace: String,
    of: Of,
    /// The container to show first, when the caller knows it.
    initial: Option<String>,

    /// Empty until the first stream found out.
    pub containers: Vec<String>,
    /// The container that is shown, or `None` for all.
    pub container: Option<String>,
    pub follow: bool,
    pub timestamps: bool,
    pub previous: bool,

    /// As they arrived, with the codes that carry the colors.
    lines: Vec<String>,
    /// The same without them, to search in. No match can be inside a code.
    plain: Vec<String>,
    about: Vec<About>,
    /// How many lines there were before the first one here.
    dropped: usize,
    /// The place of the longest line and its columns.
    longest: Option<(usize, usize)>,
    /// Counts the changes to the lines.
    version: u64,
    /// Counts the streams, to leave out late lines of an earlier one.
    run: u64,
    pub is_streaming: bool,
    /// One for each container that failed.
    errors: Vec<String>,
    pub error: Option<String>,

    pub query: String,
    pub case_sensitive: bool,
    pub is_regex: bool,
    pub is_filter: bool,
    pattern: Option<Regex>,
    search: SearchState,
    active: usize,

    pub is_downloading: bool,
    /// By line, and byte in the text of [`LogView::text`].
    selection: Option<Selection>,
}

pub enum LogMessage {
    PickContainer(Option<String>),
    /// One of the Pods of the workload, or `None` for all.
    PickPod(Option<String>),
    Follow(bool),
    Timestamps(bool),
    Previous(bool),
    /// Drops the lines. The stream goes on.
    Clear,
    Retry,

    Search(String),
    ToggleCase,
    ToggleRegex,
    ToggleFilter,
    NextMatch,
    PreviousMatch,

    DownloadShown,
    DownloadAll,

    /// The mouse went down on a shown line, for the so-many-th time.
    SelectFrom(Place, usize),
    SelectTo(Place),
    SelectAll,

    Containers(u64, Result<Vec<String>, String>),
    Arrived(u64, Arrived),
    Ended(u64),
    Downloaded(String),

    /// The Pods that the workload has now.
    Pods(Result<Vec<LogPod>, String>),
    /// The last lines of all of them.
    Loaded(u64, Vec<Loaded>),
    /// What their streams had since the last time.
    Batches(u64, Vec<Batch>),
}

/// What the streams had at one time.
#[derive(Default)]
pub struct Arrived {
    lines: Vec<String>,
    plain: Vec<String>,
    about: Vec<About>,
    /// The containers that failed, and why.
    errors: Vec<(String, String)>,
}

impl Arrived {
    fn new(events: Vec<LogEvent>, all_containers: bool, timestamps: bool) -> Self {
        let mut arrived = Self::default();
        for (container, line) in events {
            match line {
                Ok(line) => {
                    let line = logs::shown_line(&container, line, all_containers, timestamps);
                    let plain = ansi::strip(&line);
                    let about = About {
                        source: None,
                        is_note: false,
                        at: None,
                        columns: logs::columns(&plain),
                    };
                    arrived.push(Entry {
                        raw: line,
                        plain,
                        about,
                    });
                }
                Err(e) => arrived.errors.push((container, e)),
            }
        }
        arrived
    }

    fn push(&mut self, entry: Entry) {
        self.lines.push(entry.raw);
        self.plain.push(entry.plain);
        self.about.push(entry.about);
    }
}

pub enum LogRequest {
    /// Scroll to one of the lines shown.
    ShowLine(usize),
    /// Let the user choose where to save this text.
    Save { name: String, text: String },
}

type Cx = Context<LogView>;
use LogMessage as M;

impl LogView {
    /// The logs of one Pod.
    pub fn new(client: Client, namespace: &str, pod: &str, initial: Option<String>) -> Self {
        Self::with(client, namespace, Of::Pod(pod.to_string()), initial)
    }

    /// The logs of the Pods that belong to a workload, also of those to come.
    pub fn of_workload(
        client: Client,
        namespace: &str,
        kind: &str,
        name: &str,
        pods: LabelSelector,
    ) -> Self {
        let workload = Workload::new(kind, name, pods);
        Self::with(client, namespace, Of::Workload(Box::new(workload)), None)
    }

    fn with(client: Client, namespace: &str, of: Of, initial: Option<String>) -> Self {
        Self {
            client,
            namespace: namespace.to_string(),
            of,
            container: initial.clone(),
            initial,
            containers: Vec::new(),
            follow: true,
            timestamps: false,
            previous: false,
            lines: Vec::new(),
            plain: Vec::new(),
            about: Vec::new(),
            dropped: 0,
            longest: None,
            version: 0,
            run: 0,
            is_streaming: false,
            errors: Vec::new(),
            error: None,
            query: String::new(),
            case_sensitive: false,
            is_regex: false,
            is_filter: false,
            pattern: None,
            search: SearchState::default(),
            active: 0,
            is_downloading: false,
            selection: None,
        }
    }

    // --------------------------------------------------------- to draw it ---

    /// How many lines are shown. The others are counted from 0 to this.
    pub fn len(&self) -> usize {
        self.search.shown_count(self.lines.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn count_text(&self) -> String {
        format!("{} lines", self.len())
    }

    /// Changes whenever the lines do. Who follows them scrolls to the end then.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The pieces to draw of one of the lines shown.
    pub fn pieces(&self, shown: usize) -> Vec<Piece> {
        let index = self.search.buffer_index(shown);
        let (mut raw, about) = (self.lines[index].as_str(), &self.about[index]);
        let active = self.active_match().filter(|m| m.line_idx == shown);
        let active = active.map(|m| (m.start, m.end));
        let matches = self.search.matches_on(shown);
        if about.is_note {
            let mut pieces = logs::layout_line(raw, false, matches, active);
            pieces.iter_mut().for_each(|piece| piece.role = Role::Note);
            return pieces;
        }
        // Lines of several Pods always have it, to order them.
        if about.source.is_some() && !self.timestamps {
            raw = logs::without_ts(raw);
        }
        logs::layout_line_of(self.origin(index), raw, self.timestamps, matches, active)
    }

    /// The Pod that a line starts with, and the number of its color.
    fn origin(&self, index: usize) -> Option<(&str, usize)> {
        let About {
            source, is_note, ..
        } = self.about[index];
        let workload = self.workload().filter(|_| !is_note)?;
        workload.origin(source?)
    }

    /// The full name of the Pod that a shown line starts with, if there was only
    /// room for a part of it.
    pub fn cut_name(&self, shown: usize) -> Option<&str> {
        let (name, _) = self.origin(self.search.buffer_index(shown))?;
        (logs::short_name(name) != name).then_some(name)
    }

    /// The text of one of the lines shown, as it is drawn.
    pub fn text(&self, shown: usize) -> String {
        let pieces = self.pieces(shown).into_iter();
        pieces.map(|piece| piece.text).collect()
    }

    /// The columns of the longest line, also if it is not shown.
    pub fn longest(&self) -> usize {
        self.longest.map_or(0, |(_, columns)| columns)
    }

    pub fn is_searching(&self) -> bool {
        !self.query.is_empty()
    }

    pub fn has_matches(&self) -> bool {
        !self.search.matches.is_empty()
    }

    /// What the search box says about its matches.
    pub fn match_text(&self) -> String {
        self.search.count_text(self.active_index())
    }

    pub fn filter_hint(&self) -> &'static str {
        match self.is_filter {
            true => "Filtering: showing only matching lines",
            false => "Filter to matching lines",
        }
    }

    pub fn can_download(&self) -> bool {
        !self.is_empty() && !self.is_downloading
    }

    pub fn download_hint(&self) -> &'static str {
        match self.is_downloading {
            true => "Downloading logs…",
            false => "Download logs",
        }
    }

    /// The marked bytes in the text of one of the lines shown.
    pub fn selected(&self, shown: usize, length: usize) -> Option<std::ops::Range<usize>> {
        self.selection?.columns(self.line_number(shown), length)
    }

    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection.filter(|marked| !marked.is_empty())?;
        let (first, last) = selection.lines();
        let shown = (0..self.len()).skip_while(|shown| self.line_number(*shown) < first);
        let shown = shown.take_while(|shown| self.line_number(*shown) <= last);
        let marked = shown.filter_map(|shown| {
            let text = self.text(shown);
            let columns = selection.columns(self.line_number(shown), text.len())?;
            let marked = text.get(columns.clone())?;
            // Elsewhere, a name is of no use without its middle.
            let full = self.cut_name(shown).filter(|_| columns.start == 0);
            Some(match full {
                Some(name) => match marked.strip_prefix(&logs::short_name(name)) {
                    Some(rest) => format!("{name}{rest}"),
                    None => marked.to_string(),
                },
                None => marked.to_string(),
            })
        });
        let marked: Vec<_> = marked.collect();
        (!marked.is_empty()).then(|| marked.join("\n"))
    }

    fn active_index(&self) -> usize {
        self.search.active_index(self.active)
    }

    fn active_match(&self) -> Option<&Match> {
        self.search.matches.get(self.active_index())
    }

    /// The number of a shown line, which it keeps when others go away.
    fn line_number(&self, shown: usize) -> usize {
        self.dropped + self.search.buffer_index(shown)
    }

    // ------------------------------------------------------- to change it ---

    fn clear(&mut self) {
        self.dropped += self.lines.len();
        self.lines.clear();
        self.plain.clear();
        self.about.clear();
        self.longest = None;
        self.selection = None;
        self.error = None;
        self.version += 1;
        self.search_all();
    }

    /// Starts the stream again with the options there are now.
    fn restart(&mut self, cx: &mut Cx) {
        let Of::Pod(pod) = &self.of else {
            return self.restart_workload(cx);
        };
        let pod = pod.clone();
        self.clear();
        self.errors.clear();
        self.run += 1;
        let run = self.run;
        if !self.containers.is_empty() {
            return self.stream(pod, cx);
        }
        let (client, namespace) = (self.client.clone(), self.namespace.clone());
        cx.start(STREAM, move |out| async move {
            let found = logs::fetch_log_containers(&client, &namespace, &pod).await;
            out.send(M::Containers(run, found));
        });
    }

    fn stream(&mut self, pod: String, cx: &mut Cx) {
        let containers = self.selected_containers();
        if containers.is_empty() {
            self.is_streaming = false;
            self.error = Some(logs::NO_CONTAINERS.to_string());
            return;
        }
        self.is_streaming = true;
        let run = self.run;
        let (all_containers, timestamps) = (self.container.is_none(), self.timestamps);
        let params = logs::stream_params(self.follow, timestamps, self.previous);
        let api = Api::<Pod>::namespaced(self.client.clone(), &self.namespace);
        cx.start(STREAM, move |out| async move {
            let streams = logs::open_log_streams(api, &pod, &containers, &params);
            let mut batches = streams.ready_chunks(BATCH);
            while let Some(events) = batches.next().await {
                let arrived = Arrived::new(events, all_containers, timestamps);
                out.send(M::Arrived(run, arrived));
            }
            out.send(M::Ended(run));
        });
    }

    fn selected_containers(&self) -> Vec<String> {
        logs::selected_containers(self.container.clone(), &self.containers)
    }

    fn add(&mut self, arrived: Arrived) {
        for (container, error) in arrived.errors {
            self.error = Some(logs::add_stream_error(&mut self.errors, &container, &error));
        }
        if arrived.lines.is_empty() {
            return;
        }
        let old = self.lines.len();
        logs::push_lines(&mut self.lines, arrived.lines);
        logs::push_lines(&mut self.about, arrived.about);
        let dropped = logs::push_lines(&mut self.plain, arrived.plain);
        self.dropped += dropped;
        self.version += 1;
        // More can arrive at once than there is room for.
        let kept = old.saturating_sub(dropped);
        let longest = self.longest.take();
        let longest = longest.and_then(|(index, n)| Some((index.checked_sub(dropped)?, n)));
        // All have to be looked at when the longest one went away.
        let from = if longest.is_some() { kept } else { 0 };
        let new = self.about.iter().enumerate().skip(from);
        let new = new.map(|(index, about)| (index, about.columns));
        self.longest = longest.into_iter().chain(new).max_by_key(|(_, n)| *n);
        if let Some(pattern) = &self.pattern {
            let gone = self.search.drop_lines(dropped.min(old));
            self.active = self.active.saturating_sub(gone);
            self.search.add_lines(pattern, &self.plain, kept);
        }
    }

    fn search_all(&mut self) {
        let (case_sensitive, is_regex) = (self.case_sensitive, self.is_regex);
        self.pattern = match self.is_searching() {
            true => logs::search_pattern(&self.query, case_sensitive, is_regex),
            false => None,
        };
        self.search = logs::compute_search_state(
            &self.query,
            case_sensitive,
            is_regex,
            self.is_filter,
            &self.plain,
        );
    }

    /// Looks for something else, and goes to its first match.
    fn new_search(&mut self, cx: &mut Cx) {
        self.search_all();
        self.active = 0;
        if self.is_searching() {
            self.follow = false;
            self.show_active(cx);
        }
    }

    /// Goes to a match. New lines do not take the view back to the end then.
    fn go_to_match(&mut self, index: usize, cx: &mut Cx) {
        if self.has_matches() {
            self.active = logs::wrap_match(index, self.search.matches.len());
            self.follow = false;
            self.show_active(cx);
        }
    }

    fn show_active(&self, cx: &mut Cx) {
        if let Some(found) = self.active_match() {
            cx.request(LogRequest::ShowLine(found.line_idx));
        }
    }

    fn save(&self, text: String, cx: &mut Cx) {
        let name = logs::log_file_name(match &self.of {
            Of::Pod(pod) => pod,
            Of::Workload(workload) => workload.shown_name(),
        });
        cx.request(LogRequest::Save { name, text });
    }

    fn download_all(&mut self, cx: &mut Cx) {
        self.is_downloading = true;
        let Of::Pod(pod) = &self.of else {
            return self.download_workload(cx);
        };
        let (client, namespace) = (self.client.clone(), self.namespace.clone());
        let (pod, containers) = (pod.clone(), self.selected_containers());
        let all_containers = self.container.is_none();
        let (timestamps, previous) = (self.timestamps, self.previous);
        cx.start(DOWNLOAD, move |out: Out<M>| async move {
            let text = logs::fetch_all_logs(
                client,
                &namespace,
                &pod,
                &containers,
                all_containers,
                timestamps,
                previous,
            );
            out.send(M::Downloaded(text.await));
        });
    }

    /// Puts the number of the line in a place on one of the lines shown.
    fn numbered(&self, place: Place) -> Option<Place> {
        let last = self.len().checked_sub(1)?;
        Some(Place {
            line: self.line_number(place.line.min(last)),
            ..place
        })
    }

    fn select_from(&mut self, place: Place, clicks: usize) {
        let Some(numbered) = self.numbered(place) else {
            return;
        };
        let text = || self.text(place.line.min(self.len() - 1));
        self.selection = Some(match clicks {
            0 | 1 => Selection::at(numbered),
            2 => {
                let text = text();
                let word = word_at(text.char_indices(), text.len(), place.column);
                Selection::on(numbered.line, word)
            }
            _ => Selection::on(numbered.line, 0..text().len()),
        });
    }

    fn select_all(&mut self) {
        let Some(last) = self.len().checked_sub(1) else {
            return;
        };
        self.selection = Some(Selection {
            from: Place {
                line: self.line_number(0),
                column: 0,
            },
            to: Place {
                line: self.line_number(last),
                column: self.text(last).len(),
            },
        });
    }
}

impl Model for LogView {
    type Message = LogMessage;
    type Request = LogRequest;

    fn start(&mut self, cx: &mut Cx) {
        if let Of::Workload(_) = self.of {
            self.watch_pods(cx);
        }
        self.restart(cx);
    }

    fn update(&mut self, message: LogMessage, cx: &mut Cx) {
        match message {
            M::PickContainer(container) => {
                self.container = container;
                self.restart(cx);
            }
            M::PickPod(pod) => self.pick_pod(pod, cx),
            M::Follow(on) => {
                self.follow = on;
                self.restart(cx);
            }
            M::Timestamps(on) => {
                self.timestamps = on;
                self.restart(cx);
            }
            M::Previous(on) => {
                self.previous = on;
                self.restart(cx);
            }
            M::Clear => {
                self.clear();
                if let Of::Workload(workload) = &mut self.of {
                    workload.forget_lines();
                }
            }
            M::Retry => {
                if let Of::Workload(_) = self.of {
                    self.watch_pods(cx);
                }
                self.restart(cx);
            }

            M::Search(query) => {
                self.query = query;
                self.new_search(cx);
            }
            M::ToggleCase => {
                self.case_sensitive = !self.case_sensitive;
                self.new_search(cx);
            }
            M::ToggleRegex => {
                self.is_regex = !self.is_regex;
                self.new_search(cx);
            }
            M::ToggleFilter => {
                self.is_filter = !self.is_filter;
                self.new_search(cx);
            }
            M::NextMatch => self.go_to_match(self.active_index() + 1, cx),
            M::PreviousMatch => {
                let count = self.search.matches.len();
                self.go_to_match(logs::previous_match(self.active_index(), count), cx);
            }

            M::DownloadShown => self.save(self.search.visible_text(&self.plain), cx),
            M::DownloadAll => self.download_all(cx),
            M::Downloaded(text) => {
                self.is_downloading = false;
                self.save(text, cx);
            }

            M::SelectFrom(place, clicks) => self.select_from(place, clicks),
            M::SelectTo(place) => {
                let place = self.numbered(place);
                if let (Some(selection), Some(place)) = (&mut self.selection, place) {
                    selection.to = place;
                }
            }
            M::SelectAll => self.select_all(),

            M::Containers(run, found) if run == self.run => match found {
                Ok(containers) => {
                    self.container = logs::pick_container(self.initial.as_ref(), &containers);
                    self.containers = containers;
                    if let Of::Pod(pod) = &self.of {
                        self.stream(pod.clone(), cx);
                    }
                }
                Err(e) => {
                    self.is_streaming = false;
                    self.error = Some(e);
                }
            },
            M::Arrived(run, arrived) if run == self.run => self.add(arrived),
            M::Ended(run) if run == self.run => self.is_streaming = false,
            M::Pods(pods) => self.pods_changed(pods, cx),
            M::Loaded(run, loaded) if run == self.run => self.loaded(loaded, cx),
            M::Batches(run, batches) if run == self.run => self.batches(batches, cx),
            // They are from a stream that was started again since.
            M::Containers(..) | M::Arrived(..) | M::Ended(_) | M::Loaded(..) | M::Batches(..) => {}
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl LogView {
    /// The containers, as if they were found just now.
    pub fn test_containers(&self, names: &[&str]) -> LogMessage {
        M::Containers(self.run, Ok(names.iter().map(|n| n.to_string()).collect()))
    }

    /// Lines, as if they had arrived just now.
    pub fn test_lines(&self, lines: impl IntoIterator<Item = String>) -> LogMessage {
        let events = lines.into_iter().map(|line| ("web".to_string(), Ok(line)));
        M::Arrived(self.run, Arrived::new(events.collect(), false, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::conn;

    fn send(view: &mut LogView, message: LogMessage) -> Cx {
        let mut cx = Cx::default();
        view.update(message, &mut cx);
        cx
    }

    fn add(view: &mut LogView, lines: &[&str]) -> Cx {
        send(view, view.test_lines(lines.iter().map(|l| l.to_string())))
    }

    /// A view that streams a container and has these lines.
    fn view(lines: &[&str]) -> LogView {
        let mut view = LogView::new(conn().client, "shop", "web-1", None);
        view.start(&mut Cx::default());
        let found = view.test_containers(&["db", "web"]);
        assert_eq!(send(&mut view, found).started(), [STREAM]);
        add(&mut view, lines);
        view
    }

    fn shown(view: &LogView) -> Vec<String> {
        (0..view.len()).map(|line| view.text(line)).collect()
    }

    /// The line to scroll to, if the update asked for that.
    fn goes_to(mut cx: Cx) -> Option<usize> {
        let requests = cx.take_requests().into_iter();
        let mut lines = requests.map(|request| match request {
            LogRequest::ShowLine(line) => line,
            LogRequest::Save { .. } => panic!("nothing was to be saved"),
        });
        lines.next()
    }

    #[test]
    fn it_streams_the_wanted_container_or_the_first() {
        let start = |initial: Option<&str>, names: &[&str]| {
            let initial = initial.map(str::to_string);
            let mut view = LogView::new(conn().client, "shop", "web-1", initial);
            let mut cx = Cx::default();
            view.start(&mut cx);
            assert_eq!(cx.started(), [STREAM]);
            let found = view.test_containers(names);
            let started = send(&mut view, found).started();
            (view, started)
        };
        let (view, _) = start(Some("web"), &["db", "web"]);
        assert_eq!(view.container.as_deref(), Some("web"));
        let (view, started) = start(Some("gone"), &["db", "web"]);
        assert_eq!(view.container.as_deref(), Some("db"));
        assert!(view.is_streaming && started == [STREAM]);

        let (view, started) = start(None, &[]);
        assert_eq!(view.error.as_deref(), Some(logs::NO_CONTAINERS));
        assert!(!view.is_streaming && started.is_empty());
    }

    #[test]
    fn a_new_option_starts_the_stream_again_and_leaves_out_late_lines() {
        let mut view = view(&["old"]);
        let late = view.test_lines(["late".to_string()]);
        let ended = M::Ended(view.run);
        assert_eq!(send(&mut view, M::Previous(true)).started(), [STREAM]);
        assert!(view.is_empty() && view.previous && view.is_streaming);
        send(&mut view, late);
        send(&mut view, ended);
        assert!(view.is_empty() && view.is_streaming);
        add(&mut view, &["new"]);
        assert_eq!(shown(&view), ["new"]);

        assert_eq!(send(&mut view, M::PickContainer(None)).started(), [STREAM]);
        assert_eq!(view.selected_containers(), ["db", "web"]);
        // The lines go, but not the stream.
        add(&mut view, &["new"]);
        assert!(send(&mut view, M::Clear).started().is_empty());
        assert!(view.is_empty() && view.is_streaming);
    }

    #[test]
    fn a_pod_that_cannot_be_read_can_be_tried_again() {
        let mut view = LogView::new(conn().client, "shop", "web-1", None);
        view.start(&mut Cx::default());
        let failed = M::Containers(view.run, Err("forbidden".into()));
        assert!(send(&mut view, failed).started().is_empty());
        assert_eq!(view.error.as_deref(), Some("forbidden"));
        assert_eq!(send(&mut view, M::Retry).started(), [STREAM]);
        assert_eq!(view.error, None);
    }

    #[test]
    fn a_failed_container_leaves_the_lines_of_the_others() {
        let mut view = view(&[]);
        let mut fail = |name: &str, line: Result<String, String>| {
            let events = vec![(name.to_string(), line)];
            let message = M::Arrived(view.run, Arrived::new(events, true, false));
            send(&mut view, message);
        };
        fail("db", Err("denied".into()));
        fail("web", Ok("hello".into()));
        fail("init", Err("gone".into()));
        assert_eq!(shown(&view), ["[web] hello"]);
        assert_eq!(view.error.as_deref(), Some("[db] denied · [init] gone"));
    }

    // Line numbers of matches are only valid for the lines they were found in.
    #[test]
    fn the_filter_follows_the_lines_at_once() {
        let mut view = view(&["one", "two", "one"]);
        send(&mut view, M::Search("one".into()));
        send(&mut view, M::ToggleFilter);
        assert_eq!(shown(&view), ["one", "one"]);
        assert_eq!(view.filter_hint(), "Filtering: showing only matching lines");
        add(&mut view, &["three", "one more"]);
        assert_eq!(shown(&view), ["one", "one", "one more"]);
        assert_eq!(view.count_text(), "3 lines");
        send(&mut view, M::Clear);
        assert!(view.is_empty() && !view.has_matches());
    }

    #[test]
    fn a_search_goes_to_its_first_match_and_stops_following() {
        let mut view = view(&["a", "b foo", "foo"]);
        assert!(view.follow);
        let cx = send(&mut view, M::Search("foo".into()));
        assert!(cx.started().is_empty());
        assert_eq!((goes_to(cx), view.follow), (Some(1), false));
        assert_eq!(view.match_text(), "1 of 2");
        assert_eq!(goes_to(send(&mut view, M::NextMatch)), Some(2));
        assert_eq!(view.match_text(), "2 of 2");
        // New lines leave the match where it is.
        assert_eq!(goes_to(add(&mut view, &["foo"])), None);
        assert_eq!(view.match_text(), "2 of 3");
        assert_eq!(goes_to(send(&mut view, M::NextMatch)), Some(3));
        assert_eq!(goes_to(send(&mut view, M::NextMatch)), Some(1));
        assert_eq!(goes_to(send(&mut view, M::PreviousMatch)), Some(3));
        // Another search starts over.
        assert_eq!(goes_to(send(&mut view, M::ToggleCase)), Some(1));
        assert_eq!(goes_to(send(&mut view, M::Search("none".into()))), None);
        assert_eq!(goes_to(send(&mut view, M::NextMatch)), None);
        assert_eq!(view.match_text(), "No matches");
        send(&mut view, M::Search("[".into()));
        send(&mut view, M::ToggleRegex);
        assert_eq!(view.match_text(), "Invalid expression");
    }

    #[test]
    fn the_active_match_is_marked_on_its_line() {
        let mut view = view(&["foo foo"]);
        send(&mut view, M::Search("foo".into()));
        send(&mut view, M::NextMatch);
        let pieces = view.pieces(0);
        let marks: Vec<_> = pieces.iter().map(|p| (p.hl, p.active)).collect();
        assert_eq!(marks, [(true, false), (false, false), (true, true)]);
    }

    #[test]
    fn it_keeps_the_newest_lines_when_there_are_too_many() {
        let mut view = view(&["first and longest line"]);
        send(&mut view, M::Search("line 7".into()));
        assert_eq!(view.longest(), 22);
        let version = view.version();
        let many = |from: usize| (from..from + logs::MAX_LINES).map(|n| format!("line {n}"));
        for from in [0, logs::MAX_LINES] {
            let lines = view.test_lines(many(from));
            send(&mut view, lines);
        }
        assert_eq!(view.version(), version + 2);
        assert_eq!(view.len(), logs::MAX_LINES);
        assert_eq!(view.text(0), "line 50000");
        assert_eq!(view.longest(), "line 50000".len());
        let new_search = logs::compute_search_state("line 7", false, false, false, &view.plain);
        assert!(view.search == new_search);
    }

    #[test]
    fn downloads_have_what_is_shown_or_all_there_is() {
        let mut view = view(&["\u{1b}[31mfoo\u{1b}[0m", "bar"]);
        let saved = |mut cx: Cx| match cx.take_requests().pop() {
            Some(LogRequest::Save { name, text }) => (name, text),
            _ => panic!("something was to be saved"),
        };
        send(&mut view, M::Search("foo".into()));
        send(&mut view, M::ToggleFilter);
        let file = saved(send(&mut view, M::DownloadShown));
        assert_eq!(file, ("web-1.log".to_string(), "foo".to_string()));

        assert!(view.can_download());
        assert_eq!(send(&mut view, M::DownloadAll).started(), [DOWNLOAD]);
        assert!(!view.can_download());
        assert_eq!(view.download_hint(), "Downloading logs…");
        let file = saved(send(&mut view, M::Downloaded("all".into())));
        assert_eq!(file.1, "all");
        assert!(view.can_download());
    }

    #[test]
    fn marked_text_is_what_is_shown_and_stays_with_its_lines() {
        let mut view = view(&["\u{1b}[32mok\u{1b}[0m one", "skip", "two words"]);
        let place = |line, column| Place { line, column };
        send(&mut view, M::SelectFrom(place(0, 1), 1));
        assert_eq!(view.selected_text(), None);
        send(&mut view, M::SelectTo(place(2, 3)));
        assert_eq!(view.selected_text().unwrap(), "k one\nskip\ntwo");
        assert_eq!(view.selected(1, 4), Some(0..4));
        // Lines that the filter hides are not copied.
        send(&mut view, M::Search("o".into()));
        send(&mut view, M::ToggleFilter);
        assert_eq!(view.selected_text().unwrap(), "k one\ntwo");

        send(&mut view, M::SelectFrom(place(1, 5), 2));
        assert_eq!(view.selected_text().unwrap(), "words");
        send(&mut view, M::SelectFrom(place(1, 5), 3));
        assert_eq!(view.selected_text().unwrap(), "two words");
        let many = view.test_lines((0..logs::MAX_LINES - 1).map(|_| "o".into()));
        send(&mut view, many);
        assert_eq!(view.selected_text().unwrap(), "two words");
        send(&mut view, M::SelectAll);
        assert_eq!(view.selected_text().unwrap().lines().count(), view.len());
        send(&mut view, M::Clear);
        assert_eq!(view.selected_text(), None);
    }
}
