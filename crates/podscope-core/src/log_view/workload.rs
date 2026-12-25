//! The logs of all Pods of a workload, or of one of them.
//!
//! A watch says which Pods there are. When the view opens, the last lines of all
//! are read and put together by time. From then on each container has a stream
//! of its own, which is opened again when it ends while its Pod lives.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use futures::{stream, StreamExt};
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::LabelSelector;
use kube::api::Api;
use podscope_kube::watch::follow_pods;
use tokio::sync::mpsc;

use super::sources::{
    collect, download, merge, Batch, Label, LogContainer, LogPod, Position, Reading, WAITING,
};
use super::{About, Arrived, Cx, Entry, LogMessage as M, LogView, Of, DOWNLOAD, STREAM};
use crate::logs::{self, ALL_LOGS_LIMIT, MAX_LINES, TAIL_LINES};
use crate::theme::POD_COLORS;

/// Streams that are open at once.
const MAX_STREAMS: usize = 40;
/// Lines from before the view opened that each of them starts with at least.
const MIN_TAIL: i64 = 50;
/// A container that does not answer by then does not hold up the others.
const LOAD_TIME: Duration = Duration::from_secs(5);
/// The same without *Follow*, when no stream brings the lines later.
const LOAD_TIME_ALONE: Duration = Duration::from_secs(30);
/// A stream that was open for so long did not fail.
const STEADY: Duration = Duration::from_secs(60);
/// How often a log that is over is asked for when that fails.
const MAX_TRIES: u32 = 3;
/// Errors that are shown at once.
const MAX_ERRORS: usize = 3;

// The names of the work.
const WATCH: &str = "pods";
const COLLECT: &str = "collect";
const LOAD: &str = "load";

/// A container of a Pod. It stays in the list when the Pod is gone, because its
/// lines do.
struct Source {
    pod: String,
    uid: String,
    container: String,
    color: usize,
    is_gone: bool,
    /// What its lines start with. Empty when all are from one container.
    prefix: String,

    /// How far it was read, or `None` if it never was.
    position: Option<Position>,
    /// Counts its streams.
    opening: u64,
    /// The stream that is open or about to be.
    open: Option<Open>,
    /// Since when the stream that is open answers.
    answers: Option<Instant>,
    /// The run of the container that was read last.
    last_run: Option<String>,
    /// The run that was read to its end.
    read: Option<String>,
    /// How often its stream ended without a new line.
    failures: u32,
    error: Option<String>,
}

#[derive(Clone)]
struct Open {
    run: String,
    /// The container had ended before, so that the end of the stream is the end
    /// of its log.
    is_over: bool,
}

/// A Pod to choose.
#[derive(Clone, Debug, PartialEq)]
pub struct PodChoice {
    pub name: String,
    /// Only its lines are left.
    pub is_gone: bool,
}

/// The last lines of one container, or `None` if it took too long.
pub struct Loaded {
    source: usize,
    opening: u64,
    result: Option<Result<(Vec<Entry>, Position), String>>,
}

pub(super) struct Workload {
    kind: String,
    name: String,
    selector: LabelSelector,
    /// `None` until the cluster has answered.
    pods: Option<Vec<LogPod>>,
    watch_error: Option<String>,
    sources: Vec<Source>,
    /// The Pod that is shown, or `None` for all.
    pod: Option<String>,

    // Of the streams there are now. A search changes what the view follows, but
    // not these.
    is_following: bool,
    is_previous: bool,
    is_loading: bool,
    batches: Option<mpsc::Sender<Batch>>,

    /// Lines of Pods that are gone, which are not shown now and cannot be read
    /// again.
    aside: Vec<Entry>,
}

impl Workload {
    pub fn new(kind: &str, name: &str, selector: LabelSelector) -> Self {
        Self {
            kind: kind.to_string(),
            name: name.to_string(),
            selector,
            pods: None,
            watch_error: None,
            sources: Vec::new(),
            pod: None,
            is_following: false,
            is_previous: false,
            is_loading: false,
            batches: None,
            aside: Vec::new(),
        }
    }

    pub fn shown_name(&self) -> &str {
        self.pod.as_ref().unwrap_or(&self.name)
    }

    /// The Pod and container that a line starts with, and the color.
    pub fn origin(&self, source: usize) -> Option<(&str, usize)> {
        let source = &self.sources[source];
        (!source.prefix.is_empty()).then_some((source.prefix.as_str(), source.color))
    }

    pub fn forget_lines(&mut self) {
        self.aside.clear();
    }

    fn is_shown(&self, source: usize, container: Option<&String>) -> bool {
        let source = &self.sources[source];
        self.pod.as_ref().is_none_or(|pod| *pod == source.pod)
            && container.is_none_or(|container| *container == source.container)
    }

