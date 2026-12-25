//! Pod logs: lines, search, filters and time stamps.
//!
//! A viewer streams one container or all of them, and keeps each line twice:
//! as it arrived, with the ANSI codes that carry its colors, and as plain text
//! for the search. [`layout_line`] turns a line into the pieces to draw.

use futures::{
    stream::{self, BoxStream, SelectAll},
    AsyncBufReadExt, StreamExt, TryStreamExt,
};
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, LogParams};
use regex::{Regex, RegexBuilder};

use crate::ansi::{self, Style};

/// Lines kept in the viewer before the oldest are dropped.
pub const MAX_LINES: usize = 50_000;
/// Lines from before the viewer opened that a stream starts with.
pub(crate) const TAIL_LINES: i64 = 2000;
/// Cap for the Download → All Logs fetch, so a months-old pod doesn't pull
/// an unbounded stream into memory.
pub(crate) const ALL_LOGS_LIMIT: i64 = 50_000;

/// Shown when there is no container to stream.
pub const NO_CONTAINERS: &str = "This pod has no containers to show logs for.";

// ---------------------------------------------------------------- matching

/// One match of the search query on one line.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    /// Position in the rendered (filtered or raw) line list.
    pub line_idx: usize,
    /// Byte range within the line text.
    pub start: usize,
    pub end: usize,
}

/// Search/filter state, recomputed from the plain-text buffer + the query
/// whenever either changes. `filtered` is `Some` only in filter mode: the
/// buffer indices of the lines to render. Matches index into that view
/// (identity in search mode), and their offsets are into the *plain* line
/// text (ANSI codes stripped), so a query can never match inside a color
/// code.
#[derive(Default, Clone, PartialEq)]
pub struct SearchState {
    pub filtered: Option<Vec<usize>>,
    pub matches: Vec<Match>,
    /// The query is not a valid regular expression.
    pub invalid: bool,
}

/// The pattern to look for: the query as typed, or as a regular expression.
/// `None` when the expression is not valid.
pub fn search_pattern(query: &str, case_sensitive: bool, is_regex: bool) -> Option<Regex> {
    let pattern = if is_regex {
        query.to_string()
    } else {
        regex::escape(query)
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .ok()
}

/// The text `pattern` matches in `line`. Expressions like `x*` also match
/// the empty string between characters, which is nothing to show or jump to.
fn hits<'a>(pattern: &'a Regex, line: &'a str) -> impl Iterator<Item = regex::Match<'a>> {
    pattern.find_iter(line).filter(|m| !m.is_empty())
}

/// Compute the filtered view + match list from the current query, toggles
/// and the plain-text log buffer.
pub fn compute_search_state(
    q: &str,
    case_sensitive: bool,
    regex_mode: bool,
    filter_mode: bool,
    lines: &[String],
) -> SearchState {
    if q.is_empty() {
        return SearchState::default();
    }
    let Some(pattern) = search_pattern(q, case_sensitive, regex_mode) else {
        return SearchState {
            invalid: true,
            ..Default::default()
        };
    };
    let mut state = SearchState {
        filtered: filter_mode.then(Vec::new),
        ..Default::default()
    };
    state.add_lines(&pattern, lines, 0);
    state
}

impl SearchState {
    /// Looks for `pattern` in the lines of the buffer from `first` on, which
    /// are new.
    pub fn add_lines(&mut self, pattern: &Regex, lines: &[String], first: usize) {
        for (index, line) in lines.iter().enumerate().skip(first) {
            // Matches point into the lines on screen, which in filter mode are
            // only the matching ones.
            let line_idx = self.filtered.as_ref().map_or(index, Vec::len);
            let before = self.matches.len();
            self.matches.extend(hits(pattern, line).map(|hit| Match {
                line_idx,
                start: hit.start(),
                end: hit.end(),
            }));
            if self.matches.len() > before {
                self.filtered.iter_mut().for_each(|kept| kept.push(index));
            }
        }
    }

    /// Follows the buffer when its first `count` lines go away. Returns how
    /// many matches went with them.
    pub fn drop_lines(&mut self, count: usize) -> usize {
        let gone = match &mut self.filtered {
            Some(kept) => {
                let gone = kept.partition_point(|index| *index < count);
                kept.drain(..gone);
                kept.iter_mut().for_each(|index| *index -= count);
                gone
            }
            None => count,
        };
        let matches = self.matches.partition_point(|m| m.line_idx < gone);
        self.matches.drain(..matches);
        self.matches.iter_mut().for_each(|m| m.line_idx -= gone);
        matches
    }

    /// How many lines to show, of `line_count` in the buffer.
    pub fn shown_count(&self, line_count: usize) -> usize {
        self.filtered.as_ref().map_or(line_count, Vec::len)
    }

    /// The place in the buffer of a line that is shown. [`Match::line_idx`]
    /// counts the lines shown.
    pub fn buffer_index(&self, shown: usize) -> usize {
        self.filtered.as_ref().map_or(shown, |kept| kept[shown])
    }

    /// The text of the lines shown, for Download → Visible Logs. `plain` is
    /// the buffer without escape codes.
    pub fn visible_text(&self, plain: &[String]) -> String {
        match &self.filtered {
            Some(v) => v
                .iter()
                .map(|&i| plain[i].clone())
                .collect::<Vec<_>>()
                .join("\n"),
            None => plain.join("\n"),
        }
    }

    /// The matches on one of the lines shown.
    pub fn matches_on(&self, line_idx: usize) -> &[Match] {
        let start = self.matches.partition_point(|m| m.line_idx < line_idx);
        let end = self.matches.partition_point(|m| m.line_idx <= line_idx);
        &self.matches[start..end]
    }

    /// `active` limited to the matches there are, 0 without any.
    pub fn active_index(&self, active: usize) -> usize {
        active.min(self.matches.len().saturating_sub(1))
    }

    /// What the search box says about its matches, with `active_idx` from
    /// [`Self::active_index`].
    pub fn count_text(&self, active_idx: usize) -> String {
        if self.invalid {
            "Invalid expression".to_string()
        } else if self.matches.is_empty() {
            "No matches".to_string()
        } else {
            format!("{} of {}", active_idx + 1, self.matches.len())
        }
    }
}

/// The match to jump to for `idx`, starting over after the last of `count`,
/// which must not be 0.
pub fn wrap_match(idx: usize, count: usize) -> usize {
    idx.rem_euclid(count)
}

/// The match before `idx`, starting over before the first of `count`.
pub fn previous_match(idx: usize, count: usize) -> usize {
    idx.checked_sub(1).unwrap_or(count.saturating_sub(1))
}

/// Scroll position that puts a match towards the top of the viewport, with
/// some lines before it. All lengths are in the same unit.
pub fn match_scroll_top(line_idx: usize, line_height: f64, viewport_height: f64) -> f64 {
    ((line_idx as f64) * line_height - viewport_height * 0.35).max(0.0)
}

// ---------------------------------------------------------------- layout

/// What a fragment of a line is, apart from the timestamp.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Role {
    #[default]
    Text,
    /// The name of the Pod that the line is from, with the number of its color.
    Pod(usize),
    /// Said by the viewer, not by a container.
    Note,
}

