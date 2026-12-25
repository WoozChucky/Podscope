//! Reads the logs of several containers side by side, so that a stream that
//! breaks off can go on where it stopped.
//!
//! The lines are always read with their timestamps. They order the lines from
//! before the view was opened, and tell which ones are known already.

use std::cmp::Reverse;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BinaryHeap, HashMap};
use std::hash::{Hash, Hasher};
use std::pin::pin;
use std::time::Duration;

use futures::{stream, AsyncBufRead, AsyncBufReadExt, Stream, StreamExt};
use k8s_openapi::api::core::v1::{ContainerStatus, Pod};
use k8s_openapi::jiff::Timestamp;
use kube::api::{Api, LogParams};
use kube::ResourceExt;
use tokio::sync::mpsc;
use tokio::time::{timeout, timeout_at, Instant};

use super::{About, Entry, BATCH};
use crate::ansi;
use crate::logs::{self, MAX_LINES, PREFIX_END};

/// What the logs need to know of a Pod.
#[derive(Clone, Debug, PartialEq)]
pub struct LogPod {
    pub name: String,
    /// Another Pod can get the same name later, as in a StatefulSet.
    pub uid: String,
    pub created: Option<Timestamp>,
    pub containers: Vec<LogContainer>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LogContainer {
    pub name: String,
    /// It ran before the others and is over, so nothing more comes from it.
    pub is_done_init: bool,
    /// The last time it was started, by the ID that this got. `None` before the
    /// first time, when there is nothing to read.
    pub run: Option<String>,
    pub is_running: bool,
    /// The time before that, which *Previous* shows.
    pub previous_run: Option<String>,
    /// Why it was not started yet.
    pub waits_for: Option<String>,
}

impl LogPod {
    pub fn new(pod: &Pod) -> Self {
        let statuses = pod.status.iter().flat_map(|status| {
            let all = [
                &status.container_statuses,
                &status.init_container_statuses,
                &status.ephemeral_container_statuses,
            ];
            all.into_iter().flatten().flatten()
        });
        let statuses: HashMap<&str, &ContainerStatus> =
            statuses.map(|s| (s.name.as_str(), s)).collect();
        let init = pod.spec.iter().flat_map(|s| s.init_containers.iter());
        let init: Vec<&str> = init.flatten().map(|c| c.name.as_str()).collect();
        let container = |name: String| {
            let Some(status) = statuses.get(name.as_str()) else {
                return LogContainer {
                    name,
                    ..Default::default()
                };
            };
            let state = status.state.as_ref();
            let last = status.last_state.as_ref();
            let last = last.and_then(|state| state.terminated.as_ref());
            let known = |id: Option<&String>| id.filter(|id| !id.is_empty()).cloned();
            let waiting = state.and_then(|state| state.waiting.as_ref());
            let is_over = state.is_some_and(|state| state.terminated.is_some());
            LogContainer {
                is_done_init: is_over && init.contains(&name.as_str()),
                run: known(status.container_id.as_ref()),
                is_running: state.is_some_and(|state| state.running.is_some()),
                previous_run: known(last.and_then(|last| last.container_id.as_ref())),
                waits_for: waiting.and_then(|waiting| waiting.reason.clone()),
                name,
            }
        };
        Self {
            name: pod.name_any(),
            uid: pod.uid().unwrap_or_default(),
            created: pod.creation_timestamp().map(|time| time.0),
            containers: logs::log_container_names(pod)
                .into_iter()
                .map(container)
                .collect(),
        }
    }
}

// ------------------------------------------------------- where it stopped ---

/// How far a log was read. The API server can only be asked for the lines since
/// a full second, so those of the last one are remembered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Position {
    /// Lines before this one were left out on purpose, to not begin too early.
    first: Option<Timestamp>,
    second: Option<i64>,
    /// The lines of this second, as hashes.
    seen: Vec<u64>,
}

fn hash(line: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    hasher.finish()
}

impl Position {
    fn add(&mut self, at: Timestamp, line: &str) {
        self.first.get_or_insert(at);
        let second = Some(at.as_second());
        if second > self.second {
            self.second = second;
            self.seen.clear();
        }
        if second == self.second {
            self.seen.push(hash(line));
        }
    }

    /// Adds what was read after it.
    pub fn go_on(&mut self, later: Self) {
        self.first = self.first.or(later.first);
        if later.second > self.second {
            self.second = later.second;
            self.seen = later.seen;
        } else if later.second == self.second {
            self.seen.extend(later.seen);
        }
    }