    /// The run of a container whose lines are shown.
    fn run_of<'a>(&self, container: &'a LogContainer) -> Option<&'a String> {
        match self.is_previous {
            true => container.previous_run.as_ref(),
            false => container.run.as_ref(),
        }
    }

    /// The Pods to show, the newest first, with the numbers of their sources.
    fn shown(&self, container: Option<&String>) -> Vec<(&LogPod, Vec<(usize, &LogContainer)>)> {
        let numbers = self.sources.iter().enumerate();
        let numbers = numbers.map(|(n, s)| ((s.uid.as_str(), s.container.as_str()), n));
        let numbers: HashMap<(&str, &str), usize> = numbers.collect();
        let mut pods: Vec<&LogPod> = self.pods.iter().flatten().collect();
        pods.sort_by_key(|pod| Reverse((pod.created, &pod.name)));
        let pods = pods.into_iter().map(|pod| {
            let all = pod.containers.iter();
            let all = all.map(|c| (numbers[&(pod.uid.as_str(), c.name.as_str())], c));
            let shown = all.filter(|(source, _)| self.is_shown(*source, container));
            (pod, shown.collect())
        });
        pods.filter(|(_, containers): &(_, Vec<_>)| !containers.is_empty())
            .collect()
    }

    /// The containers with something to read, up to the most that can be, and how
    /// many are left out.
    fn wanted(&self, container: Option<&String>) -> (Vec<(usize, Open)>, usize) {
        let (mut wanted, mut count, mut left_out) = (Vec::new(), 0, 0);
        for (_, containers) in self.shown(container) {
            for (source, container) in containers {
                let Some(run) = self.run_of(container) else {
                    continue;
                };
                // One that is done is read once, and takes nobody's place.
                if !container.is_done_init {
                    if count == MAX_STREAMS {
                        left_out += 1;
                        continue;
                    }
                    count += 1;
                }
                let open = Open {
                    run: run.clone(),
                    is_over: self.is_previous || !container.is_running,
                };
                wanted.push((source, open));
            }
        }
        (wanted, left_out)
    }

    /// The color that the fewest of the other Pods have.
    fn new_color(&self) -> usize {
        let mut uses = [0; POD_COLORS];
        let mut last = POD_COLORS - 1;
        let mut names = HashSet::new();
        for source in &self.sources {
            if names.insert(&source.pod) {
                last = source.color;
                uses[source.color] += usize::from(!source.is_gone);
            }
        }
        // The one after the last is the first to be asked, so that Pods that
        // come one after another differ.
        let colors = (1..=POD_COLORS).map(|step| (last + step) % POD_COLORS);
        colors.min_by_key(|color| uses[*color]).unwrap_or(0)
    }

    /// Remembers the Pods there are now. Returns the lines to say about it.
    fn set_pods(&mut self, pods: Vec<LogPod>, container: Option<&String>) -> Vec<Entry> {
        let is_first = self.pods.is_none();
        let mut notes = Vec::new();
        let mut gone = HashSet::new();
        let there: HashSet<&String> = pods.iter().map(|pod| &pod.uid).collect();
        for (number, source) in self.sources.iter_mut().enumerate() {
            if !source.is_gone && !there.contains(&source.uid) {
                source.is_gone = true;
                source.error = None;
                if gone.insert(source.uid.clone()) {
                    let text = format!("— {} is gone —", source.pod);
                    notes.push((number, source.uid.clone(), text));
                }
            }
        }
        let ids = |s: &Source| (s.uid.clone(), s.container.clone());
        let known: HashSet<(String, String)> = self.sources.iter().map(ids).collect();
        let known_pods: HashSet<&String> = known.iter().map(|(uid, _)| uid).collect();
        for pod in &pods {
            let mut is_new = !known_pods.contains(&pod.uid);
            let is_known = |c: &&LogContainer| known.contains(&(pod.uid.clone(), c.name.clone()));
            if pod.containers.iter().all(|c| is_known(&c)) {
                continue;
            }
            let same = self.sources.iter().find(|source| source.pod == pod.name);
            let color = same.map_or_else(|| self.new_color(), |source| source.color);
            for container in pod.containers.iter().filter(|c| !is_known(c)) {
                self.sources.push(Source {
                    pod: pod.name.clone(),
                    uid: pod.uid.clone(),
                    container: container.name.clone(),
                    color,
                    is_gone: false,
                    prefix: String::new(),
                    position: None,
                    opening: 0,
                    open: None,
                    answers: None,
                    last_run: None,
                    read: None,
                    failures: 0,
                    error: None,
                });
                if std::mem::take(&mut is_new) && !is_first {
                    let text = format!("— {} joined —", pod.name);
                    notes.push((self.sources.len() - 1, pod.uid.clone(), text));
                }
            }
        }
        self.pods = Some(pods);
        if !self.is_following || self.is_previous {
            return Vec::new();
        }
        let is_shown = |uid: &str| {
            let mut all = self.sources.iter().enumerate();
            all.any(|(n, source)| source.uid == uid && self.is_shown(n, container))
        };
        let notes = notes.into_iter().filter(|(_, uid, _)| is_shown(uid));
        notes.map(|(source, _, text)| note(source, text)).collect()
    }

    fn set_prefixes(&mut self, container: Option<&String>) {
        let mut containers: HashMap<String, usize> = HashMap::new();
        for source in &self.sources {
            *containers.entry(source.uid.clone()).or_default() += 1;
        }
        let is_one_pod = self.pod.is_some();
        for source in &mut self.sources {
            // Lines there are keep how they start until all are read again.
            if source.position.is_some() || source.open.is_some() {
                continue;
            }
            let names_container = container.is_none() && containers[&source.uid] > 1;
            source.prefix = match (is_one_pod, names_container) {
                (true, true) => source.container.clone(),
                (true, false) => String::new(),
                (false, true) => format!("{}/{}", source.pod, source.container),
                (false, false) => source.pod.clone(),
            };
        }
    }

    fn reading(&self, source: usize, timestamps: bool, tail: i64) -> Reading {
        let Source {
            pod,
            container,
            prefix,
            ..
        } = &self.sources[source];
        Reading {
            pod: pod.clone(),
            container: container.clone(),
            label: Label {
                source,
                prefix: prefix.clone(),
                timestamps,
            },
            position: Position::default(),
            tail,
            previous: self.is_previous,
        }
    }

    /// What is wrong, for the user.
    fn error(&self) -> Option<String> {
        let failed = self.sources.iter().filter_map(|source| {
            let error = source.error.as_ref()?;
            Some(format!("[{}/{}] {error}", source.pod, source.container))
        });
        let mut errors: Vec<String> = self.watch_error.iter().cloned().chain(failed).collect();
        let more = errors.len().saturating_sub(MAX_ERRORS);
        errors.truncate(MAX_ERRORS);
        if more > 0 {
            errors.push(format!("and {more} more"));
        }
        (!errors.is_empty()).then(|| errors.join(" · "))
    }

    fn is_streaming(&self) -> bool {
        let is_searching = self.pods.is_none() && self.watch_error.is_none();
        is_searching || self.is_loading || self.sources.iter().any(|s| s.open.is_some())
    }

    fn hint(&self, container: Option<&String>) -> Option<String> {
        let (kind, name) = (&self.kind, &self.name);
        let Some(pods) = &self.pods else {
            let text = format!("Looking for the Pods of {kind} {name}…");
            return self.watch_error.is_none().then_some(text);
        };
        if let Some(pod) = &self.pod {
            if pods.iter().all(|there| there.name != *pod) {
                return Some(format!(
                    "{pod} is gone. Only its lines from before are left."
                ));
            }
        }
        if pods.is_empty() {
            return Some(match self.is_following {
                true => format!("{kind} {name} has no Pods now. New ones join by themselves."),
                false => format!("{kind} {name} has no Pods now."),
            });
        }
        let shown = self.shown(container);
        let mut hints = Vec::new();
        let (wanted, left_out) = self.wanted(container);
        if left_out > 0 {
            hints.push(format!(
                "Only the newest {MAX_STREAMS} containers are shown, {left_out} are left out. Choose a Pod to see its logs."
            ));
        }
        if self.is_previous {
            if wanted.is_empty() {
                hints.push("No container was started again, so there are no previous logs.".into());
            }
            return (!hints.is_empty()).then(|| hints.join(" "));
        }
        let waiting = shown.iter().filter_map(|(pod, containers)| {
            let mut waiting = containers.iter().filter(|(_, c)| c.run.is_none());
            let (_, first) = waiting.next()?;
            Some((&pod.name, first.waits_for.as_deref().unwrap_or("Pending")))
        });
        let waiting: Vec<_> = waiting.collect();
        let mut reasons: Vec<&str> = waiting.iter().map(|(_, reason)| *reason).collect();
        reasons.sort();
        reasons.dedup();
        let reasons = reasons.join(", ");
        match waiting.as_slice() {
            [] => {}
            [(pod, _)] => hints.push(format!("Waiting for {pod} to start: {reasons}.")),
            several => {
                let count = several.len();
                hints.push(format!("Waiting for {count} Pods to start: {reasons}."));
            }
        }
        (!hints.is_empty()).then(|| hints.join(" "))
    }
}

