//! What a pod terminal shows and sends.
//!
//! A session runs `/bin/sh` in a container. Its output feeds a [`TermState`],
//! which front ends draw as rows of styled runs.

use std::time::Duration;

use futures::channel::mpsc::UnboundedReceiver;
use futures::{SinkExt, StreamExt};
use k8s_openapi::api::core::v1::{Pod, PodSpec};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Status;
use kube::api::{Api, AttachParams, AttachedProcess, TerminalSize};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{timeout_at, Instant};

use crate::selection::{word_at, Place, Selection};
use crate::terminal::{Cell, Color, Screen};

/// Grid size announced to the container's TTY (also the render size), until a
/// front end says another one.
pub const COLS: usize = 110;
pub const ROWS: usize = 28;
/// Minimum gap between UI re-renders triggered by terminal output.
pub const RENDER_INTERVAL: Duration = Duration::from_millis(100);
/// Lines scrolled per wheel notch.
pub const SCROLL_STEP: isize = 3;

/// Emulator state shared between the reader tasks and the drawing.
pub struct TermState {
    parser: vte::Parser,
    screen: Screen,
}

/// What to draw of a terminal at one moment.
#[derive(Default)]
pub struct TermView {
    pub rows: Vec<Vec<Cell>>,
    /// The number of the first of these rows, counted from the first one there
    /// was.
    pub first_row: usize,
    /// Row and column of the cursor, `None` while it is hidden.
    pub cursor: Option<(usize, usize)>,
    /// Scrollback rows above the viewport (0 = following live).
    pub offset: usize,
    /// The scroll position has to go back to 0, because a program entered or
    /// left the alternate screen.
    pub back_to_live: bool,
}

impl Default for TermState {
    fn default() -> Self {
        Self {
            parser: vte::Parser::new(),
            screen: Screen::new(COLS, ROWS),
        }
    }
}

impl TermState {
    /// Take in output of the shell.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.screen, bytes);
    }

    /// The scroll position `rows` away from `offset`: into the history, or
    /// towards the newest output if it is negative.
    pub fn scrolled(&self, offset: usize, rows: isize) -> usize {
        let sb = self.screen.scrollback_len();
        offset.saturating_add_signed(rows).min(sb)
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.screen.resize(cols, rows);
    }

    /// What to send for pasted text. A program that asked for it is told where
    /// the text starts and ends, so that it does not run its lines.
    pub fn paste_bytes(&self, text: &str) -> Vec<u8> {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if !self.screen.bracketed_paste {
            return text.into_bytes();
        }
        // The text must not be able to say that it ends.
        let text = text.replace('\u{1b}', "");
        format!("\u{1b}[200~{text}\u{1b}[201~").into_bytes()
    }

    /// The marked text, by row and column. Blanks at the ends of rows are left
    /// out.
    pub fn text(&self, marked: &Selection) -> String {
        let (first, last) = marked.lines();
        let rows = (first..=last).filter_map(|number| {
            let cells = self.screen.row(number)?;
            let columns = marked.columns(number, cells.len())?;
            let text: String = cells[columns].iter().map(|cell| cell.ch).collect();
            Some(text.trim_end().to_string())
        });
        rows.collect::<Vec<_>>().join("\n")
    }

    /// What a click marks: nothing yet, the word, or the whole row.
    pub fn marked_by_click(&self, place: Place, clicks: usize) -> Selection {
        let cells = self.screen.row(place.line).unwrap_or_default();
        let chars = cells.iter().map(|cell| cell.ch).enumerate();
        match clicks {
            0 | 1 => Selection::at(place),
            2 => Selection::on(place.line, word_at(chars, cells.len(), place.column)),
            _ => Selection::on(place.line, 0..cells.len()),
        }
    }

    /// Copy what is in view, scrolled back by `scroll` rows. The cursor is
    /// hidden in the history and once the session has `ended`.
    pub fn view(&mut self, scroll: usize, ended: bool) -> TermView {
        // Alternate-screen enter/leave (vim &co): snap back to the live view.
        let mut off = scroll.min(self.screen.scrollback_len());
        let back_to_live = self.screen.screen_switched || self.screen.take_return_to_main;
        if back_to_live {
            self.screen.screen_switched = false;
            self.screen.take_return_to_main = false;
            off = 0;
        }
        let screen = &self.screen;
        let sb = screen.scrollback_len();
        let count = screen.rows;
        let mut rows: Vec<Vec<Cell>> = Vec::with_capacity(count);
        if off == 0 {
            rows.extend(screen.visible_rows().iter().map(|r| r.to_vec()));
        } else {
            rows.extend(
                screen
                    .scrollback_rows()
                    .iter()
                    .skip(sb - off)
                    .take(count)
                    .cloned(),
            );
            if rows.len() < count {
                rows.extend(
                    screen
                        .visible_rows()
                        .iter()
                        .take(count - rows.len())
                        .map(|r| r.to_vec()),
                );
            }
        }
        let cursor_on = off == 0 && screen.cursor_visible && !ended;
        TermView {
            rows,
            first_row: screen.first_row() - off,
            cursor: cursor_on.then_some((screen.cursor_row, screen.cursor_col)),
            offset: off,
            back_to_live,
        }
    }
}