/// What stands between the name of a Pod and its line.
pub const PREFIX_END: &str = " │ ";
/// Names of Pods that are longer than this are cut when they are drawn.
const MAX_PREFIX: usize = 40;

/// A name that is short enough to stand before each line. The start tells the
/// workload and the end tells the Pod, so the middle goes.
pub fn short_name(name: &str) -> String {
    // Names in Kubernetes are ASCII. Anything else is not worth cutting.
    if name.len() <= MAX_PREFIX || !name.is_ascii() {
        return name.to_string();
    }
    let end = name.len() - (MAX_PREFIX / 2 - 1);
    format!("{}…{}", &name[..MAX_PREFIX / 2], &name[end..])
}

/// One rendered fragment of a log line: plain text plus where it came from
/// (the timestamp prefix or the ANSI-styled content) and whether it falls
/// inside a search match.
#[derive(Debug, PartialEq)]
pub struct Piece {
    pub text: String,
    /// `None` = default log foreground (or, for `ts`, a dimmed
    /// color). Some(style) = an ANSI-styled content run.
    pub style: Option<Style>,
    /// Part of the timestamp prefix (drawn with its own look).
    pub ts: bool,
    pub role: Role,
    /// Inside a search match.
    pub hl: bool,
    /// Inside the *active* match (gets the outline).
    pub active: bool,
}

/// Does `tok` look like the RFC 3339 timestamp the API prepends when
/// `timestamps: true` is requested (`2026-12-21T14:32:05.123456789Z`)?
pub(crate) fn looks_like_ts(tok: &str) -> bool {
    let b = tok.as_bytes();
    b.len() >= 11
        && b[..4].iter().all(|c| c.is_ascii_digit())
        && b[4] == b'-'
        && b[5].is_ascii_digit()
        && b[6].is_ascii_digit()
        && b[7] == b'-'
        && b[8].is_ascii_digit()
        && b[9].is_ascii_digit()
        && (b[10] == b'T' || b[10] == b't')
}