/// A line that the view says itself.
fn note(source: usize, text: String) -> Entry {
    Entry {
        about: About {
            source: Some(source),
            is_note: true,
            at: None,
            columns: logs::columns(&text),
        },
        plain: text.clone(),
        raw: text,
    }
}

impl LogView {
    pub(super) fn workload(&self) -> Option<&Workload> {
        match &self.of {
            Of::Pod(_) => None,
            Of::Workload(workload) => Some(workload),
        }
    }

    fn workload_mut(&mut self) -> Option<&mut Workload> {
        match &mut self.of {
            Of::Pod(_) => None,
            Of::Workload(workload) => Some(workload),
        }
    }

    // --------------------------------------------------------- to draw it ---

    /// Whether there are several Pods to choose from.
    pub fn has_pods(&self) -> bool {
        self.workload().is_some()
    }

    /// The Pod that is shown, or `None` for all.
    pub fn pod(&self) -> Option<&str> {
        self.workload()?.pod.as_deref()
    }

    /// The Pods to choose from, by name. Those that are gone are among them as
    /// long as there are lines of them.
    pub fn pods(&self) -> Vec<PodChoice> {
        let Some(workload) = self.workload() else {
            return Vec::new();
        };
        let aside = workload.aside.iter().map(|entry| &entry.about);
        let lines = self.about.iter().chain(aside);
        let with_lines: HashSet<usize> = lines.filter_map(|about| about.source).collect();
        let mut pods = BTreeMap::new();
        for source in with_lines {
            pods.insert(&workload.sources[source].pod, true);
        }
        pods.extend(workload.pod.iter().map(|pod| (pod, true)));
        let there = workload.pods.iter().flatten();
        pods.extend(there.map(|pod| (&pod.name, false)));
        let pods = pods.into_iter().map(|(name, is_gone)| PodChoice {
            name: name.clone(),
            is_gone,
        });
        pods.collect()
    }

    /// What to know about the Pods, such as which are left out.
    pub fn hint(&self) -> Option<String> {
        self.workload()?.hint(self.container.as_ref())
    }

    // ------------------------------------------------------- to change it ---

    pub(super) fn watch_pods(&mut self, cx: &mut Cx) {
        let (client, namespace) = (self.client.clone(), self.namespace.clone());
        let Some(workload) = self.workload_mut() else {
            return;
        };
        workload.watch_error = None;
        let selector = workload.selector.clone();
        cx.start(WATCH, move |out| async move {
            let mut last = None;
            let on_change = |pods: anyhow::Result<&BTreeMap<String, Pod>>| {
                let pods = pods.map(|pods| pods.values().map(LogPod::new).collect::<Vec<_>>());
                let pods = pods.map_err(|e| format!("{e:#}"));
                // Most changes to a Pod do not matter here.
                if last.as_ref() != Some(&pods) {
                    last = Some(pods.clone());
                    out.send(M::Pods(pods));
                }
            };
            follow_pods(&client, &namespace, &selector, on_change).await;
        });
    }

    pub(super) fn pick_pod(&mut self, pod: Option<String>, cx: &mut Cx) {
        if let Some(workload) = self.workload_mut() {
            workload.pod = pod;
            self.restart(cx);
        }
    }

    /// Reads all logs again with the options there are now. Lines of Pods that
    /// are gone stay, because they cannot be read again.
    pub(super) fn restart_workload(&mut self, cx: &mut Cx) {
        let lines = std::mem::take(&mut self.lines);
        let plain = std::mem::take(&mut self.plain);
        let about = std::mem::take(&mut self.about);
        // They are gone from the view, like all others.
        self.dropped += lines.len();
        self.clear();
        self.run += 1;
        let (run, is_following, is_previous) = (self.run, self.follow, self.previous);
        let Some(workload) = self.workload_mut() else {
            return;
        };
        if !workload.is_previous {
            let entries = lines.into_iter().zip(plain).zip(about);
            let entries = entries.map(|((raw, plain), about)| Entry { raw, plain, about });
            let gone = |entry: &Entry| {
                let source = entry.about.source;
                source.is_some_and(|source| workload.sources[source].is_gone)
            };
            let gone: Vec<Entry> = entries.filter(gone).collect();
            workload.aside = merge(vec![std::mem::take(&mut workload.aside), gone]);
        }
        workload.is_following = is_following;
        workload.is_previous = is_previous;
        for (number, source) in workload.sources.iter_mut().enumerate() {
            if source.open.take().is_some() {
                cx.stop_for(STREAM, number as u64);
            }
            source.opening += 1;
            source.position = None;
            source.read = None;
            source.failures = 0;
            source.error = None;
        }
        let (sender, batches) = mpsc::channel(WAITING);
        workload.batches = Some(sender);
        cx.start(COLLECT, move |out| async move {
            collect(batches, |batches| out.send(M::Batches(run, batches))).await;
        });
        cx.stop(LOAD);
        workload.is_loading = false;
        if workload.pods.is_some() {
            self.load(cx);
        }
        self.settle_workload();
    }

    pub(super) fn pods_changed(&mut self, pods: Result<Vec<LogPod>, String>, cx: &mut Cx) {
        let container = self.container.clone();
        let Some(workload) = self.workload_mut() else {
            return;
        };
        match pods {
            Ok(pods) => {
                workload.watch_error = None;
                let is_first = workload.pods.is_none();
                let notes = workload.set_pods(pods, container.as_ref());
                workload.set_prefixes(container.as_ref());
                self.containers = self.container_names();
                self.add_entries(notes);
                match is_first {
                    true => self.load(cx),
                    false => self.open_streams(cx),
                }
            }
            Err(e) => workload.watch_error = Some(e),
        }
        self.settle_workload();
    }