/// Regular container names for the terminal pane's container dropdown, and
/// `wanted` if that is a debug container of the pod.
pub async fn fetch_containers(
    client: &kube::Client,
    namespace: &str,
    pod: &str,
    wanted: Option<&str>,
) -> Result<Vec<String>, String> {
    let api: Api<Pod> = Api::namespaced(client.clone(), namespace);
    let p = api.get(pod).await.map_err(|e| format!("{e:#}"))?;
    Ok(p.spec.map_or_else(Vec::new, |spec| shells_of(spec, wanted)))
}

fn shells_of(spec: PodSpec, wanted: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = spec.containers.into_iter().map(|c| c.name).collect();
    names.sort();
    let debugging = spec.ephemeral_containers.unwrap_or_default().into_iter();
    // The first one is the default, so these come last.
    names.extend(
        debugging
            .map(|c| c.name)
            .filter(|name| Some(name.as_str()) == wanted),
    );
    names
}

/// Start a shell in a container of a pod, or in the pod's default container
/// if `container` is empty. Dropping the process ends the connection.
pub async fn open_shell(
    client: kube::Client,
    namespace: &str,
    pod: &str,
    container: String,
    command: &[String],
) -> Result<AttachedProcess, String> {
    let ap = AttachParams {
        container: if container.is_empty() {
            None
        } else {
            Some(container)
        },
        stdin: true,
        stdout: true,
        // The API rejects tty+stderr together; with a TTY the server
        // merges stderr into stdout anyway.
        stderr: false,
        tty: true,
        ..Default::default()
    };
    let api = Api::<Pod>::namespaced(client, namespace);
    api.exec(pod, command, &ap)
        .await
        .map_err(|e| format!("{e:#}"))
}

/// What a shell gets while it runs.
#[derive(Debug, PartialEq)]
pub enum ToShell {
    Input(Vec<u8>),
    /// The columns and rows of its grid, so that lines wrap where they end here.
    Size(usize, usize),
}

/// Passes on what is typed, in the order it was typed.
pub async fn write_to_shell(
    mut queue: UnboundedReceiver<ToShell>,
    mut input: Option<impl AsyncWrite + Unpin>,
    mut size: Option<futures::channel::mpsc::Sender<TerminalSize>>,
) {
    while let Some(next) = queue.next().await {
        match next {
            ToShell::Input(bytes) => {
                let Some(writer) = &mut input else {
                    continue;
                };
                if writer.write_all(&bytes).await.is_err() {
                    return;
                }
            }
            ToShell::Size(cols, rows) => {
                if let Some(sender) = &mut size {
                    let size = TerminalSize {
                        width: cols as u16,
                        height: rows as u16,
                    };
                    let _ = sender.send(size).await;
                }
            }
        }
    }
}

/// Passes on the output of a shell until it ends. `show` draws it, at most once
/// in `pause`: the first of it and what comes after a quiet time at once, and
/// the end of a burst too.
pub async fn read_from_shell(
    output: Option<impl AsyncRead + Unpin>,
    pause: Duration,
    mut feed: impl FnMut(&[u8]),
    show: impl Fn(),
) {
    let Some(mut output) = output else {
        return;
    };
    let mut buffer = vec![0u8; 8192];
    // When to draw next, and whether there is something new to draw.
    let mut next = Instant::now();
    let mut is_waiting = false;
    loop {
        let read = output.read(&mut buffer);
        let read = match is_waiting {
            true => timeout_at(next, read).await,
            false => Ok(read.await),
        };
        match read {
            Ok(Ok(0) | Err(_)) => break,
            Ok(Ok(count)) => {
                feed(&buffer[..count]);
                is_waiting = true;
            }
            Err(_) => {}
        }
        if is_waiting && Instant::now() >= next {
            show();
            next = Instant::now() + pause;
            is_waiting = false;
        }
    }
    show();
}