    fn since(&self) -> Option<Timestamp> {
        Timestamp::from_second(self.second?).ok()
    }
}

/// Leaves out the lines up to a [`Position`].
#[derive(Default)]
struct Known {
    /// The first line that was read, until it comes again. Those before it were
    /// left out on purpose.
    first: Option<Timestamp>,
    second: Option<i64>,
    /// How often each line was seen.
    seen: HashMap<u64, usize>,
}

impl Known {
    fn new(position: Position) -> Self {
        let mut seen = HashMap::new();
        for line in position.seen {
            *seen.entry(line).or_default() += 1;
        }
        Self {
            first: position.first,
            second: position.second,
            seen,
        }
    }

    fn has(&mut self, at: Timestamp, line: &str) -> bool {
        let second = Some(at.as_second());
        if second != self.second {
            return second < self.second;
        }
        match self.seen.get_mut(&hash(line)) {
            Some(count) if *count > 0 => {
                *count -= 1;
                self.first = None;
                true
            }
            _ => Some(at) <= self.first,
        }
    }
}

// ----------------------------------------------------------------- lines ---

/// How the lines of a source are shown.
#[derive(Clone, Debug)]
pub struct Label {
    pub source: usize,
    /// Which Pod and container they are from. Empty if there is only one.
    pub prefix: String,
    pub timestamps: bool,
}

impl Label {
    /// The text of a line to search in, copy and save.
    pub fn plain(&self, raw: &str) -> String {
        let raw = if self.timestamps {
            raw
        } else {
            logs::without_ts(raw)
        };
        let text = ansi::strip(raw);
        match self.prefix.as_str() {
            "" => text,
            prefix => format!("{prefix}{PREFIX_END}{text}"),
        }
    }

    pub(super) fn entry(&self, raw: String, at: Option<Timestamp>) -> Entry {
        let plain = self.plain(&raw);
        Entry {
            about: About {
                source: Some(self.source),
                is_note: false,
                at,
                columns: logs::columns(&plain),
            },
            plain,
            raw,
        }
    }
}

/// Puts lists together by time. Each keeps the order it has, whatever its times
/// say. A line without a time goes behind the one before it.
pub fn merge(lists: Vec<Vec<Entry>>) -> Vec<Entry> {
    let mut merged = Vec::with_capacity(lists.iter().map(Vec::len).sum());
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    // The time of the next line of each list.
    let mut next = BinaryHeap::new();
    let time = |list: &std::vec::IntoIter<Entry>, before: Option<Timestamp>| {
        let entry = list.as_slice().first()?;
        Some(entry.about.at.or(before))
    };
    for (index, list) in lists.iter().enumerate() {
        next.extend(time(list, None).map(|at| Reverse((at, index))));
    }
    while let Some(Reverse((at, index))) = next.pop() {
        merged.extend(lists[index].next());
        next.extend(time(&lists[index], at).map(|at| Reverse((at, index))));
    }
    merged
}

/// Tells new lines from known ones.
struct Reader {
    label: Label,
    known: Known,
    /// A line without a timestamp, which is not from the container.
    odd: Option<String>,
    has_lines: bool,
}

impl Reader {
    fn new(label: Label, position: Position) -> Self {
        Self {
            label,
            known: Known::new(position),
            odd: None,
            has_lines: false,
        }
    }

    fn take(&mut self, lines: Vec<String>) -> (Vec<Entry>, Position) {
        let (mut entries, mut position) = (Vec::new(), Position::default());
        for line in lines {
            let time = line.split_once(' ').map_or(line.as_str(), |(time, _)| time);
            let at = Some(time).filter(|time| logs::looks_like_ts(time));
            let at: Option<Timestamp> = at.and_then(|time| time.parse().ok());
            // At the start it is the rest of a very long line that began before
            // the time that was asked for. At the end it is an error.
            let odd = match at {
                Some(_) => self.odd.take(),
                None => self.odd.replace(line.clone()),
            };
            if let Some(odd) = odd.filter(|_| self.has_lines) {
                entries.push(self.label.entry(odd, None));
            }
            let Some(at) = at else {
                continue;
            };
            self.has_lines = true;
            if !self.known.has(at, &line) {
                position.add(at, &line);
                entries.push(self.label.entry(line, Some(at)));
            }
        }
        (entries, position)
    }