    fn container_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.containers.clone();
        let sources = self.workload().map(|workload| &workload.sources);
        for source in sources.into_iter().flatten() {
            if !names.contains(&source.container) {
                names.push(source.container.clone());
            }
        }
        names
    }

    /// Reads the last lines of all containers.
    fn load(&mut self, cx: &mut Cx) {
        let (container, timestamps, run) = (self.container.clone(), self.timestamps, self.run);
        let api = Api::<Pod>::namespaced(self.client.clone(), &self.namespace);
        let Some(workload) = self.workload_mut() else {
            return;
        };
        workload.set_prefixes(container.as_ref());
        let (wanted, _) = workload.wanted(container.as_ref());
        let tail = tail_of(wanted.len());
        let readings = wanted.into_iter().map(|(number, open)| {
            let source = &mut workload.sources[number];
            source.opening += 1;
            source.last_run = Some(open.run.clone());
            source.open = Some(open);
            let opening = source.opening;
            (opening, workload.reading(number, timestamps, tail))
        });
        let readings: Vec<(u64, Reading)> = readings.collect();
        if readings.is_empty() {
            return self.loaded(Vec::new(), cx);
        }
        workload.is_loading = true;
        let time = match workload.is_following {
            true => LOAD_TIME,
            false => LOAD_TIME_ALONE,
        };
        cx.start(LOAD, move |out| async move {
            let api = &api;
            let loads = readings.into_iter().map(|(opening, reading)| async move {
                let source = reading.label.source;
                let read = tokio::time::timeout(time, reading.read(api));
                Loaded {
                    source,
                    opening,
                    result: read.await.ok(),
                }
            });
            let loaded = stream::iter(loads).buffer_unordered(MAX_STREAMS);
            out.send(M::Loaded(run, loaded.collect().await));
        });
    }

    pub(super) fn loaded(&mut self, loaded: Vec<Loaded>, cx: &mut Cx) {
        let (container, timestamps) = (self.container.clone(), self.timestamps);
        let Some(workload) = self.workload_mut() else {
            return;
        };
        workload.is_loading = false;
        let kept = if workload.is_previous {
            Vec::new()
        } else {
            let aside = std::mem::take(&mut workload.aside).into_iter();
            let shown = |entry: &Entry| {
                let source = entry.about.source;
                source.is_some_and(|source| workload.is_shown(source, container.as_ref()))
            };
            let (shown, aside): (Vec<_>, Vec<_>) = aside.partition(shown);
            workload.aside = aside;
            let shown = shown
                .into_iter()
                .map(|entry| workload.shown_again(entry, timestamps));
            shown.collect()
        };
        let mut lists = vec![kept];
        for one in loaded {
            let source = &mut workload.sources[one.source];
            let Some(open) = source.open.take_if(|_| source.opening == one.opening) else {
                continue;
            };
            match one.result {
                Some(Ok((entries, position))) => {
                    source.position = Some(position);
                    source.read = open.is_over.then_some(open.run);
                    lists.push(entries);
                }
                Some(Err(_)) if source.is_gone => {}
                Some(Err(e)) => {
                    source.failures = 1;
                    source.error = Some(e);
                }
                None if workload.is_following => {}
                None => source.error = Some("no answer in time".to_string()),
            }
        }
        self.add_entries(merge(lists));
        self.open_streams(cx);
        self.settle_workload();
    }

    /// Opens the streams that should be open, and ends those of older Pods when
    /// there are too many.
    fn open_streams(&mut self, cx: &mut Cx) {
        let (container, timestamps) = (self.container.clone(), self.timestamps);
        let api = Api::<Pod>::namespaced(self.client.clone(), &self.namespace);
        let Some(workload) = self.workload_mut() else {
            return;
        };
        if workload.is_loading || !workload.is_following {
            return;
        }
        let Some(batches) = workload.batches.clone() else {
            return;
        };
        let (wanted, _) = workload.wanted(container.as_ref());
        let numbers: HashSet<usize> = wanted.iter().map(|(source, _)| *source).collect();
        for (number, source) in workload.sources.iter_mut().enumerate() {
            // The last lines of a Pod that is gone may still be on their way. A
            // stream that is yet to begin would find the next Pod of that name.
            let is_ending = source.is_gone && source.answers.is_some();
            if source.open.is_some() && !is_ending && !numbers.contains(&number) {
                source.open = None;
                source.opening += 1;
                source.error = None;
                cx.stop_for(STREAM, number as u64);
            }
        }
        for (number, open) in wanted {
            let source = &mut workload.sources[number];
            if source.open.is_some() || source.read.as_ref() == Some(&open.run) {
                continue;
            }
            source.opening += 1;
            if source.last_run.as_ref() != Some(&open.run) {
                source.failures = 0;
                source.last_run = Some(open.run.clone());
            }
            source.open = Some(open);
            source.answers = None;
            let (opening, pause) = (source.opening, pause_after(source.failures));
            // What was missed is read in full, up to what the view can keep.
            let (tail, position) = match source.position.clone() {
                Some(position) => (MAX_LINES as i64, position),
                None => (TAIL_LINES, Position::default()),
            };
            let reading = Reading {
                position,
                ..workload.reading(number, timestamps, tail)
            };
            let (api, batches) = (api.clone(), batches.clone());
            cx.start_for(STREAM, number as u64, move |_| async move {
                tokio::time::sleep(pause).await;
                reading.follow(&api, opening, batches).await;
            });
        }
    }

    pub(super) fn batches(&mut self, batches: Vec<Batch>, cx: &mut Cx) {
        let Some(workload) = self.workload_mut() else {
            return;
        };
        let mut entries = Vec::new();
        let mut has_ended = false;
        for batch in batches {
            let source = &mut workload.sources[batch.source];
            if batch.opening != source.opening {
                continue;
            }
            if !batch.entries.is_empty() {
                source.failures = 0;
            }
            entries.extend(batch.entries);
            let position = source.position.get_or_insert_default();
            position.go_on(batch.position);
            let Some(end) = batch.end else {
                source.answers.get_or_insert_with(Instant::now);
                source.error = None;
                continue;
            };
            has_ended = true;
            let Some(open) = source.open.take() else {
                continue;
            };
            let answers = source.answers.take();
            if answers.is_some_and(|since| since.elapsed() >= STEADY) {
                source.failures = 0;
            }
            let failed = end.is_err();
            source.failures += 1;
            // The first one can be a connection that broke off, or a container
            // that ends right now.
            source.error = end.err().filter(|_| source.failures > 1 && !source.is_gone);
            if open.is_over && (!failed || source.failures >= MAX_TRIES) {
                source.failures = 0;
                source.read = Some(open.run);
            }
        }
        self.add_entries(entries);
        if has_ended {
            self.open_streams(cx);
        }
        self.settle_workload();
    }

    fn add_entries(&mut self, entries: Vec<Entry>) {
        let count = self.lines.len() + entries.len();
        if let Some(workload) = self.workload_mut() {
            let aside = &mut workload.aside;
            let over = (count.min(MAX_LINES) + aside.len()).saturating_sub(MAX_LINES);
            aside.drain(..over.min(aside.len()));
        }
        let mut arrived = Arrived::default();
        entries.into_iter().for_each(|entry| arrived.push(entry));
        self.add(arrived);
    }

    fn settle_workload(&mut self) {
        if let Some(workload) = self.workload() {
            let (error, is_streaming) = (workload.error(), workload.is_streaming());
            self.error = error;
            self.is_streaming = is_streaming;
        }
    }

    /// Reads as much as possible of what is shown, also of Pods that are left out
    /// of the view.
    pub(super) fn download_workload(&mut self, cx: &mut Cx) {
        let (container, timestamps) = (self.container.as_ref(), self.timestamps);
        let api = Api::<Pod>::namespaced(self.client.clone(), &self.namespace);
        let Some(workload) = self.workload() else {
            return;
        };
        let shown = workload.shown(container).into_iter();
        let shown = shown.flat_map(|(_, containers)| containers);
        let shown = shown.filter(|(_, container)| workload.run_of(container).is_some());
        let shown: Vec<usize> = shown.map(|(source, _)| source).collect();
        let tail = (ALL_LOGS_LIMIT / shown.len().max(1) as i64).max(1);
        let readings = shown.into_iter();
        let readings = readings.map(|source| workload.reading(source, timestamps, tail));
        let readings: Vec<Reading> = readings.collect();
        let lines = self.lines.iter().zip(&self.plain).zip(&self.about);
        let gone = lines.filter_map(|((raw, plain), about)| {
            let source = about
                .source
                .filter(|_| !about.is_note && !workload.is_previous)?;
            workload.sources[source].is_gone.then(|| Entry {
                raw: raw.clone(),
                plain: plain.clone(),
                about: *about,
            })
        });
        let gone: Vec<Entry> = gone.collect();
        cx.start(DOWNLOAD, move |out| async move {
            out.send(M::Downloaded(
                download(api, readings, MAX_STREAMS, gone).await,
            ));
        });
    }
}