/// What to say when a session ends. Without a status the connection broke.
pub fn exit_message(status: Option<&Status>) -> String {
    match status {
        Some(status) => match status.code {
            Some(0) => "Process exited (0)".to_string(),
            Some(code) => format!("Process exited with code {code}"),
            None => "Process ended".to_string(),
        },
        None => "Connection closed".to_string(),
    }
}

/// One styled run of characters within a row.
pub struct SpanView {
    pub text: String,
    pub fg: Color,
    pub bg: Color,
    /// As in [`Cell::flags`]. The colors of inverse text are already swapped.
    pub flags: u8,
}

/// Split a row into styled runs, grouping consecutive cells that share the
/// same appearance. `cursor` marks the cell to draw as a block cursor.
pub fn row_spans(cells: &[Cell], cursor: Option<usize>) -> Vec<SpanView> {
    let mut spans: Vec<SpanView> = Vec::new();
    for (i, cell) in cells.iter().enumerate() {
        let (mut fg, mut bg, mut flags) = (cell.fg, cell.bg, cell.flags);
        if Some(i) == cursor {
            // Block cursor: swap the cell's colors and force bold.
            std::mem::swap(&mut fg, &mut bg);
            flags |= 1;
        }
        match spans.last_mut() {
            Some(last) if last.fg == fg && last.bg == bg && last.flags == flags => {
                last.text.push(cell.ch);
            }
            _ => spans.push(SpanView {
                text: cell.ch.to_string(),
                fg,
                bg,
                flags,
            }),
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(row: &[Cell]) -> String {
        let row: String = row.iter().map(|c| c.ch).collect();
        row.trim_end().to_string()
    }

    #[test]
    fn view_shows_live_output_and_history() {
        let mut state = TermState::default();
        for n in 0..ROWS + 4 {
            state.feed(format!("line {n}\r\n").as_bytes());
        }
        let live = state.view(0, false);
        assert_eq!(live.rows.len(), ROWS);
        assert_eq!(text(&live.rows[0]), "line 5");
        assert_eq!(live.cursor, Some((ROWS - 1, 0)));
        assert_eq!(state.view(0, true).cursor, None);

        let offset = state.scrolled(0, SCROLL_STEP);
        assert_eq!(offset, 3);
        let history = state.view(offset, false);
        assert_eq!(history.rows.len(), ROWS);
        assert_eq!(text(&history.rows[0]), "line 2");
        assert_eq!((history.cursor, history.offset), (None, 3));
        assert_eq!((live.first_row, history.first_row), (5, 2));
        // Neither direction leaves the scrollback.
        assert_eq!(state.scrolled(offset, SCROLL_STEP), 5);
        assert_eq!(state.scrolled(1, -SCROLL_STEP), 0);
    }

    #[test]
    fn alternate_screen_goes_back_to_live_once() {
        let mut state = TermState::default();
        for _ in 0..ROWS + 4 {
            state.feed(b"x\r\n");
        }
        state.feed(b"\x1b[?1049h");
        let view = state.view(3, false);
        assert!(view.back_to_live);
        assert_eq!(view.offset, 0);
        assert!(!state.view(0, false).back_to_live);
    }

    #[test]
    fn marked_text_is_found_in_the_history_too() {
        let mut state = TermState::default();
        for n in 0..ROWS + 4 {
            state.feed(format!("line {n}\r\n").as_bytes());
        }
        let place = |line, column| Place { line, column };
        let marked = Selection {
            from: place(4, 5),
            to: place(6, 4),
        };
        // The first of these rows is above the screen.
        assert_eq!(state.view(0, false).first_row, 5);
        assert_eq!(state.text(&marked), "4\nline 5\nline");
        let click = |clicks| state.text(&state.marked_by_click(place(3, 1), clicks));
        assert_eq!((click(1), click(2)), (String::new(), "line".to_string()));
        assert_eq!(click(3), "line 3");
    }

    #[test]
    fn a_program_can_ask_to_be_told_what_is_pasted() {
        let mut state = TermState::default();
        assert_eq!(state.paste_bytes("a\r\nb\nc"), b"a\rb\rc");
        state.feed(b"\x1b[?2004h");
        assert_eq!(
            state.paste_bytes("a\n\x1b[201~b"),
            b"\x1b[200~a\r[201~b\x1b[201~"
        );
        state.feed(b"\x1b[?2004l");
        assert_eq!(state.paste_bytes("a"), b"a");
    }

    #[tokio::test]
    async fn output_is_shown_at_once_and_a_burst_only_now_and_then() {
        use std::cell::RefCell;
        let (mut shell, output) = tokio::io::duplex(64);
        let text = RefCell::new(String::new());
        let shown = &RefCell::new(Vec::new());
        let pause = Duration::from_millis(300);
        let read = read_from_shell(
            Some(output),
            pause,
            |bytes| {
                text.borrow_mut()
                    .push_str(std::str::from_utf8(bytes).unwrap())
            },
            || shown.borrow_mut().push(text.borrow().clone()),
        );
        let write = async {
            let wait_for = |count| async move {
                while shown.borrow().len() < count {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            shell.write_all(b"$").await.unwrap();
            wait_for(1).await;
            let start = Instant::now();
            for part in ["a", "b", "c"] {
                shell.write_all(part.as_bytes()).await.unwrap();
                tokio::task::yield_now().await;
            }
            wait_for(2).await;
            assert!(start.elapsed() > pause / 2);
            assert_eq!(*shown.borrow(), ["$", "$abc"]);
            shell.write_all(b"d").await.unwrap();
            drop(shell);
        };
        tokio::join!(read, write);
        assert_eq!(shown.borrow().last().unwrap(), "$abcd");
    }

    #[tokio::test]
    async fn input_and_sizes_go_out_in_order() {
        let (queue, waiting) = futures::channel::mpsc::unbounded();
        let (size, mut sizes) = futures::channel::mpsc::channel(4);
        let (mut shell, input) = tokio::io::duplex(64);
        for next in [
            ToShell::Size(80, 20),
            ToShell::Input(b"ls".to_vec()),
            ToShell::Input(b"\r".to_vec()),
        ] {
            queue.unbounded_send(next).unwrap();
        }
        drop(queue);
        write_to_shell(waiting, Some(input), Some(size)).await;
        let mut typed = String::new();
        shell.read_to_string(&mut typed).await.unwrap();
        assert_eq!(typed, "ls\r");
        let size = sizes.next().await.unwrap();
        assert_eq!((size.width, size.height), (80, 20));
    }

    #[test]
    fn row_is_split_by_look_and_at_the_cursor() {
        let mut state = TermState::default();
        state.feed(b"ab\x1b[31mcd");
        let row = &state.view(0, false).rows[0][..5];
        let texts = |cursor| -> Vec<String> {
            row_spans(row, cursor).into_iter().map(|s| s.text).collect()
        };
        assert_eq!(texts(None), ["ab", "cd", " "]);
        assert_eq!(texts(Some(0)), ["a", "b", "cd", " "]);
        let cursor = &row_spans(row, Some(0))[0];
        assert!(cursor.fg == row[0].bg && cursor.bg == row[0].fg && cursor.flags == 1);
    }

    #[test]
    fn a_wanted_debug_container_comes_after_the_others() {
        let spec = || -> PodSpec {
            let spec = serde_json::json!({
                "containers": [{"name": "web"}, {"name": "side"}],
                "ephemeralContainers": [{"name": "debug-a"}, {"name": "debug-b"}]
            });
            serde_json::from_value(spec).unwrap()
        };
        assert_eq!(shells_of(spec(), None), ["side", "web"]);
        assert_eq!(shells_of(spec(), Some("web")), ["side", "web"]);
        assert_eq!(
            shells_of(spec(), Some("debug-b")),
            ["side", "web", "debug-b"]
        );
    }

    #[test]
    fn exit_message_names_the_code() {
        let status = |code| Status {
            code,
            ..Default::default()
        };
        assert_eq!(exit_message(Some(&status(Some(0)))), "Process exited (0)");
        assert_eq!(
            exit_message(Some(&status(Some(137)))),
            "Process exited with code 137"
        );
        assert_eq!(exit_message(Some(&status(None))), "Process ended");
        assert_eq!(exit_message(None), "Connection closed");
    }
}