    /// The kubelet writes into the log why it cannot go on.
    fn end(&mut self) -> Result<(), String> {
        self.odd.take().map_or(Ok(()), Err)
    }
}

/// The lines of a log. One that is not UTF-8 does not end it.
fn lines_of(reader: impl AsyncBufRead + Send) -> impl Stream<Item = Result<String, String>> + Send {
    let reader = Box::pin(reader);
    stream::unfold(Some(reader), |reader| async {
        let (mut reader, mut line) = (reader?, Vec::new());
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) => None,
            Ok(_) => {
                let text = String::from_utf8_lossy(&line);
                let text = text.trim_end_matches(['\n', '\r']).to_string();
                Some((Ok(text), Some(reader)))
            }
            Err(e) => Some((Err(format!("{e:#}")), None)),
        }
    })
}

/// The words of the API server, without what is around them.
fn explain(error: kube::Error) -> String {
    match error {
        kube::Error::Api(status) if !status.message.is_empty() => status.message.clone(),
        other => format!("{other:#}"),
    }
}

/// What to read, and from where on.
#[derive(Clone, Debug)]
pub struct Reading {
    pub pod: String,
    pub container: String,
    pub label: Label,
    pub position: Position,
    pub tail: i64,
    pub previous: bool,
}

impl Reading {
    fn params(&self, follow: bool) -> LogParams {
        LogParams {
            container: Some(self.container.clone()),
            follow,
            previous: self.previous,
            since_time: self.position.since(),
            tail_lines: Some(self.tail),
            timestamps: true,
            ..Default::default()
        }
    }

    /// Everything there is now.
    pub async fn read(self, api: &Api<Pod>) -> Result<(Vec<Entry>, Position), String> {
        let log = api.log_stream(&self.pod, &self.params(false)).await;
        let lines = lines_of(log.map_err(explain)?);
        let lines: Vec<_> = lines.collect().await;
        let lines: Vec<String> = lines.into_iter().collect::<Result<_, _>>()?;
        let mut reader = Reader::new(self.label, self.position);
        let read = reader.take(lines);
        reader.end().map(|()| read)
    }

    /// Passes on what there is and what comes, until the log ends.
    pub async fn follow(self, api: &Api<Pod>, opening: u64, out: mpsc::Sender<Batch>) {
        let source = self.label.source;
        let send = async |entries, position, end| {
            // Without a place for it, the API server has to wait as well.
            let sent = out.send(Batch {
                source,
                opening,
                entries,
                position,
                end,
            });
            sent.await.is_ok()
        };
        let log = match api.log_stream(&self.pod, &self.params(true)).await {
            Ok(log) => log,
            Err(e) => {
                let error = Err(explain(e));
                send(Vec::new(), Position::default(), Some(error)).await;
                return;
            }
        };
        let mut log = pin!(lines_of(log));
        let mut reader = Reader::new(self.label, self.position);
        // A log without lines tells after a while that it can be read. What the
        // kubelet has to complain about would have come by then.
        let mut wait = Some(QUIET);
        loop {
            let (lines, end) = gather(&mut log, wait.take()).await;
            let (entries, position) = reader.take(lines);
            let end = end.map(|end| end.and_then(|()| reader.end()));
            let is_over = end.is_some();
            if !send(entries, position, end).await || is_over {
                return;
            }
        }
    }
}

/// Waits for a line, and takes those that follow at once. The kubelet sends each
/// line on its own, so there would be a batch for every one otherwise. Also
/// returns how the log ended, if it did.
async fn gather(
    log: &mut (impl Stream<Item = Result<String, String>> + Unpin),
    wait: Option<Duration>,
) -> (Vec<String>, Option<Result<(), String>>) {
    let mut lines = Vec::new();
    let mut next = match wait {
        Some(wait) => match timeout(wait, log.next()).await {
            Ok(next) => next,
            Err(_) => return (lines, None),
        },
        None => log.next().await,
    };
    let until = Instant::now() + PAUSE;
    loop {
        match next {
            Some(Ok(line)) => lines.push(line),
            Some(Err(e)) => return (lines, Some(Err(e))),
            None => return (lines, Some(Ok(()))),
        }
        if lines.len() == BATCH {
            return (lines, None);
        }
        next = match timeout_at(until, log.next()).await {
            Ok(next) => next,
            Err(_) => return (lines, None),
        };
    }
}