/// Truncate the API's nanosecond fraction to milliseconds, which is
/// as precise as reading a log needs:
/// `…05.123456789Z` → `…05.123Z`. Tokens without a fraction (or with at
/// most 3 digits) come back unchanged.
fn shorten_ts(tok: &str) -> String {
    let Some(dot) = tok.find('.') else {
        return tok.to_string();
    };
    let rest = &tok[dot + 1..];
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits <= 3 {
        return tok.to_string();
    }
    format!("{}.{}{}", &tok[..dot], &rest[..3], &rest[digits..])
}

/// The timestamp is not part of the text that a line is searched for when it is
/// not shown. The API puts exactly one space after it.
pub(crate) fn without_ts(raw: &str) -> &str {
    let (ts, rest) = raw.split_once(' ').unwrap_or((raw, ""));
    if looks_like_ts(ts) {
        rest
    } else {
        raw
    }
}

/// Build the render fragments for one raw log line. With `ts_on`, the
/// leading RFC 3339 timestamp token is split off and rendered shortened to
/// milliseconds; the rest is parsed into ANSI-styled content spans.
///
/// `matches` are offsets into the *plain* line (timestamp included — the
/// prefix carries no escape codes, so plain offsets line up with raw
/// offsets). Pieces overlapping a match get `hl`; the piece containing
/// `active` (the active match's start/end) gets `active`. Matches inside
/// the timestamp are not highlighted (the shortened rendering would not
/// line up with the match offsets); they still count for navigation.
pub fn layout_line(
    raw: &str,
    ts_on: bool,
    matches: &[Match],
    active: Option<(usize, usize)>,
) -> Vec<Piece> {
    layout_line_of(None, raw, ts_on, matches, active)
}

/// Like [`layout_line`], for a line that starts with the name of its Pod, which
/// has a color. `matches` count from the start of the full name.
///
/// Matches inside a name that is cut are not highlighted, like those inside the
/// timestamp.
pub fn layout_line_of(
    pod: Option<(&str, usize)>,
    raw: &str,
    ts_on: bool,
    matches: &[Match],
    active: Option<(usize, usize)>,
) -> Vec<Piece> {
    // Split off the timestamp prefix, if present.
    let (ts, content_raw, content_off) = if ts_on {
        match raw.find(char::is_whitespace) {
            Some(sp) if looks_like_ts(&raw[..sp]) => {
                // The API puts exactly one space after the timestamp.
                let cstart = if raw.as_bytes()[sp] == b' ' {
                    sp + 1
                } else {
                    sp
                };
                (Some(&raw[..sp]), &raw[cstart..], cstart)
            }
            _ if looks_like_ts(raw) => (Some(raw), "", raw.len()),
            _ => (None, raw, 0),
        }
    } else {
        (None, raw, 0)
    };

    // Base pieces: the name of the Pod, the timestamp (if split off) plus one
    // piece per ANSI span. `plain_len` is how many characters of the *plain*
    // line the piece covers (the shortened timestamp renders shorter than its
    // plain counterpart, hence the separate field).
    struct Base {
        text: String,
        style: Option<Style>,
        ts: bool,
        role: Role,
        plain_len: usize,
        /// Not the text of the plain line, but a shorter one.
        cut: bool,
    }
    let mut base: Vec<Base> = Vec::new();
    if let Some((name, color)) = pod {
        let short = short_name(name);
        for (cut, text, plain_len, role) in [
            (short != name, short, name.len(), Role::Pod(color)),
            (false, PREFIX_END.into(), PREFIX_END.len(), Role::Note),
        ] {
            base.push(Base {
                text,
                style: None,
                ts: false,
                role,
                plain_len,
                cut,
            });
        }
    }
    if let Some(ts) = ts {
        base.push(Base {
            text: format!("{} ", shorten_ts(ts)),
            style: None,
            ts: true,
            role: Role::Text,
            plain_len: content_off,
            cut: true,
        });
    }
    for span in ansi::spans(content_raw) {
        let plain_len = span.text.len();
        base.push(Base {
            text: span.text,
            style: Some(span.style),
            ts: false,
            role: Role::Text,
            plain_len,
            cut: false,
        });
    }
    let plain_len: usize = base.iter().map(|b| b.plain_len).sum();

    // Match flags over plain-line coordinates: 0 none, 1 match, 2 active.
    let mut flags = vec![0u8; plain_len];
    for m in matches {
        let v = if active == Some((m.start, m.end)) {
            2
        } else {
            1
        };
        let s = m.start.min(plain_len);
        let e = m.end.min(plain_len);
        for f in flags[s..e].iter_mut() {
            if *f < v {
                *f = v;
            }
        }
    }

    // Split each piece at flag-run boundaries (timestamps and names that are
    // cut are never highlighted — see fn doc).
    let mut pieces: Vec<Piece> = Vec::new();
    let mut cursor = 0usize;
    for b in base {
        if b.cut {
            pieces.push(Piece {
                text: b.text,
                style: None,
                ts: b.ts,
                role: b.role,
                hl: false,
                active: false,
            });
            cursor += b.plain_len;
            continue;
        }
        let text = b.text;
        let mut i = 0;
        while i < text.len() {
            let f = flags[cursor + i];
            let mut j = i + 1;
            while j < text.len() && flags[cursor + j] == f {
                j += 1;
            }
            pieces.push(Piece {
                text: text[i..j].to_string(),
                style: b.style,
                ts: false,
                role: b.role,
                hl: f > 0,
                active: f == 2,
            });
            i = j;
        }
        cursor += text.len();
    }
    pieces
}