impl Workload {
    /// A line from before, as the options want it now.
    fn shown_again(&self, mut entry: Entry, timestamps: bool) -> Entry {
        if let Some(source) = entry.about.source.filter(|_| !entry.about.is_note) {
            entry.plain = self.reading(source, timestamps, 0).label.plain(&entry.raw);
            entry.about.columns = logs::columns(&entry.plain);
        }
        entry
    }
}

/// How many lines from before the view opened each of the streams starts with.
fn tail_of(streams: usize) -> i64 {
    (TAIL_LINES / streams.max(1) as i64).max(MIN_TAIL)
}

/// How long to wait before a stream is opened again.
fn pause_after(failures: u32) -> Duration {
    match failures {
        0 => Duration::ZERO,
        n => Duration::from_secs(2u64.saturating_pow(n - 1).min(30)),
    }
}

#[cfg(any(test, feature = "test-support"))]
impl LogView {
    /// These Pods with their containers, which all run, as if the cluster had
    /// said so just now. Later ones in the list are newer.
    pub fn test_pods(&self, pods: &[(&str, &[&str])]) -> M {
        let pods = pods.iter().enumerate().map(|(number, (pod, names))| {
            let containers = names.iter().map(|name| LogContainer {
                name: name.to_string(),
                run: Some("1".into()),
                is_running: true,
                ..Default::default()
            });
            LogPod {
                name: pod.to_string(),
                uid: format!("uid of {pod}"),
                created: k8s_openapi::jiff::Timestamp::from_second(number as i64).ok(),
                containers: containers.collect(),
            }
        });
        M::Pods(Ok(pods.collect()))
    }

    /// The last lines that were asked for: the seconds and text of each, by Pod
    /// and container. The other containers have none.
    pub fn test_loaded(&self, lines: &[(&str, &[(u8, &str)])]) -> M {
        let sources = self.workload().unwrap().sources.iter().enumerate();
        let loaded = sources.filter(|(_, source)| source.open.is_some());
        let loaded = loaded.map(|(number, source)| Loaded {
            source: number,
            opening: source.opening,
            result: Some(Ok((self.test_entries(number, lines), Position::default()))),
        });
        M::Loaded(self.run, loaded.collect())
    }

    /// Lines that the streams had just now, like [`LogView::test_loaded`].
    pub fn test_batches(&self, lines: &[(&str, &[(u8, &str)])]) -> M {
        let sources = self.workload().unwrap().sources.iter().enumerate();
        let batches = sources.map(|(number, source)| Batch {
            source: number,
            opening: source.opening,
            entries: self.test_entries(number, lines),
            position: Position::default(),
            end: None,
        });
        M::Batches(self.run, batches.collect())
    }

