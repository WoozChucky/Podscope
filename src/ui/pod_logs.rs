//! Pod log viewer: streams container logs into a bottom-dock tab (see
//! [`crate::ui::dock`]) with a container dropdown (the pod is fixed — a dock
//! tab is per-pod), follow / timestamps / previous toggles, search
//! & filtering with match highlighting, and a Download (Visible / All Logs)
//! action.
//!
//! The component is self-contained: it fetches the pod's container list
//! itself and streams either the picked container or all containers concurrently.
//!
//! ANSI escape codes are
//! parsed into colored spans (`crate::ansi`), the API timestamp prefix
//! (when enabled) gets its own dimmed span, and search matches are
//! highlighted, with an outline on the active one.
//!
//! Rendering is virtualized: lines live in a ring buffer (MAX_LINES) and
//! only the rows intersecting the scroll viewport are mounted, so
//! multi-thousand-line logs stay responsive.

use std::rc::Rc;

use dioxus::html::events::{MountedEvent, ScrollBehavior, ScrollEvent};
use dioxus::html::geometry::PixelsVector2D;
use dioxus::prelude::*;
use futures::{
    stream::{self, LocalBoxStream, SelectAll},
    AsyncBufReadExt, StreamExt, TryStreamExt,
};
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, LogParams};
use regex::{Regex, RegexBuilder};

use crate::ansi::{self, Style};
use crate::k8s::ClusterConn;

/// Lines kept in the viewer before the oldest are dropped.
const MAX_LINES: usize = 50_000;
/// Rendered line height in px — must match `.logs-line` in main.css.
const LINE_HEIGHT: f64 = 19.0;
/// Extra rows rendered above/below the viewport so fast scrolling doesn't
/// expose blank space.
const OVERSCAN: usize = 12;
/// Cap for the Download → All Logs fetch, so a months-old pod doesn't pull
/// an unbounded stream into memory.
const ALL_LOGS_LIMIT: i64 = 50_000;

// ---------------------------------------------------------------- matching

/// One match of the search query on one line.
#[derive(Clone, Debug, PartialEq)]
struct Match {
    /// Position in the rendered (filtered or raw) line list.
    line_idx: usize,
    /// Byte range within the line text.
    start: usize,
    end: usize,
}

/// Search/filter state, recomputed from the plain-text buffer + the query
/// whenever either changes. `filtered` is `Some` only in filter mode: the
/// buffer indices of the lines to render. Matches index into that view
/// (identity in search mode), and their offsets are into the *plain* line
/// text (ANSI codes stripped), so a query can never match inside a color
/// code.
#[derive(Default, Clone, PartialEq)]
struct SearchState {
    filtered: Option<Vec<usize>>,
    matches: Vec<Match>,
    /// The query is not a valid regular expression.
    invalid: bool,
}

/// The pattern to look for: the query as typed, or as a regular expression.
/// `None` when the expression is not valid.
fn search_pattern(query: &str, case_sensitive: bool, is_regex: bool) -> Option<Regex> {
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
/// and the plain-text log buffer. Shared by the search effect (which also
/// decides whether a query change should reset the active match and scroll
/// to it).
fn compute_search_state(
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
    let mut kept = Vec::new();
    let mut matches = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        // Matches point into the lines on screen, which in filter mode are
        // only the matching ones.
        let line_idx = if filter_mode { kept.len() } else { index };
        let before = matches.len();
        matches.extend(hits(&pattern, line).map(|hit| Match {
            line_idx,
            start: hit.start(),
            end: hit.end(),
        }));
        if matches.len() > before {
            kept.push(index);
        }
    }
    SearchState {
        filtered: filter_mode.then_some(kept),
        matches,
        invalid: false,
    }
}

// ---------------------------------------------------------------- layout

/// One rendered fragment of a log line: plain text plus where it came from
/// (the timestamp prefix or the ANSI-styled content) and whether it falls
/// inside a search match.
#[derive(Debug, PartialEq)]
struct Piece {
    text: String,
    /// `None` = default log foreground (or, for `ts`, the dimmed class
    /// color). Some(style) = an ANSI-styled content run.
    style: Option<Style>,
    /// Part of the timestamp prefix (rendered with its own class).
    ts: bool,
    /// Inside a search match.
    hl: bool,
    /// Inside the *active* match (gets the outline).
    active: bool,
}