// ---------------------------------------------------------------- lines

/// Append lines to a buffer and drop the oldest above the line cap. Returns how
/// many were dropped.
pub fn push_lines<T>(buffer: &mut Vec<T>, lines: impl IntoIterator<Item = T>) -> usize {
    buffer.extend(lines);
    let drop = buffer.len().saturating_sub(MAX_LINES);
    buffer.drain(..drop);
    drop
}

/// A tab in a line goes on at the next multiple of this many columns.
pub const TAB: usize = 8;

/// How many columns a line takes in a font whose letters are all as wide.
pub fn columns(line: &str) -> usize {
    line.chars().fold(0, |column, c| match c {
        '\t' => (column / TAB + 1) * TAB,
        // Chinese letters and the like take two.
        '\u{1100}'.. => column + 2,
        _ => column + 1,
    })
}

/// Write a downloaded log. The error is for the user.
pub fn save(path: &std::path::Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("Could not save the log: {e}"))
}

/// Add the error of one container to those of the others and return the text
/// for all of them.
pub fn add_stream_error(errors: &mut Vec<String>, container: &str, error: &str) -> String {
    errors.push(format!("[{container}] {error}"));
    errors.join(" · ")
}

/// Name suggested for a downloaded log.
pub fn log_file_name(pod: &str) -> String {
    format!("{pod}.log")
}

// ---------------------------------------------------------------- containers

/// The container to start with: `initial` if the pod has it, else the first.
pub fn pick_container(initial: Option<&String>, containers: &[String]) -> Option<String> {
    initial
        .filter(|c| containers.contains(c))
        .cloned()
        .or_else(|| containers.first().cloned())
}

/// The containers to read: the selected one, or all without a selection.
pub fn selected_containers(selected: Option<String>, containers: &[String]) -> Vec<String> {
    selected
        .map(|c| vec![c])
        .unwrap_or_else(|| containers.to_vec())
}