    fn test_entries(&self, number: usize, lines: &[(&str, &[(u8, &str)])]) -> Vec<Entry> {
        let workload = self.workload().unwrap();
        let source = &workload.sources[number];
        let name = format!("{}/{}", source.pod, source.container);
        let lines = lines.iter().filter(|(of, _)| *of == name);
        let label = workload.reading(number, self.timestamps, 0).label;
        let entry = |(second, text): &(u8, &str)| {
            let time = format!("2026-01-01T00:00:{second:02}Z");
            label.entry(format!("{time} {text}"), time.parse().ok())
        };
        lines
            .flat_map(|(_, lines)| lines.iter().map(entry))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_view::LogRequest;
    use crate::model::Model;
    use crate::test_support::conn;

    const WEB: &[&str] = &["web"];

    fn send(view: &mut LogView, message: M) -> Cx {
        let mut cx = Cx::default();
        view.update(message, &mut cx);
        cx
    }

    fn new_view() -> LogView {
        let pods = LabelSelector::default();
        let mut view = LogView::of_workload(conn().client, "shop", "Deployment", "web", pods);
        let mut cx = Cx::default();
        view.start(&mut cx);
        assert_eq!(cx.started(), [WATCH, COLLECT]);
        view
    }

    /// A view that follows the logs of these Pods.
    fn view(pods: &[(&str, &[&str])], lines: &[(&str, &[(u8, &str)])]) -> LogView {
        let mut view = new_view();
        set_pods(&mut view, pods);
        let loaded = view.test_loaded(lines);
        send(&mut view, loaded);
        view
    }

    fn set_pods(view: &mut LogView, pods: &[(&str, &[&str])]) -> Cx {
        let pods = view.test_pods(pods);
        send(view, pods)
    }

    /// Changes what the cluster says of a container of the Pods.
    fn change(view: &mut LogView, pod: &str, change: impl Fn(&mut LogContainer)) -> Cx {
        let mut pods = view.workload().unwrap().pods.clone().unwrap();
        for there in pods.iter_mut().filter(|there| there.name == pod) {
            there.containers.iter_mut().for_each(&change);
        }
        send(view, M::Pods(Ok(pods)))
    }

    fn add(view: &mut LogView, lines: &[(&str, &[(u8, &str)])]) {
        let batches = view.test_batches(lines);
        send(view, batches);
    }

    fn source<'a>(view: &'a LogView, pod: &str) -> &'a Source {
        let mut sources = view.workload().unwrap().sources.iter();
        sources.rfind(|source| source.pod == pod).unwrap()
    }

    fn end(view: &mut LogView, pod: &str, end: Result<(), &str>) -> Cx {
        let sources = view.workload().unwrap().sources.iter();
        let number = sources.clone().rposition(|source| source.pod == pod);
        let batch = Batch {
            source: number.unwrap(),
            opening: source(view, pod).opening,
            entries: Vec::new(),
            position: Position::default(),
            end: Some(end.map_err(str::to_string)),
        };
        send(view, M::Batches(view.run, vec![batch]))
    }

    fn shown(view: &LogView) -> Vec<String> {
        (0..view.len()).map(|line| view.text(line)).collect()
    }

    #[test]
    fn the_last_lines_of_all_pods_come_first_by_time() {
        let mut view = new_view();
        assert!(view.is_streaming && view.has_pods());
        assert_eq!(
            view.hint().as_deref(),
            Some("Looking for the Pods of Deployment web…")
        );
        let pods: &[(&str, &[&str])] = &[("web-1", &["app", "log"]), ("web-2", &["app"])];
        assert_eq!(set_pods(&mut view, pods).started(), [LOAD]);
        assert_eq!((view.containers.len(), view.container.as_ref()), (2, None));
        let loaded = view.test_loaded(&[
            ("web-1/app", &[(1, "a"), (5, "b")]),
            ("web-1/log", &[(3, "c")]),
            ("web-2/app", &[(2, "d")]),
        ]);
        // From then on, each has a stream.
        assert_eq!(send(&mut view, loaded).started(), [STREAM; 3]);
        // A Pod with one container does not name it.
        let lines = [
            "web-1/app │ a",
            "web-2 │ d",
            "web-1/log │ c",
            "web-1/app │ b",
        ];
        assert_eq!(shown(&view), lines);
        // New lines are not sorted.
        add(&mut view, &[("web-2/app", &[(4, "late")])]);
        assert_eq!(shown(&view).last().unwrap(), "web-2 │ late");
        assert_eq!((view.hint(), view.error.clone()), (None, None));
        assert!(view.is_streaming);

        // The names of Pods can be searched, and have a color of their own.
        send(&mut view, M::Search("web-2".into()));
        assert_eq!(view.match_text(), "1 of 2");
        let color = |line: usize| match view.pieces(line)[0].role {
            logs::Role::Pod(color) => color,
            other => panic!("{other:?}"),
        };
        assert_eq!(color(0), color(2));
        assert_ne!(color(0), color(1));
    }

    #[test]
    fn the_tail_is_divided_among_the_streams() {
        let tails = [0, 1, 10, 40, 80].map(tail_of);
        assert_eq!(tails, [2000, 2000, 200, 50, 50]);
    }

    #[test]
    fn pods_join_and_their_lines_stay_when_they_are_gone() {
        let mut view = view(&[("web-1", WEB)], &[("web-1/web", &[(1, "a")])]);
        let cx = set_pods(&mut view, &[("web-1", WEB), ("web-2", WEB)]);
        assert_eq!(cx.started(), [STREAM]);
        add(&mut view, &[("web-2/web", &[(2, "b")])]);
        assert!(set_pods(&mut view, &[("web-2", WEB)]).started().is_empty());
        // The last lines can come after the news.
        add(&mut view, &[("web-1/web", &[(3, "bye")])]);
        let lines = [
            "web-1 │ a",
            "— web-2 joined —",
            "web-2 │ b",
            "— web-1 is gone —",
            "web-1 │ bye",
        ];
        assert_eq!(shown(&view), lines);
        assert!(view.pieces(1).iter().all(|p| p.role == logs::Role::Note));
        // Its stream is not opened again, and its end is no error.
        assert!(end(&mut view, "web-1", Err("not found"))
            .started()
            .is_empty());
        assert_eq!(view.error, None);

        // They also stay when the others are read again.
        send(&mut view, M::Timestamps(true));
        let loaded = view.test_loaded(&[("web-2/web", &[(2, "b")])]);
        send(&mut view, loaded);
        let time = |second: u8| format!("2026-01-01T00:00:{second:02}Z");
        let lines = [
            format!("web-1 │ {} a", time(1)),
            format!("web-2 │ {} b", time(2)),
            "— web-1 is gone —".into(),
            format!("web-1 │ {} bye", time(3)),
        ];
        let mut found = shown(&view);
        // The note has no time of its own, so it stays behind the line before it.
        found.sort();
        let mut lines = lines.to_vec();
        lines.sort();
        assert_eq!(found, lines);
        // Clearing is meant for all of them.
        send(&mut view, M::Clear);
        send(&mut view, M::Timestamps(false));
        let loaded = view.test_loaded(&[]);
        send(&mut view, loaded);
        assert!(view.is_empty());
    }

    #[test]
    fn a_new_pod_can_have_the_name_of_one_that_is_gone() {
        let mut view = view(&[("db-0", WEB)], &[("db-0/web", &[(1, "a")])]);
        let color = source(&view, "db-0").color;
        let mut pods = view.workload().unwrap().pods.clone().unwrap();
        pods[0].uid = "another".into();
        assert_eq!(send(&mut view, M::Pods(Ok(pods))).started(), [STREAM]);
        let lines = ["db-0 │ a", "— db-0 is gone —", "— db-0 joined —"];
        assert_eq!(shown(&view), lines);
        let new = source(&view, "db-0");
        assert!(!new.is_gone && new.position.is_none() && new.color == color);
        let there = PodChoice {
            name: "db-0".into(),
            is_gone: false,
        };
        assert_eq!(view.pods(), [there]);
    }

    #[test]
    fn a_stream_never_goes_on_with_the_next_pod_of_that_name() {
        let restart = |view: &mut LogView| {
            let mut pods = view.workload().unwrap().pods.clone().unwrap();
            pods[0].uid = "another".into();
            send(view, M::Pods(Ok(pods)));
            view.workload().unwrap().sources[0].open.is_some()
        };
        // This one waits to be opened again, by the name of the Pod.
        let mut waiting = view(&[("db-0", WEB)], &[]);
        assert_eq!(end(&mut waiting, "db-0", Ok(())).started(), [STREAM]);
        assert!(!restart(&mut waiting));
        // This one has the last lines of the old Pod.
        let mut open = view(&[("db-0", WEB)], &[]);
        add(&mut open, &[("db-0/web", &[(1, "a")])]);
        assert!(restart(&mut open));
    }

    #[test]
    fn a_quiet_stream_that_was_open_for_long_did_not_fail() {
        let mut view = view(&[("web-1", WEB)], &[]);
        for _ in 0..4 {
            end(&mut view, "web-1", Ok(()));
        }
        assert_eq!(source(&view, "web-1").failures, 4);
        let long_ago = Instant::now().checked_sub(STEADY).unwrap();
        view.workload_mut().unwrap().sources[0].answers = Some(long_ago);
        end(&mut view, "web-1", Ok(()));
        assert_eq!(source(&view, "web-1").failures, 1);
    }

    #[test]
    fn one_pod_is_read_again_to_have_more_of_its_lines() {
        let pods: &[(&str, &[&str])] = &[("web-1", &["app", "log"]), ("web-2", WEB)];
        let mut view = view(
            pods,
            &[("web-1/app", &[(1, "a")]), ("web-2/web", &[(2, "b")])],
        );
        let cx = send(&mut view, M::PickPod(Some("web-1".into())));
        assert_eq!(cx.started(), [COLLECT, LOAD]);
        assert_eq!((view.pod(), view.is_empty()), (Some("web-1"), true));
        let loaded = view.test_loaded(&[("web-1/app", &[(0, "older"), (1, "a")])]);
        assert_eq!(send(&mut view, loaded).started(), [STREAM; 2]);
        // It says only what is not clear.
        assert_eq!(shown(&view), ["app │ older", "app │ a"]);
        // Others come and go without a word.
        set_pods(&mut view, &pods[..1]);
        assert_eq!(view.len(), 2);

        send(&mut view, M::PickContainer(Some("app".into())));
        let loaded = view.test_loaded(&[("web-1/app", &[(1, "a")])]);
        assert_eq!(send(&mut view, loaded).started(), [STREAM]);
        assert_eq!(shown(&view), ["a"]);
        let mut cx = send(&mut view, M::DownloadShown);
        match cx.take_requests().pop() {
            Some(LogRequest::Save { name, text }) => {
                assert_eq!((name.as_str(), text.as_str()), ("web-1.log", "a"));
            }
            _ => panic!("something was to be saved"),
        }
    }

    #[test]
    fn a_pod_that_is_gone_can_still_be_chosen() {
        let pods: &[(&str, &[&str])] = &[("web-1", WEB), ("web-2", WEB)];
        let lines: &[(&str, &[(u8, &str)])] =
            &[("web-1/web", &[(1, "a")]), ("web-2/web", &[(2, "b")])];
        let mut view = view(pods, lines);
        set_pods(&mut view, &pods[1..]);
        let choices = view.pods();
        let choices: Vec<_> = choices
            .iter()
            .map(|p| (p.name.as_str(), p.is_gone))
            .collect();
        assert_eq!(choices, [("web-1", true), ("web-2", false)]);

        let cx = send(&mut view, M::PickPod(Some("web-1".into())));
        assert_eq!(cx.started(), [COLLECT]);
        assert_eq!(shown(&view), ["a", "— web-1 is gone —"]);
        assert!(!view.is_streaming);
        assert!(view.hint().unwrap().starts_with("web-1 is gone."));

        // *Previous* has other lines, but does not lose these.
        send(&mut view, M::PickPod(None));
        send(&mut view, M::Previous(true));
        assert!(view.is_empty());
        send(&mut view, M::Previous(false));
        let loaded = view.test_loaded(&lines[1..]);
        send(&mut view, loaded);
        assert_eq!(
            shown(&view),
            ["web-1 │ a", "— web-1 is gone —", "web-2 │ b"]
        );
    }

    #[test]
    fn the_newest_pods_win_when_there_are_too_many() {
        let names: Vec<String> = (0..43).map(|n| format!("web-{n:02}")).collect();
        let pods: Vec<_> = names.iter().map(|name| (name.as_str(), WEB)).collect();
        let mut view = view(&pods[..42], &[]);
        let open = |view: &LogView| -> Vec<bool> {
            let sources = view.workload().unwrap().sources.iter();
            sources.map(|source| source.open.is_some()).collect()
        };
        assert_eq!(open(&view)[..3], [false, false, true]);
        assert_eq!(open(&view).iter().filter(|open| **open).count(), 40);
        assert!(view.hint().unwrap().contains("2 are left out"));

        // A new one takes the place of the oldest.
        assert_eq!(set_pods(&mut view, &pods).started(), [STREAM]);
        assert_eq!(open(&view)[..4], [false, false, false, true]);
        assert_eq!(open(&view).iter().filter(|open| **open).count(), 40);
        // And gives it back, from where it stopped.
        let position = source(&view, "web-02").position.clone();
        assert!(position.is_some());
        assert_eq!(set_pods(&mut view, &pods[..42]).started(), [STREAM]);
        assert!(source(&view, "web-02").open.is_some());
        assert_eq!(source(&view, "web-02").position, position);

        // One that is left out can be chosen.
        send(&mut view, M::PickPod(Some("web-00".into())));
        let loaded = view.test_loaded(&[]);
        assert_eq!(send(&mut view, loaded).started(), [STREAM]);
        assert_eq!(view.hint(), None);
    }

    #[test]
    fn a_done_init_container_takes_nobodys_place() {
        let names: Vec<String> = (0..40).map(|n| format!("web-{n:02}")).collect();
        let both: &[&str] = &["init", "web"];
        let pods: Vec<_> = names.iter().map(|name| (name.as_str(), both)).collect();
        let mut view = new_view();
        let M::Pods(Ok(mut pods)) = view.test_pods(&pods) else {
            panic!("these are Pods");
        };
        for pod in &mut pods {
            pod.containers[0].is_done_init = true;
            pod.containers[0].is_running = false;
        }
        send(&mut view, M::Pods(Ok(pods)));
        let (wanted, left_out) = view.workload().unwrap().wanted(None);
        assert_eq!((wanted.len(), left_out), (80, 0));
        // They are read once.
        let loaded = view.test_loaded(&[]);
        assert_eq!(send(&mut view, loaded).started().len(), 40);
    }

    #[test]
    fn a_stream_that_ends_is_opened_again_while_its_pod_lives() {
        let mut view = view(&[("web-1", WEB), ("web-2", WEB)], &[]);
        assert_eq!(end(&mut view, "web-1", Ok(())).started(), [STREAM]);
        assert_eq!(source(&view, "web-1").failures, 1);
        // The first time can be bad luck.
        end(&mut view, "web-1", Err("broken"));
        assert_eq!(view.error.as_deref(), Some("[web-1/web] broken"));
        // The other one goes on.
        add(&mut view, &[("web-2/web", &[(1, "b")])]);
        assert!(view.error.is_none() && view.is_streaming);
        end(&mut view, "web-1", Err("broken"));
        assert!(view.error.is_some());
        // Lines of an earlier stream are not taken for those of the new one.
        let late = view.test_batches(&[("web-1/web", &[(1, "again")])]);
        end(&mut view, "web-1", Err("broken"));
        send(&mut view, late);
        assert_eq!(shown(&view), ["web-2 │ b"]);
        add(&mut view, &[("web-1/web", &[(2, "a")])]);
        assert_eq!((source(&view, "web-1").failures, &view.error), (0, &None));

        let pauses: Vec<u64> = (0..8).map(|n| pause_after(n).as_secs()).collect();
        assert_eq!(pauses, [0, 1, 2, 4, 8, 16, 30, 30]);
    }

    #[test]
    fn a_log_that_is_over_is_read_to_its_end_once() {
        let mut view = view(&[("once-1", WEB)], &[]);
        // Its stream ends before the cluster says that it is over.
        assert_eq!(end(&mut view, "once-1", Ok(())).started(), [STREAM]);
        let cx = change(&mut view, "once-1", |c| c.is_running = false);
        assert!(cx.started().is_empty());
        // To be sure that nothing is missing, it is read once more.
        assert_eq!(end(&mut view, "once-1", Ok(())).started(), [STREAM]);
        assert!(end(&mut view, "once-1", Ok(())).started().is_empty());
        assert!(!view.is_streaming && view.error.is_none());

        // Another run of the container has more to say, at once.
        let cx = change(&mut view, "once-1", |c| {
            c.run = Some("2".into());
            c.is_running = true;
        });
        assert_eq!(cx.started(), [STREAM]);
        assert_eq!(source(&view, "once-1").failures, 0);
    }

    #[test]
    fn a_log_that_is_over_and_cannot_be_read_is_given_up() {
        let mut view = new_view();
        let M::Pods(Ok(mut pods)) = view.test_pods(&[("once-1", WEB)]) else {
            panic!("these are Pods");
        };
        pods[0].containers[0].is_running = false;
        send(&mut view, M::Pods(Ok(pods)));
        let failed = Loaded {
            source: 0,
            opening: source(&view, "once-1").opening,
            result: Some(Err("not found".into())),
        };
        let run = view.run;
        assert_eq!(
            send(&mut view, M::Loaded(run, vec![failed])).started(),
            [STREAM]
        );
        assert_eq!(view.error.as_deref(), Some("[once-1/web] not found"));
        assert_eq!(
            end(&mut view, "once-1", Err("not found")).started(),
            [STREAM]
        );
        assert!(end(&mut view, "once-1", Err("not found"))
            .started()
            .is_empty());
        assert!(view.error.is_some() && !view.is_streaming);
        let cx = send(&mut view, M::Retry);
        assert_eq!(cx.started(), [WATCH, COLLECT, LOAD]);
        assert_eq!(view.error, None);
    }

    #[test]
    fn a_pod_is_read_as_soon_as_its_container_starts() {
        let mut view = view(&[("web-1", WEB)], &[]);
        let mut pods = view.workload().unwrap().pods.clone().unwrap();
        for name in ["web-2", "web-3"] {
            let mut pod = pods[0].clone();
            (pod.name, pod.uid) = (name.into(), name.into());
            pod.containers[0].run = None;
            pod.containers[0].is_running = false;
            pod.containers[0].waits_for = Some("ImagePullBackOff".into());
            pods.push(pod);
        }
        assert!(send(&mut view, M::Pods(Ok(pods))).started().is_empty());
        let hint = "Waiting for 2 Pods to start: ImagePullBackOff.";
        assert_eq!((view.hint().as_deref(), &view.error), (Some(hint), &None));
        let start = |c: &mut LogContainer| {
            c.run = Some("1".into());
            c.is_running = true;
        };
        assert_eq!(change(&mut view, "web-2", start).started(), [STREAM]);
        let hint = "Waiting for web-3 to start: ImagePullBackOff.";
        assert_eq!(view.hint().as_deref(), Some(hint));
    }

    #[test]
    fn previous_logs_are_there_after_a_restart_only() {
        let mut view = view(&[("web-1", WEB), ("web-2", WEB)], &[]);
        assert_eq!(send(&mut view, M::Previous(true)).started(), [COLLECT]);
        assert!(!view.is_streaming && view.error.is_none());
        assert!(view.hint().unwrap().contains("no previous logs"));
        // The one that crashes shows up while the view is open.
        let crash = |run: &str| {
            let run = run.to_string();
            move |c: &mut LogContainer| c.previous_run = Some(run.clone())
        };
        assert_eq!(change(&mut view, "web-1", crash("1")).started(), [STREAM]);
        assert_eq!(view.hint(), None);
        assert!(source(&view, "web-1").open.as_ref().unwrap().is_over);
        assert!(end(&mut view, "web-1", Ok(())).started().is_empty());
        assert_eq!(change(&mut view, "web-1", crash("2")).started(), [STREAM]);
    }

    #[test]
    fn a_workload_can_have_no_pods() {
        let mut view = view(&[], &[]);
        assert!(!view.is_streaming && view.error.is_none());
        let hint = "Deployment web has no Pods now. New ones join by themselves.";
        assert_eq!(view.hint().as_deref(), Some(hint));
        assert_eq!(set_pods(&mut view, &[("web-1", WEB)]).started(), [STREAM]);
        assert_eq!(shown(&view), ["— web-1 joined —"]);
    }

    #[test]
    fn pods_that_cannot_be_listed_are_an_error_until_they_can() {
        let mut view = new_view();
        send(&mut view, M::Pods(Err("forbidden".into())));
        assert_eq!(view.error.as_deref(), Some("forbidden"));
        assert_eq!((view.hint(), view.is_streaming), (None, false));
        set_pods(&mut view, &[("web-1", WEB)]);
        assert_eq!(view.error, None);
    }

    #[test]
    fn many_errors_are_counted() {
        let names: Vec<String> = (0..5).map(|n| format!("web-{n}")).collect();
        let pods: Vec<_> = names.iter().map(|name| (name.as_str(), WEB)).collect();
        let mut view = new_view();
        set_pods(&mut view, &pods);
        let failed = (0..5).map(|number| Loaded {
            source: number,
            opening: view.workload().unwrap().sources[number].opening,
            result: Some(Err("no".into())),
        });
        let failed = M::Loaded(view.run, failed.collect());
        send(&mut view, failed);
        let error = "[web-0/web] no · [web-1/web] no · [web-2/web] no · and 2 more";
        assert_eq!(view.error.as_deref(), Some(error));
    }

    #[test]
    fn neighbors_have_different_colors() {
        let names: Vec<String> = (0..20).map(|n| format!("web-{n:02}")).collect();
        let pods: Vec<_> = names.iter().map(|name| (name.as_str(), WEB)).collect();
        let mut view = view(&pods[..3], &[]);
        let before = source(&view, "web-01").color;
        set_pods(&mut view, &pods);
        let colors: Vec<usize> = names.iter().map(|name| source(&view, name).color).collect();
        assert!(
            colors.windows(2).all(|pair| pair[0] != pair[1]),
            "{colors:?}"
        );
        assert_eq!(colors[1], before);
        // The color of one that is gone is free for the next.
        let mut view = self::view(&pods[..8], &[]);
        set_pods(&mut view, &pods[1..9]);
        assert_eq!(source(&view, "web-08").color, source(&view, "web-00").color);
    }

    #[test]
    fn lines_that_are_copied_have_the_full_name() {
        let name = "a-very-long-name-of-a-workload-7d9f8c6b5d-x2k4z";
        let of = format!("{name}/web");
        let mut view = view(&[(name, WEB)], &[(&of, &[(1, "a"), (2, "b")])]);
        assert_eq!(view.text(0), format!("{} │ a", logs::short_name(name)));
        assert_eq!(view.cut_name(0), Some(name));
        send(&mut view, M::SelectAll);
        let copied = format!("{name} │ a\n{name} │ b");
        assert_eq!(view.selected_text(), Some(copied.clone()));
        let mut cx = send(&mut view, M::DownloadShown);
        match cx.take_requests().pop() {
            Some(LogRequest::Save { name, text }) => {
                assert_eq!((name, text), ("web.log".into(), copied));
            }
            _ => panic!("something was to be saved"),
        }
        assert_eq!(send(&mut view, M::DownloadAll).started(), [DOWNLOAD]);
    }

    #[test]
    fn all_lines_together_are_as_many_as_of_one_pod() {
        let mut view = view(&[("web-1", WEB)], &[("web-1/web", &[(1, "a"), (2, "b")])]);
        set_pods(&mut view, &[("web-2", WEB)]);
        // They are set aside while another Pod is shown.
        send(&mut view, M::PickPod(Some("web-2".into())));
        let loaded = view.test_loaded(&[]);
        send(&mut view, loaded);
        assert_eq!(view.workload().unwrap().aside.len(), 3);
        let many = vec![(3, "c"); MAX_LINES - 1];
        add(&mut view, &[("web-2/web", &many)]);
        assert_eq!(view.workload().unwrap().aside.len(), 1);
        add(&mut view, &[("web-2/web", &many)]);
        assert_eq!(view.len(), MAX_LINES);
        assert!(view.workload().unwrap().aside.is_empty());
    }
}