/// What a stream had at one time.
pub struct Batch {
    pub source: usize,
    /// Which stream of the source it was, to leave out late lines of an earlier
    /// one.
    pub opening: u64,
    pub entries: Vec<Entry>,
    /// Where these lines end.
    pub position: Position,
    pub end: Option<Result<(), String>>,
}

/// Collects what all streams had, so that the view changes a few times a second
/// at most, however much they write.
pub async fn collect(mut batches: mpsc::Receiver<Batch>, out: impl Fn(Vec<Batch>) -> bool) {
    loop {
        let mut some = Vec::new();
        if batches.recv_many(&mut some, WAITING).await == 0 || !out(some) {
            return;
        }
        tokio::time::sleep(PAUSE).await;
    }
}

/// Batches that wait to be shown. The streams stop when there are more.
pub const WAITING: usize = 40;
const PAUSE: Duration = Duration::from_millis(30);
/// A log without a new line for so long is a quiet one.
const QUIET: Duration = Duration::from_millis(500);

// -------------------------------------------------------------- download ---

/// Everything the cluster has of these logs by time, with the lines in `kept`,
/// which it does not have any more. One that fails leaves a line with its error.
pub async fn download(
    api: Api<Pod>,
    readings: Vec<Reading>,
    streams: usize,
    kept: Vec<Entry>,
) -> String {
    let api = &api;
    let read = readings.into_iter().map(|reading| async move {
        let (name, tail) = (
            format!("{}/{}", reading.pod, reading.container),
            reading.tail,
        );
        (name, tail, reading.read(api).await)
    });
    let read: Vec<_> = stream::iter(read).buffered(streams).collect().await;
    let mut text = String::new();
    let mut lists = vec![kept];
    for (name, tail, result) in read {
        match result {
            Ok((entries, _)) => {
                if entries.len() as i64 >= tail {
                    text.push_str(&format!("# [{name}] only the last {tail} lines\n"));
                }
                lists.push(entries);
            }
            Err(e) => text.push_str(&format!("# [{name}] failed to fetch logs: {e}\n")),
        }
    }
    let mut lines = merge(lists);
    let over = lines.len().saturating_sub(MAX_LINES);
    for entry in lines.drain(..).skip(over) {
        text.push_str(&entry.plain);
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;
    use crate::test_support::conn_to;

    fn label(prefix: &str) -> Label {
        Label {
            source: 0,
            prefix: prefix.into(),
            timestamps: false,
        }
    }

    /// A line of the first minute of 2026.
    fn line(seconds: &str, text: &str) -> String {
        format!("2026-01-01T00:00:{seconds}Z {text}")
    }

    fn texts(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.plain.as_str()).collect()
    }

    fn entries(lines: &[(&str, &str)]) -> Vec<Entry> {
        let lines = lines.iter().map(|(at, text)| match *at {
            "" => text.to_string(),
            at => line(at, text),
        });
        let entry = |raw: String| {
            let at = raw.split(' ').next().and_then(|at| at.parse().ok());
            label("").entry(raw, at)
        };
        lines.map(entry).collect()
    }

    #[test]
    fn a_container_can_be_read_once_it_was_started() {
        let pod: Pod = serde_json::from_value(json!({
            "metadata": {"name": "web-1", "uid": "u", "creationTimestamp": "2026-01-01T00:00:00Z"},
            "spec": {
                "initContainers": [{"name": "init"}],
                "containers": [{"name": "web"}, {"name": "db"}, {"name": "new"}]
            },
            "status": {
                "initContainerStatuses": [{"name": "init", "containerID": "c://1",
                    "image": "", "imageID": "", "ready": false, "restartCount": 0,
                    "state": {"terminated": {"exitCode": 0}}}],
                "containerStatuses": [
                    {"name": "web", "containerID": "c://3",
                        "image": "", "imageID": "", "ready": true, "restartCount": 1,
                        "state": {"running": {}},
                        "lastState": {"terminated": {"exitCode": 1, "containerID": "c://2"}}},
                    {"name": "db", "containerID": "",
                        "image": "", "imageID": "", "ready": false, "restartCount": 0,
                        "state": {"waiting": {"reason": "ImagePullBackOff"}}}
                ]
            }
        }))
        .unwrap();
        let pod = LogPod::new(&pod);
        assert_eq!((pod.name.as_str(), pod.uid.as_str()), ("web-1", "u"));
        let id = |id: &str| Some(id.to_string());
        let named = |name: &str| LogContainer {
            name: name.into(),
            ..Default::default()
        };
        assert_eq!(
            pod.containers,
            [
                LogContainer {
                    waits_for: id("ImagePullBackOff"),
                    ..named("db")
                },
                named("new"),
                LogContainer {
                    run: id("c://3"),
                    is_running: true,
                    previous_run: id("c://2"),
                    ..named("web")
                },
                LogContainer {
                    is_done_init: true,
                    run: id("c://1"),
                    ..named("init")
                },
            ]
        );
    }

    #[test]
    fn lists_are_merged_by_time_but_none_is_reordered() {
        let merged = merge(vec![
            entries(&[
                ("02", "a2"),
                ("", "a, next line"),
                ("01", "a1"),
                ("05", "a5"),
            ]),
            entries(&[("01", "b1"), ("03", "b3"), ("04", "b4")]),
            Vec::new(),
        ]);
        assert_eq!(
            texts(&merged),
            ["b1", "a2", "a, next line", "a1", "b3", "b4", "a5"]
        );
        // The time zone counts, and so do all digits.
        let zone = |raw: &str| {
            let at = raw.split(' ').next().unwrap().parse().ok();
            vec![label("").entry(raw.into(), at)]
        };
        let merged = merge(vec![
            zone("2026-01-01T02:00:03+02:00 third"),
            zone("2026-01-01T00:00:02.9Z second"),
            zone("2026-01-01T00:00:02.12Z first"),
        ]);
        assert_eq!(texts(&merged), ["first", "second", "third"]);
    }

    /// Reads a log in two parts, the second one as the API server sends it: from
    /// the full second on.
    fn read_in_parts(tail: usize, first: usize, log: &[String]) -> Vec<String> {
        let mut position = Position::default();
        let mut read = Vec::new();
        for lines in [&log[tail..first], log] {
            let since = position.since();
            let lines = lines.iter().filter(|line| {
                let at: Timestamp = line.split(' ').next().unwrap().parse().unwrap();
                since.is_none_or(|since| at >= since)
            });
            let mut reader = Reader::new(label(""), position.clone());
            let (entries, more) = reader.take(lines.cloned().collect());
            position.go_on(more);
            read.extend(entries.into_iter().map(|entry| entry.raw));
        }
        read
    }

    #[test]
    fn reading_goes_on_without_losing_or_repeating_lines() {
        let log = [
            line("01.5", "a"),
            line("02.1", "b"),
            // Several can have the same time and text.
            line("02.2", "same"),
            line("02.2", "same"),
            line("02.2", "same"),
            // Two outputs of a container can get out of order.
            line("02.1", "late"),
            line("02.3", "c"),
            line("03", "d"),
        ];
        for first in 1..log.len() {
            for tail in 0..first {
                // Without the first `tail` lines, which were left out on
                // purpose. Which ones that were cannot be told if they are all
                // the same, or if the first one that was read is out of order.
                if (3..=5).contains(&tail) {
                    continue;
                }
                assert_eq!(read_in_parts(tail, first, &log), log[tail..], "{first}");
            }
        }
    }

    #[test]
    fn what_the_kubelet_says_is_no_line() {
        let mut reader = Reader::new(label(""), Position::default());
        let lines = vec!["rest of a long line".into(), line("01", "a")];
        let (read, _) = reader.take(lines);
        assert_eq!(texts(&read), ["a"]);
        let (read, _) = reader.take(vec!["unable to go on".into()]);
        assert!(read.is_empty());
        assert_eq!(reader.end(), Err("unable to go on".into()));
    }

    #[test]
    fn the_text_of_a_line_has_what_is_shown() {
        let raw = line("01.123456789", "\u{1b}[31mred\u{1b}[0m");
        assert_eq!(label("web-1").plain(&raw), "web-1 │ red");
        assert_eq!(label("").plain(&raw), "red");
        let with_time = Label {
            timestamps: true,
            ..label("web-1")
        };
        assert_eq!(
            with_time.plain(&raw),
            "web-1 │ 2026-01-01T00:00:01.123456789Z red"
        );
        assert_eq!(label("").plain("2026-01-01T00:00:01Z "), "");
    }

    /// An API server that answers requests one after another: with a full log, or
    /// with one that breaks off.
    fn server(answers: Vec<(Vec<u8>, bool)>) -> (Api<Pod>, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let requests = asked.clone();
        std::thread::spawn(move || {
            for (body, breaks_off) in answers {
                let (mut socket, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                requests.lock().unwrap().push(request);
                lines.find(|line| line.as_ref().unwrap().is_empty());
                let length = body.len() + usize::from(breaks_off);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                socket.write_all(head.as_bytes()).unwrap();
                socket.write_all(&body).unwrap();
            }
        });
        let client = conn_to(&address).client;
        (Api::namespaced(client, "shop"), asked)
    }

    fn reading(position: Position) -> Reading {
        Reading {
            pod: "web-1".into(),
            container: "web".into(),
            label: label("web-1"),
            position,
            tail: 100,
            previous: false,
        }
    }

    /// What a stream passes on, until it ends.
    async fn follow(api: &Api<Pod>, position: Position) -> (Vec<Entry>, Position, Batch) {
        let (sender, mut batches) = mpsc::channel(WAITING);
        let (mut entries, mut position) = (Vec::new(), position);
        let stream = reading(position.clone()).follow(api, 7, sender);
        stream.await;
        while let Some(mut batch) = batches.recv().await {
            entries.append(&mut batch.entries);
            position.go_on(std::mem::take(&mut batch.position));
            if batch.end.is_some() {
                return (entries, position, batch);
            }
        }
        panic!("the end was not told");
    }

    #[tokio::test]
    async fn a_stream_that_breaks_off_goes_on_where_it_stopped() {
        let (a, b, c) = (line("01", "a"), line("02.1", "b"), line("02.2", "c"));
        let first = format!("{a}\n{b}\n").into_bytes();
        let mut second = format!("{b}\n{c}\n").into_bytes();
        // Not everything that is written to a log is text.
        second.extend(line("03", "").bytes().chain([0xff, b'\n']));
        let (api, asked) = server(vec![(first, true), (second, false)]);

        let (entries, position, last) = follow(&api, Position::default()).await;
        assert_eq!(texts(&entries), ["web-1 │ a", "web-1 │ b"]);
        assert!(last.end.unwrap().is_err() && last.opening == 7);
        let (entries, _, last) = follow(&api, position).await;
        assert_eq!(texts(&entries), ["web-1 │ c", "web-1 │ \u{fffd}"]);
        assert_eq!(last.end, Some(Ok(())));

        let asked = asked.lock().unwrap();
        assert!(asked[0].contains("timestamps=true") && !asked[0].contains("sinceTime"));
        assert!(asked[1].contains("sinceTime=2026-01-01T00%3A00%3A02Z"));
        assert!(asked[1].contains("container=web") && asked[1].contains("follow=true"));
    }

    #[tokio::test]
    async fn a_download_has_all_logs_by_time_and_says_what_is_missing() {
        let log = format!("{}\n{}\n", line("01", "a"), line("03", "c")).into_bytes();
        let (api, _) = server(vec![(log, false), (b"cannot be read\n".to_vec(), false)]);
        let mut second = reading(Position::default());
        second.pod = "web-2".into();
        let readings = vec![reading(Position::default()), second];
        let kept = entries(&[("02", "gone")]);
        let text = download(api, readings, 1, kept).await;
        assert_eq!(
            text,
            "# [web-2/web] failed to fetch logs: cannot be read\nweb-1 │ a\ngone\nweb-1 │ c\n"
        );
    }

    #[tokio::test]
    async fn lines_that_come_one_by_one_are_taken_together() {
        // Each needs another go, as when it is sent on its own.
        let lines = stream::iter(0..5).then(|n| async move {
            tokio::task::yield_now().await;
            Ok(n.to_string())
        });
        let (lines, end) = gather(&mut Box::pin(lines), None).await;
        assert_eq!((lines.len(), end), (5, Some(Ok(()))));
    }

    #[tokio::test]
    async fn many_batches_come_at_once() {
        let (sender, batches) = mpsc::channel(WAITING);
        for opening in 0..5 {
            let batch = Batch {
                source: 0,
                opening,
                entries: Vec::new(),
                position: Position::default(),
                end: None,
            };
            assert!(sender.try_send(batch).is_ok());
        }
        drop(sender);
        let got = Mutex::new(Vec::new());
        collect(batches, |some| {
            got.lock().unwrap().push(some.len());
            true
        })
        .await;
        assert_eq!(*got.lock().unwrap(), [5]);
    }
}