/// Log selection includes init and ephemeral containers too; the terminal's
/// separate selector still only offers regular containers.
pub(crate) fn log_container_names(pod: &Pod) -> Vec<String> {
    let Some(spec) = &pod.spec else {
        return Vec::new();
    };
    let mut names: Vec<String> = spec.containers.iter().map(|c| c.name.clone()).collect();
    names.sort();
    let mut extra: Vec<String> = spec
        .init_containers
        .iter()
        .flatten()
        .map(|c| c.name.clone())
        .collect();
    extra.extend(
        spec.ephemeral_containers
            .iter()
            .flatten()
            .map(|c| c.name.clone()),
    );
    extra.sort();
    for name in extra {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The containers of a pod whose logs can be shown, regular ones first.
pub async fn fetch_log_containers(
    client: &kube::Client,
    namespace: &str,
    pod: &str,
) -> Result<Vec<String>, String> {
    let api: Api<Pod> = Api::namespaced(client.clone(), namespace);
    let pod = api.get(pod).await.map_err(|e| format!("{e:#}"))?;
    Ok(log_container_names(&pod))
}

/// Keep the API timestamp first so the existing timestamp renderer and search
/// offsets still work. Inter-container order is arrival order, not a global
/// timestamp sort.
fn label_log_line(container: &str, line: &str, timestamps: bool) -> String {
    if timestamps {
        if let Some((timestamp, rest)) = line.split_once(' ') {
            if looks_like_ts(timestamp) {
                return format!("{timestamp} [{container}] {rest}");
            }
        }
    }
    format!("[{container}] {line}")
}

/// The line to show: with the name of its container when all are combined.
pub fn shown_line(container: &str, line: String, all_containers: bool, timestamps: bool) -> String {
    if all_containers {
        label_log_line(container, &line, timestamps)
    } else {
        line
    }
}

/// The container a line comes from, and the line or why its stream failed.
pub type LogEvent = (String, Result<String, String>);
/// The lines of one container.
pub type LogStream = BoxStream<'static, LogEvent>;

/// Open independently, so a failed container never cancels the other streams.
fn container_log_stream(
    api: Api<Pod>,
    pod: String,
    container: String,
    params: LogParams,
) -> LogStream {
    let source = container;
    stream::once(async move {
        api.log_stream(&pod, &params)
            .await
            .map_err(|e| format!("{e:#}"))
    })
    .map_ok(|reader| reader.lines().map_err(|e| format!("{e:#}")))
    .try_flatten()
    .map(move |line| (source.clone(), line))
    .boxed()
}

fn merge_log_streams(streams: Vec<LogStream>) -> SelectAll<LogStream> {
    stream::select_all(streams)
}

/// Stream the logs of `containers` side by side, in arrival order.
pub fn open_log_streams(
    api: Api<Pod>,
    pod: &str,
    containers: &[String],
    params: &LogParams,
) -> SelectAll<LogStream> {
    let streams = containers
        .iter()
        .map(|container| {
            let mut params = params.clone();
            params.container = Some(container.clone());
            container_log_stream(api.clone(), pod.to_string(), container.clone(), params)
        })
        .collect();
    merge_log_streams(streams)
}

/// What to ask the API for when a viewer starts to stream.
pub fn stream_params(follow: bool, timestamps: bool, previous: bool) -> LogParams {
    LogParams {
        follow,
        timestamps,
        previous,
        tail_lines: Some(TAIL_LINES),
        ..Default::default()
    }
}

/// Download → All Logs: refetch the pod's logs from the API (not the ring
/// buffer, which may have dropped old lines). A container that fails leaves a
/// line with its error in the text.
pub async fn fetch_all_logs(
    client: kube::Client,
    ns: &str,
    pod: &str,
    containers: &[String],
    all_containers: bool,
    timestamps: bool,
    previous: bool,
) -> String {
    let api = Api::<Pod>::namespaced(client, ns);
    let lp = LogParams {
        tail_lines: Some(ALL_LOGS_LIMIT),
        timestamps,
        previous,
        ..Default::default()
    };
    let mut streams = open_log_streams(api, pod, containers, &lp);
    let mut text = String::new();
    let mut count = 0;
    while let Some((container, result)) = streams.next().await {
        match result {
            Ok(line) => {
                let line = shown_line(&container, line, all_containers, timestamps);
                text.push_str(&line);
                text.push('\n');
                count += 1;
                if count >= ALL_LOGS_LIMIT {
                    text.push_str("# Download stopped at the 50,000-line limit.\n");
                    break;
                }
            }
            Err(e) => text.push_str(&format!("# [{container}] failed to fetch logs: {e}\n")),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn all_container_labels_preserve_timestamps_and_search_offsets() {
        let line = label_log_line("sidecar", "2026-12-21T14:32:05.123456789Z hello", true);
        assert_eq!(line, "2026-12-21T14:32:05.123456789Z [sidecar] hello");
        let state =
            compute_search_state("sidecar", false, false, false, std::slice::from_ref(&line));
        assert_eq!(state.matches.len(), 1);
        let pieces = layout_line(&line, true, &state.matches, None);
        assert!(pieces[0].ts);
        assert!(pieces
            .iter()
            .any(|piece| piece.text == "sidecar" && piece.hl));
        assert_eq!(label_log_line("web", "hello", false), "[web] hello");
        assert_eq!(
            label_log_line("web", "no timestamp", true),
            "[web] no timestamp"
        );
    }

    #[test]
    fn log_containers_include_init_and_ephemeral_without_changing_default() {
        let pod: Pod = serde_json::from_value(serde_json::json!({
            "metadata": {"name": "test"},
            "spec": {
                "containers": [{"name": "web"}, {"name": "sidecar"}],
                "initContainers": [{"name": "init"}],
                "ephemeralContainers": [{"name": "debug"}]
            }
        }))
        .unwrap();
        assert_eq!(
            log_container_names(&pod),
            vec!["sidecar", "web", "debug", "init"]
        );
    }

    #[tokio::test]
    async fn concurrent_container_streams_survive_individual_errors() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio::sync::Notify;
        use tokio::time::{timeout, Duration};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let release = Arc::new(Notify::new());
        let queries = Arc::new(Mutex::new(Vec::new()));
        let server_release = release.clone();
        let server_queries = queries.clone();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let release = server_release.clone();
                let queries = server_queries.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut bytes = [0u8; 1024];
                    while !request.windows(4).any(|s| s == b"\r\n\r\n") {
                        let n = socket.read(&mut bytes).await.unwrap();
                        if n == 0 {
                            return;
                        }
                        request.extend_from_slice(&bytes[..n]);
                    }
                    let req = String::from_utf8_lossy(&request).to_string();
                    queries.lock().unwrap().push(req.clone());
                    if req.contains("container=web") {
                        socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n6\r\nfirst\n\r\n").await.unwrap();
                        release.notified().await;
                        socket
                            .write_all(b"6\r\nlater\n\r\n0\r\n\r\n")
                            .await
                            .unwrap();
                    } else if req.contains("container=sidecar") {
                        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nsidecar\n").await.unwrap();
                    } else {
                        let body = r#"{"kind":"Status","apiVersion":"v1","status":"Failure","message":"denied","reason":"Forbidden","code":403}"#;
                        let response = format!("HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                        socket.write_all(response.as_bytes()).await.unwrap();
                    }
                });
            }
        });
        let config = kube::Config::new(format!("http://{address}").parse().unwrap());
        let client = kube::Client::try_from(config).unwrap();
        let api = Api::<Pod>::namespaced(client, "default");
        let params = LogParams {
            follow: true,
            timestamps: true,
            previous: true,
            tail_lines: Some(2000),
            ..Default::default()
        };
        let mut streams =
            open_log_streams(api, "test", &lines(&["web", "sidecar", "broken"]), &params);
        let mut events = Vec::new();
        for _ in 0..3 {
            events.push(
                timeout(Duration::from_secs(5), streams.next())
                    .await
                    .unwrap()
                    .unwrap(),
            );
        }
        assert!(events
            .iter()
            .any(|(name, result)| name == "web" && result.as_deref() == Ok("first")));
        assert!(events
            .iter()
            .any(|(name, result)| name == "sidecar" && result.as_deref() == Ok("sidecar")));
        assert!(events
            .iter()
            .any(|(name, result)| name == "broken" && result.is_err()));
        // The quiet web stream stayed open while the other container completed
        // and the failed one reported its error.
        release.notify_one();
        let (name, line) = timeout(Duration::from_secs(5), streams.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((name.as_str(), line.unwrap().as_str()), ("web", "later"));
        assert!(timeout(Duration::from_secs(5), streams.next())
            .await
            .unwrap()
            .is_none());
        let queries = queries.lock().unwrap();
        assert_eq!(queries.len(), 3);
        assert!(queries.iter().all(|q| q.contains("follow=true")
            && q.contains("timestamps=true")
            && q.contains("previous=true")));
        server.abort();
    }

    /// (line, start) of every match.
    fn found(state: &SearchState) -> Vec<(usize, usize)> {
        state
            .matches
            .iter()
            .map(|m| (m.line_idx, m.start))
            .collect()
    }

    #[test]
    fn plain_search_finds_the_query_as_typed() {
        let log = lines(&["GET /a.b 200", "GET /aXb 200", "say a.b, a.b"]);
        let state = compute_search_state("a.b", false, false, false, &log);
        assert_eq!(found(&state), vec![(0, 5), (2, 4), (2, 9)]);
        // Punctuation counts, and so do spaces.
        let state = compute_search_state("] 5", false, false, false, &lines(&["[x] 5", "[x]5"]));
        assert_eq!(found(&state), vec![(0, 2)]);
    }

    #[test]
    fn case_matters_only_when_asked() {
        let log = lines(&["error", "Error"]);
        assert_eq!(
            compute_search_state("Error", false, false, false, &log)
                .matches
                .len(),
            2
        );
        let strict = compute_search_state("Error", true, false, false, &log);
        assert_eq!(found(&strict), vec![(1, 0)]);
    }

    #[test]
    fn regex_search_uses_the_expression() {
        let log = lines(&["error 12", "warn 7"]);
        let state = compute_search_state(r"error|\d+$", false, true, false, &log);
        assert_eq!(found(&state), vec![(0, 0), (0, 6), (1, 5)]);
        // Matches of nothing are left out.
        let state = compute_search_state("z*", false, true, true, &log);
        assert_eq!((state.matches.len(), state.filtered), (0, Some(vec![])));
    }

    #[test]
    fn invalid_expression_is_reported_and_hides_nothing() {
        let state = compute_search_state("[", false, true, true, &lines(&["a"]));
        assert!(state.invalid);
        assert_eq!(state.filtered, None);
        assert!(!compute_search_state("[", false, false, true, &lines(&["a"])).invalid);
    }

    #[test]
    fn filtered_matches_point_at_the_lines_on_screen() {
        let log = lines(&["foo only", "nothing", "bar", "a foo"]);
        let state = compute_search_state("foo", false, false, true, &log);
        assert_eq!(state.filtered, Some(vec![0, 3]));
        assert_eq!(found(&state), vec![(0, 0), (1, 2)]);
    }

    #[test]
    fn layout_splits_timestamp_and_applies_ansi_styles() {
        let raw = "2026-12-21T14:32:05.123456789Z \u{1b}[32mok\u{1b}[0m rest";
        let ps = layout_line(raw, true, &[], None);
        assert_eq!(ps.len(), 3);
        assert!(ps[0].ts);
        // Nanosecond fraction shortened to milliseconds.
        assert_eq!(ps[0].text, "2026-12-21T14:32:05.123Z ");
        assert_eq!(ps[1].text, "ok");
        assert_eq!(ps[1].style.as_ref().unwrap().fg, Some([0x00, 0xcd, 0x00]));
        assert_eq!(ps[2].text, " rest");
        assert_eq!(ps[2].style.as_ref().unwrap(), &Style::default());
    }

    #[test]
    fn layout_without_timestamps_keeps_plain_content() {
        let ps = layout_line("plain line", false, &[], None);
        assert_eq!(ps.len(), 1);
        assert!(!ps[0].ts);
        assert_eq!(ps[0].text, "plain line");
    }

    #[test]
    fn layout_marks_and_splits_matches_around_ansi_runs() {
        // ANSI codes sit between the matched words; match offsets are in
        // plain coordinates (codes stripped), so they map onto the spans.
        // Plain text: "err-or-warn" -> "or" at (4,6), "warn" at (7,11).
        let raw = "\u{1b}[31merr\u{1b}[0m-or-\u{1b}[1mwarn\u{1b}[0m";
        let ms = vec![
            Match {
                line_idx: 0,
                start: 4,
                end: 6,
            },
            Match {
                line_idx: 0,
                start: 7,
                end: 11,
            },
        ];
        let ps = layout_line(raw, false, &ms, Some((4, 6)));
        let texts: Vec<&str> = ps.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, vec!["err", "-", "or", "-", "warn"]);
        assert!(!ps[0].hl);
        assert!(ps[0].style.as_ref().unwrap().fg.is_some()); // red kept
        assert!(ps[2].hl && ps[2].active); // active match
        assert!(ps[4].hl && !ps[4].active);
        // Highlighted pieces keep their fg but drop the ANSI bg (the
        // highlight class wins): checked via the css() contract in ansi.rs.
        assert!(!ps[2]
            .style
            .as_ref()
            .unwrap()
            .css(false)
            .contains("background"));
    }

    #[test]
    fn layout_does_not_highlight_inside_the_timestamp() {
        // A query matching the timestamp itself still counts for nav, but
        // the rendered prefix stays unhighlighted (shortening would shift
        // the offsets).
        let raw = "2026-12-21T14:32:05.123Z hello";
        let ms = vec![Match {
            line_idx: 0,
            start: 0,
            end: 4,
        }];
        let ps = layout_line(raw, true, &ms, Some((0, 4)));
        assert!(ps[0].ts && !ps[0].hl && !ps[0].active);
        assert_eq!(ps[1].text, "hello");
        assert!(!ps[1].hl);
    }

    #[test]
    fn the_name_of_the_pod_comes_first_and_can_be_searched() {
        let raw = "2026-12-21T14:32:05.123456789Z ready";
        let plain = format!("web-1 │ {raw}");
        let found = |query| {
            let lines = std::slice::from_ref(&plain);
            compute_search_state(query, false, false, false, lines).matches
        };
        let pod = Some(("web-1", 3));
        let pieces = layout_line_of(pod, raw, true, &found("web"), None);
        let texts: Vec<&str> = pieces.iter().map(|p| p.text.as_str()).collect();
        let time = "2026-12-21T14:32:05.123Z ";
        assert_eq!(texts, ["web", "-1", " │ ", time, "ready"]);
        assert!(pieces[0].hl && !pieces[1].hl && pieces[3].ts);
        assert_eq!((pieces[0].role, pieces[4].role), (Role::Pod(3), Role::Text));
        let pieces = layout_line_of(pod, raw, true, &found("ready"), None);
        assert!(pieces.last().unwrap().hl);

        // A match still points at the right letters after a name that was cut.
        let name = "a-very-long-name-of-a-workload-7d9f8c6b5d-x2k4z";
        assert_eq!(short_name(name), "a-very-long-name-of-…ad-7d9f8c6b5d-x2k4z");
        let plain = format!("{name} │ ready");
        let lines = std::slice::from_ref(&plain);
        let matches = compute_search_state("ready", false, false, false, lines).matches;
        let pieces = layout_line_of(Some((name, 0)), "ready", false, &matches, None);
        assert_eq!(pieces[0].text, short_name(name));
        assert!(pieces[2].hl && pieces[2].text == "ready");
    }

    #[test]
    fn filter_decides_which_lines_are_shown_and_downloaded() {
        let log = lines(&["foo", "bar", "a foo"]);
        let all = compute_search_state("foo", false, false, false, &log);
        assert_eq!((all.shown_count(log.len()), all.buffer_index(1)), (3, 1));
        assert_eq!(all.visible_text(&log), "foo\nbar\na foo");
        let filtered = compute_search_state("foo", false, false, true, &log);
        assert_eq!(filtered.shown_count(log.len()), 2);
        assert_eq!(filtered.buffer_index(1), 2);
        assert_eq!(filtered.visible_text(&log), "foo\na foo");
    }

    #[test]
    fn each_line_knows_its_matches() {
        let log = lines(&["foo", "foo foo", "bar", "foo"]);
        let state = compute_search_state("foo", false, false, false, &log);
        let starts = |line| -> Vec<usize> {
            let matches = state.matches_on(line).iter();
            matches.map(|m| m.start).collect()
        };
        assert_eq!(starts(1), vec![0, 4]);
        assert_eq!(starts(2), Vec::<usize>::new());
        assert_eq!(starts(3), vec![0]);
        // The view can be scrolled past the end when lines go away.
        assert!(starts(9).is_empty());
    }

    #[test]
    fn new_and_dropped_lines_give_the_same_result_as_a_new_search() {
        let log = lines(&["foo", "bar", "a foo", "foo foo", "bar", "foo"]);
        let pattern = search_pattern("foo", false, false).unwrap();
        for filter in [false, true] {
            let mut state = compute_search_state("foo", false, false, filter, &log[..3]);
            state.add_lines(&pattern, &log, 3);
            assert!(state == compute_search_state("foo", false, false, filter, &log));
            assert_eq!(state.drop_lines(3), 2);
            assert!(state == compute_search_state("foo", false, false, filter, &log[3..]));
            assert_eq!(state.drop_lines(3), 3);
            assert!(state == compute_search_state("foo", false, false, filter, &[]));
        }
    }

    #[test]
    fn match_count_names_the_active_match() {
        let log = lines(&["foo foo"]);
        let state = compute_search_state("foo", false, false, false, &log);
        assert_eq!(state.active_index(7), 1);
        assert_eq!(state.count_text(1), "2 of 2");
        let none = compute_search_state("x", false, false, false, &log);
        assert_eq!(none.active_index(7), 0);
        assert_eq!(none.count_text(0), "No matches");
        let invalid = compute_search_state("[", false, true, false, &log);
        assert_eq!(invalid.count_text(0), "Invalid expression");
    }

    #[test]
    fn match_navigation_wraps_and_leaves_lines_above() {
        assert_eq!((wrap_match(1, 3), wrap_match(3, 3)), (1, 0));
        assert_eq!((previous_match(2, 3), previous_match(0, 3)), (1, 2));
        assert_eq!(match_scroll_top(100, 20.0, 600.0), 1790.0);
        assert_eq!(match_scroll_top(1, 20.0, 600.0), 0.0);
    }

    #[test]
    fn buffer_drops_the_oldest_lines() {
        let mut buffer = vec!["old".to_string(); MAX_LINES];
        assert_eq!(push_lines(&mut buffer, ["new".to_string()]), 1);
        assert_eq!(buffer.len(), MAX_LINES);
        assert_eq!(buffer.last().unwrap(), "new");
    }

    #[test]
    fn tabs_and_wide_letters_take_more_columns() {
        assert_eq!(columns("abc"), 3);
        assert_eq!(columns("abc\tdéf"), 11);
        assert_eq!(columns("日本"), 4);
    }

    #[test]
    fn errors_of_several_containers_are_joined() {
        let mut errors = Vec::new();
        assert_eq!(
            add_stream_error(&mut errors, "web", "denied"),
            "[web] denied"
        );
        assert_eq!(
            add_stream_error(&mut errors, "db", "gone"),
            "[web] denied · [db] gone"
        );
    }

    #[test]
    fn container_choice_falls_back_to_the_first() {
        let names = lines(&["a", "b"]);
        let pick = |initial: Option<&str>, names: &[String]| {
            pick_container(initial.map(str::to_string).as_ref(), names)
        };
        assert_eq!(pick(Some("b"), &names).as_deref(), Some("b"));
        assert_eq!(pick(Some("gone"), &names).as_deref(), Some("a"));
        assert_eq!(pick(None, &names).as_deref(), Some("a"));
        assert_eq!(pick(Some("b"), &[]), None);
        assert_eq!(selected_containers(None, &names), names);
        assert_eq!(selected_containers(Some("b".into()), &names), vec!["b"]);
    }
}