/// Does `tok` look like the RFC 3339 timestamp the API prepends when
/// `timestamps: true` is requested (`2026-12-21T14:32:05.123456789Z`)?
fn looks_like_ts(tok: &str) -> bool {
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
fn layout_line(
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

    // Base pieces: the timestamp (if split off) plus one piece per ANSI
    // span. `plain_len` is how many characters of the *plain* line the
    // piece covers (the shortened timestamp renders shorter than its plain
    // counterpart, hence the separate field).
    struct Base {
        text: String,
        style: Option<Style>,
        ts: bool,
        plain_len: usize,
    }
    let mut base: Vec<Base> = Vec::new();
    if let Some(ts) = ts {
        base.push(Base {
            text: format!("{} ", shorten_ts(ts)),
            style: None,
            ts: true,
            plain_len: content_off,
        });
    }
    for span in ansi::spans(content_raw) {
        let plain_len = span.text.len();
        base.push(Base {
            text: span.text,
            style: Some(span.style),
            ts: false,
            plain_len,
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

    // Split each piece at flag-run boundaries (timestamps are never
    // highlighted — see fn doc).
    let mut pieces: Vec<Piece> = Vec::new();
    let mut cursor = 0usize;
    for b in base {
        if b.ts {
            pieces.push(Piece {
                text: b.text,
                style: None,
                ts: true,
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
                hl: f > 0,
                active: f == 2,
            });
            i = j;
        }
        cursor += text.len();
    }
    pieces
}

// ---------------------------------------------------------------- actions

/// Save `content` to a user-chosen `<pod>.log` file via the native save
/// dialog. Cancelling the dialog is not an error.
fn save_log(content: String, pod_name: &str) {
    let fname = format!("{pod_name}.log");
    spawn(async move {
        if let Some(handle) = rfd::AsyncFileDialog::new()
            .set_file_name(&fname)
            .save_file()
            .await
        {
            let _ = std::fs::write(handle.path(), content);
        }
    });
}

/// Download → All Logs: refetch the pod's logs from the API (not the ring
/// buffer, which may have dropped old lines) and save them.
#[allow(clippy::too_many_arguments)]
fn download_all_logs(
    client: kube::Client,
    ns: String,
    pod: String,
    containers: Vec<String>,
    all_containers: bool,
    timestamps: bool,
    previous: bool,
    mut busy: Signal<bool>,
) {
    busy.set(true);
    spawn(async move {
        let api = Api::<Pod>::namespaced(client, &ns);
        let lp = LogParams {
            tail_lines: Some(ALL_LOGS_LIMIT),
            timestamps,
            previous,
            ..Default::default()
        };
        let mut streams = open_log_streams(api, &pod, &containers, &lp);
        let mut text = String::new();
        let mut count = 0;
        while let Some((container, result)) = streams.next().await {
            match result {
                Ok(line) => {
                    let line = if all_containers {
                        label_log_line(&container, &line, timestamps)
                    } else {
                        line
                    };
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
        busy.set(false);
        save_log(text, &pod);
    });
}

/// Jump to match `idx` (wrapping), un-check Follow so the stream doesn't
/// yank the view back to the bottom, and scroll the match line towards the
/// top of the viewport.
fn goto_match(
    search: Memo<SearchState>,
    mut active: Signal<usize>,
    mut follow: Signal<bool>,
    mut scroll_top: Signal<f64>,
    viewport_h: Signal<f64>,
    view_data: Signal<Option<Rc<MountedData>>>,
    idx: usize,
) {
    let n = search.read().matches.len();
    if n == 0 {
        return;
    }
    let idx = idx.rem_euclid(n);
    active.set(idx);
    follow.set(false);
    let line_idx = search.read().matches[idx].line_idx;
    let target = ((line_idx as f64) * LINE_HEIGHT - *viewport_h.read() * 0.35).max(0.0);
    scroll_top.set(target);
    if let Some(data) = view_data.read().clone() {
        spawn(async move {
            let _ = data
                .scroll(PixelsVector2D::new(0.0, target), ScrollBehavior::Instant)
                .await;
        });
    }
}

/// Clear the log buffers and restart the stream with the current options.
/// A plain fn (not a closure) so every handler can call it without fighting
/// closure-capture mutability rules.
fn restart_stream(
    mut lf: UseFuture,
    mut lines: Signal<Vec<String>>,
    mut plain: Signal<Vec<String>>,
    mut error: Signal<Option<String>>,
) {
    lines.set(Vec::new());
    plain.set(Vec::new());
    error.set(None);
    lf.restart();
}

/// Append one line to both buffers (raw for rendering — the ANSI codes
/// carry the colors — and stripped for searching), enforcing the line cap
/// on each.
fn push_line(mut lines: Signal<Vec<String>>, mut plain: Signal<Vec<String>>, line: String) {
    let stripped = ansi::strip(&line);
    {
        let mut l = lines.write();
        l.push(line);
        if l.len() > MAX_LINES {
            let drop = l.len() - MAX_LINES;
            l.drain(..drop);
        }
    }
    {
        let mut p = plain.write();
        p.push(stripped);
        if p.len() > MAX_LINES {
            let drop = p.len() - MAX_LINES;
            p.drain(..drop);
        }
    }
}

// ---------------------------------------------------------------- k8s fetches

/// Regular container names for the terminal pane's container dropdown.
pub(crate) async fn fetch_containers(
    client: &kube::Client,
    namespace: &str,
    pod: &str,
) -> Result<Vec<String>, String> {
    let api: Api<Pod> = Api::namespaced(client.clone(), namespace);
    let p = api.get(pod).await.map_err(|e| format!("{e:#}"))?;
    let mut cs: Vec<String> = p
        .spec
        .map(|s| s.containers)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.name)
        .collect();
    cs.sort();
    Ok(cs)
}

/// Log selection includes init and ephemeral containers too; the terminal's
/// separate selector still only offers regular containers.
fn log_container_names(pod: &Pod) -> Vec<String> {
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

async fn fetch_log_containers(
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

type LogEvent = (String, Result<String, String>);
type LogStream = LocalBoxStream<'static, LogEvent>;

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
    .boxed_local()
}

fn merge_log_streams(streams: Vec<LogStream>) -> SelectAll<LogStream> {
    stream::select_all(streams)
}

fn open_log_streams(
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

// ---------------------------------------------------------------- component

#[component]
pub fn PodLogs(
    conn: ClusterConn,
    namespace: String,
    pod: String,
    /// Container to stream first, when the caller knows it (dock tabs open
    /// without one — the pod's first container is used instead).
    initial_container: Option<String>,
) -> Element {
    // Plain (non-signal) copies for the stream closure: kube's Client is
    // cheap to clone, and the closure clones these again per invocation.
    let client = conn.client.clone();

    // The pod is fixed for the lifetime of the view (a dock tab is per-pod;
    // the toolbar's dropdown picks which container to stream).
    let mut containers = use_signal(Vec::<String>::new);
    let mut container = use_signal(|| initial_container.clone());
    let mut follow = use_signal(|| true);
    let mut timestamps = use_signal(|| false);
    let mut previous = use_signal(|| false);
    // Raw lines (ANSI codes intact — the renderer turns them into colors)
    // and a stripped mirror used for searching, so a query can never match
    // inside a color code. Both buffers stay in lockstep.
    let mut lines = use_signal(Vec::<String>::new);
    let mut plain = use_signal(Vec::<String>::new);
    let mut error = use_signal(|| None::<String>);
    let mut streaming = use_signal(|| false);

    // Virtual-list scroll state: pixels scrolled from the top and the
    // viewport height in px (updated from onscroll / onmounted).
    let mut scroll_top = use_signal(|| 0.0f64);
    let mut viewport_h = use_signal(|| 600.0f64);

    // ---- search / filter ----
    let mut query = use_signal(String::new);
    let mut case_sensitive = use_signal(|| false);
    let mut regex_mode = use_signal(|| false);
    let mut filter_mode = use_signal(|| false);
    // Active match index into SearchState::matches, clamped at render.
    let mut active = use_signal(|| 0usize);
    // A memo, not a signal set by an effect: line numbers and offsets are only
    // valid for the exact lines they were computed from, and an effect runs
    // after the render that already shows other lines.
    let search = use_memo(move || {
        compute_search_state(
            &query.read(),
            case_sensitive(),
            regex_mode(),
            filter_mode(),
            &plain.read(),
        )
    });

    // Mounted handle of the log container, for programmatic scrolling
    // (match navigation, follow auto-scroll). Declared before the search
    // effect because jumping to the first match needs it.
    let mut view_data = use_signal(|| None::<Rc<MountedData>>);

    // Non-reactive memory of the last query/toggle key, so the effect can
    // tell "the user typed something" (reset the active match and scroll
    // to the first one) apart from "the stream appended a line" (keep the
    // active match where it is). A plain Rc<RefCell> — reading or writing
    // it never schedules the effect, so it can't feed itself.
    let last_key = Rc::new(std::cell::RefCell::new((
        String::new(),
        false, // case_sensitive
        false, // regex_mode
        false, // filter_mode
    )));

    // Move to the first match when the search changes, but not when the
    // stream appends a line.
    use_effect(move || {
        let q = query();
        let key = (q.clone(), case_sensitive(), regex_mode(), filter_mode());
        let changed = *last_key.borrow() != key;
        if changed {
            *last_key.borrow_mut() = key;
            let first = search.read().matches.first().map(|m| m.line_idx);
            // A new query (or toggle) restarts match navigation at the
            // first match and scrolls it into view, so the active
            // highlight is never left off-screen by a stale index.
            active.set(0);
            if !q.is_empty() {
                follow.set(false);
                if let Some(line_idx) = first {
                    let target =
                        ((line_idx as f64) * LINE_HEIGHT - *viewport_h.peek() * 0.35).max(0.0);
                    scroll_top.set(target);
                    if let Some(data) = view_data.peek().clone() {
                        spawn(async move {
                            let _ = data
                                .scroll(PixelsVector2D::new(0.0, target), ScrollBehavior::Instant)
                                .await;
                        });
                    }
                }
            }
        }
    });

    // Clones for the download handlers below: the stream future consumes
    // the originals, and each handler closure must be `Fn` (clone per call).
    let pod_vis = pod.clone();
    let client_dl = client.clone();
    let ns_dl = namespace.clone();
    let pod_dl = pod.clone();

    // One stream task; option changes call `restart_stream` explicitly
    // (Dioxus 0.7 `use_future` does not re-run when signals change). The
    // outer closure clones its non-Copy captures on every invocation so it
    // stays `Fn`, which `use_future` requires (it calls it on each restart).
    let log_future = use_future(move || {
        let client = client.clone();
        let namespace = namespace.clone();
        let pod = pod.clone();
        let initial_container = initial_container.clone();
        async move {
            // Resolve which container to stream before opening it: fetch the
            // pod's container list once (restarts re-use the known list),
            // then stream the requested container or the pod's first one.
            if containers.read().is_empty() {
                match fetch_log_containers(&client, &namespace, &pod).await {
                    Ok(cs) => {
                        let pick = initial_container
                            .as_ref()
                            .filter(|c| cs.contains(c))
                            .cloned()
                            .or_else(|| cs.first().cloned());
                        containers.set(cs);
                        container.set(pick);
                    }
                    Err(e) => {
                        streaming.set(false);
                        error.set(Some(e));
                        return;
                    }
                }
            }
            let selected = container.read().clone();
            let all_containers = selected.is_none();
            let selected_containers = selected
                .map(|c| vec![c])
                .unwrap_or_else(|| containers.read().clone());
            if selected_containers.is_empty() {
                streaming.set(false);
                error.set(Some(
                    "This pod has no containers to show logs for.".to_string(),
                ));
                return;
            }
            let timestamps_on = *timestamps.read();
            let lp = LogParams {
                follow: *follow.read(),
                timestamps: timestamps_on,
                previous: *previous.read(),
                tail_lines: Some(2000),
                ..Default::default()
            };
            streaming.set(true);
            let api = Api::<Pod>::namespaced(client, &namespace);
            let mut streams = open_log_streams(api, &pod, &selected_containers, &lp);
            let mut errors = Vec::new();
            while let Some((source, result)) = streams.next().await {
                match result {
                    Ok(line) => {
                        let line = if all_containers {
                            label_log_line(&source, &line, timestamps_on)
                        } else {
                            line
                        };
                        push_line(lines, plain, line);
                    }
                    Err(e) => {
                        errors.push(format!("[{source}] {e}"));
                        error.set(Some(errors.join(" · ")));
                    }
                }
            }
            streaming.set(false);
        }
    });

    // All handlers capture only Copy handles (signals + the future handle)
    // and are `FnMut`, which the event system accepts.
    let on_container = move |ev: FormEvent| {
        let value = ev.value();
        container.set(if value.is_empty() { None } else { Some(value) });
        restart_stream(log_future, lines, plain, error);
    };
    let on_follow = move |ev: FormEvent| {
        follow.set(ev.checked());
        restart_stream(log_future, lines, plain, error);
    };
    let on_timestamps = move |ev: FormEvent| {
        timestamps.set(ev.checked());
        restart_stream(log_future, lines, plain, error);
    };
    let on_previous = move |ev: FormEvent| {
        previous.set(ev.checked());
        restart_stream(log_future, lines, plain, error);
    };
    let on_clear = move |_: MouseEvent| {
        // Keep the stream running; just drop what is displayed.
        lines.set(Vec::new());
        plain.set(Vec::new());
        error.set(None);
    };
    let on_retry = move |_: MouseEvent| {
        restart_stream(log_future, lines, plain, error);
    };

    // ---- download ----
    let mut dl_menu = use_signal(|| false);
    let dl_busy = use_signal(|| false);

    let on_download_visible = move |_: MouseEvent| {
        // The plain-text buffer (no escape codes) — what the viewer shows.
        let content = {
            let st = search.read();
            let pl = plain.read();
            match &st.filtered {
                Some(v) => v
                    .iter()
                    .map(|&i| pl[i].clone())
                    .collect::<Vec<_>>()
                    .join("\n"),
                None => pl.join("\n"),
            }
        };
        dl_menu.set(false);
        save_log(content, &pod_vis);
    };
    let on_download_all = move |_: MouseEvent| {
        dl_menu.set(false);
        let selected = container.read().clone();
        let all_containers = selected.is_none();
        let selected_containers = selected
            .map(|c| vec![c])
            .unwrap_or_else(|| containers.read().clone());
        download_all_logs(
            client_dl.clone(),
            ns_dl.clone(),
            pod_dl.clone(),
            selected_containers,
            all_containers,
            *timestamps.read(),
            *previous.read(),
            dl_busy,
        );
    };

    // Store the log container's mounted handle so effects and match
    // navigation can scroll it, and capture the initial viewport height.
    let on_view_mount = move |ev: MountedEvent| {
        let data = ev.data();
        view_data.set(Some(data.clone()));
        // Capture the viewport height once for the virtual list (the
        // onscroll handler keeps it updated afterwards).
        spawn(async move {
            if let Ok(rect) = data.get_client_rect().await {
                let h = rect.size.height;
                if h > 0.0 {
                    viewport_h.set(h);
                }
            }
        });
    };
    // Keep the view pinned to the newest line while following. The effect
    // tracks `lines`, so it re-runs whenever a line lands, and scrolls the
    // log container itself to the bottom via its mounted-element handle.
    use_effect(move || {
        // Read the count so the effect re-runs on every appended line.
        let _line_count = lines.read().len();
        if !*follow.read() {
            return;
        }
        let Some(data) = view_data.read().clone() else {
            return;
        };
        spawn(async move {
            if let Ok(size) = data.get_scroll_size().await {
                let _ = data
                    .scroll(
                        PixelsVector2D::new(0.0, size.height),
                        ScrollBehavior::Instant,
                    )
                    .await;
            }
        });
    });

    let on_scroll = move |ev: ScrollEvent| {
        let d = ev.data();
        scroll_top.set(d.scroll_top());
        let ch = d.client_height() as f64;
        if ch > 0.0 {
            viewport_h.set(ch);
        }
    };

    // ---- render-time geometry ----
    let searching = !query().is_empty();
    let st = search.read();
    let filtered = st.filtered.clone();
    let matches = st.matches.clone();
    let n_matches = matches.len();
    let invalid_pattern = st.invalid;
    let active_idx = if n_matches == 0 {
        0
    } else {
        active().min(n_matches - 1)
    };
    // The active match's offsets — layout_line marks its pieces.
    let active_match = if n_matches == 0 {
        None
    } else {
        Some((matches[active_idx].start, matches[active_idx].end))
    };
    let active_line = if n_matches == 0 {
        None
    } else {
        Some(matches[active_idx].line_idx)
    };

    let lines_ref = lines.read();
    // The view: buffer indices to render (identity in search mode, the
    // filtered subset in filter mode). Match line_idx values index this.
    let view: Vec<usize> = match &filtered {
        Some(v) => v.clone(),
        None => (0..lines_ref.len()).collect(),
    };
    let total = view.len();
    let view_h = *viewport_h.read();
    let first = ((*scroll_top.read() / LINE_HEIGHT) as usize).saturating_sub(OVERSCAN);
    let rows = (view_h / LINE_HEIGHT).ceil() as usize + OVERSCAN * 2;
    let last = (first + rows).min(total);
    let pad_top = (first as f64) * LINE_HEIGHT;
    let pad_bottom = (total.saturating_sub(last) as f64) * LINE_HEIGHT;

    // The window of lines to mount, with their matches attached. The text
    // is the RAW line (ANSI codes intact — layout_line turns them into
    // colors); the plain buffer only feeds search.
    let mut per_line: std::collections::BTreeMap<usize, Vec<Match>> = Default::default();
    for m in matches.iter() {
        if m.line_idx >= first && m.line_idx < last {
            per_line.entry(m.line_idx).or_default().push(m.clone());
        }
    }
    let window: Vec<(usize, String)> = (first..last)
        .map(|li| (li, lines_ref[view[li]].clone()))
        .collect();
    drop(lines_ref);
    drop(st);

    let container_value = container.read().clone().unwrap_or_default();
    let follow_value = *follow.read();
    let timestamps_value = *timestamps.read();
    let previous_value = *previous.read();
    let streaming_value = *streaming.read();
    let error_text = error.read().clone();
    let busy = *dl_busy.read();
    let menu_open = *dl_menu.read();
    let cs_value = *case_sensitive.read();
    let rx_value = *regex_mode.read();
    let flt_value = *filter_mode.read();
    // Container dropdown (picks the container to stream):
    // the pod's containers, fetched with the first stream. Until the fetch
    // lands the dropdown is hidden — there is nothing to pick yet.
    let container_list = containers.read().clone();

    rsx! {
        div { class: "logs-panel",
            div { class: "logs-toolbar",
                if !container_list.is_empty() {
                    select {
                        class: "container-select",
                        title: "Container (all-container logs are combined in arrival order)",
                        aria_label: "Container",
                        onchange: on_container,
                        option { value: "", selected: container_value.is_empty(), "All containers" }
                        for c in container_list {
                            option { value: "{c}", selected: c == container_value, "{c}" }
                        }
                    }
                }
                label { class: "logs-toggle",
                    input {
                        r#type: "checkbox",
                        checked: follow_value,
                        oninput: on_follow,
                    }
                    "Follow"
                }
                label { class: "logs-toggle",
                    input {
                        r#type: "checkbox",
                        checked: timestamps_value,
                        oninput: on_timestamps,
                    }
                    "Timestamps"
                }
                label { class: "logs-toggle",
                    input {
                        r#type: "checkbox",
                        checked: previous_value,
                        oninput: on_previous,
                    }
                    "Previous"
                }
                div { class: "toolbar-spacer" }

                // ---- search box, match navigation, mode toggles ----
                div { class: "logs-search",
                    input {
                        class: "logs-search-input",
                        r#type: "text",
                        placeholder: "Search in logs",
                        spellcheck: false,
                        value: "{query}",
                        oninput: move |ev: FormEvent| query.set(ev.value()),
                        onkeydown: move |ev: KeyboardEvent| {
                            if ev.key() == Key::Enter {
                                ev.prevent_default();
                                if ev.modifiers().shift() {
                                    goto_match(search, active, follow, scroll_top, viewport_h, view_data, active_idx.wrapping_sub(1));
                                } else {
                                    goto_match(search, active, follow, scroll_top, viewport_h, view_data, active_idx + 1);
                                }
                            } else if ev.key() == Key::Escape {
                                ev.prevent_default();
                                query.set(String::new());
                            }
                        },
                    }
                    if searching {
                        span { class: "logs-search-count",
                            if invalid_pattern { "Invalid expression" } else if n_matches == 0 { "No matches" } else { "{active_idx + 1} of {n_matches}" }
                        }
                        button {
                            class: "logs-search-nav",
                            title: "Previous match (Shift+Enter)",
                            disabled: n_matches == 0,
                            onclick: move |_| goto_match(search, active, follow, scroll_top, viewport_h, view_data, active_idx.wrapping_sub(1)),
                            "‹"
                        }
                        button {
                            class: "logs-search-nav",
                            title: "Next match (Enter)",
                            disabled: n_matches == 0,
                            onclick: move |_| goto_match(search, active, follow, scroll_top, viewport_h, view_data, active_idx + 1),
                            "›"
                        }
                    }
                    button {
                        class: if cs_value { "logs-search-toggle on" } else { "logs-search-toggle" },
                        title: "Match case",
                        onclick: move |_| case_sensitive.set(!case_sensitive()),
                        "Aa"
                    }
                    button {
                        class: if rx_value { "logs-search-toggle on" } else { "logs-search-toggle" },
                        title: "Regular expression",
                        onclick: move |_| regex_mode.set(!regex_mode()),
                        ".*"
                    }
                    button {
                        class: if flt_value { "logs-search-toggle on" } else { "logs-search-toggle" },
                        title: if flt_value { "Filtering: showing only matching lines" } else { "Filter to matching lines" },
                        onclick: move |_| filter_mode.set(!filter_mode()),
                        "Filter"
                    }
                }

                if streaming_value {
                    span { class: "logs-status",
                        span { class: "status-dot ok" }
                        "streaming"
                    }
                }
                span { class: "logs-count dim", "{total} lines" }

                // ---- download menu ----
                div { class: "logs-download",
                    button {
                        class: "btn",
                        title: if busy { "Downloading logs…" } else { "Download logs" },
                        disabled: total == 0 || busy,
                        onclick: move |ev: MouseEvent| {
                            ev.stop_propagation();
                            dl_menu.set(!dl_menu());
                        },
                        if busy { "Downloading…" } else { "Download ▾" }
                    }
                    if menu_open {
                        div { class: "ctx-backdrop", onclick: move |_| dl_menu.set(false) }
                        div { class: "ask-menu logs-download-menu",
                            button {
                                class: "ask-menu-item",
                                onclick: on_download_visible,
                                "Visible Logs"
                            }
                            button {
                                class: "ask-menu-item",
                                onclick: on_download_all,
                                "All Logs"
                            }
                        }
                    }
                }
                button {
                    class: "btn",
                    title: "Clear logs",
                    onclick: on_clear,
                    "Clear"
                }
            }
            if let Some(err) = error_text {
                div { class: "logs-error",
                    span { "{err}" }
                    button {
                        class: "btn",
                        onclick: on_retry,
                        "Retry"
                    }
                }
            }
            div {
                class: "logs-view",
                onscroll: on_scroll,
                onmounted: on_view_mount,
                div { class: "logs-spacer", style: "height: {pad_top}px;" }
                for (li, text) in window {
                    {
                        let ms = per_line.get(&li).cloned().unwrap_or_default();
                        let active = if active_line == Some(li) { active_match } else { None };
                        let pieces = layout_line(&text, timestamps_value, &ms, active);
                        rsx! {
                            div {
                                key: "ln{li}",
                                class: "logs-line",
                                for p in pieces {
                                    span {
                                        class: if p.ts {
                                            "logs-ts"
                                        } else if p.active {
                                            "logs-hl active"
                                        } else if p.hl {
                                            "logs-hl"
                                        } else {
                                            ""
                                        },
                                        style: p.style.as_ref().map(|st| st.css(!p.hl)).unwrap_or_default(),
                                        "{p.text}"
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "logs-spacer", style: "height: {pad_bottom}px;" }
            }
        }
    }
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

    // The viewer indexes the lines with the filter's result, so both have to
    // be from the same moment.
    #[test]
    fn filter_result_follows_the_lines_at_once() {
        let mut dom = VirtualDom::new(|| {
            let mut plain = use_signal(|| lines(&["one", "two", "one"]));
            let search =
                use_memo(move || compute_search_state("one", false, false, true, &plain.read()));
            use_hook(|| {
                assert_eq!(search.read().filtered, Some(vec![0, 2]));
                plain.set(Vec::new());
                assert_eq!(search.read().filtered, Some(vec![]));
            });
            rsx! {}
        });
        dom.rebuild_in_place();
    }
}
