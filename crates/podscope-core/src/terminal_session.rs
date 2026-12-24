//! What a pod terminal shows and sends.
//!
//! A session runs `/bin/sh` in a container. Its output feeds a [`TermState`],
//! which front ends draw as rows of styled runs.

use std::time::Duration;

use futures::SinkExt;
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Status;
use kube::api::{Api, AttachParams, AttachedProcess, TerminalSize};

use crate::terminal::{Cell, Color, Screen};

/// Grid size announced to the container's TTY (also the render size).
pub const COLS: usize = 110;
pub const ROWS: usize = 28;
/// Minimum gap between UI re-renders triggered by terminal output.
pub const RENDER_INTERVAL: Duration = Duration::from_millis(100);
/// Lines scrolled per wheel notch.
const SCROLL_STEP: usize = 3;

/// Emulator state shared between the reader tasks and the drawing.
pub struct TermState {
    parser: vte::Parser,
    screen: Screen,
}

/// What to draw of a terminal at one moment.
pub struct TermView {
    pub rows: Vec<Vec<Cell>>,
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

    /// The scroll position one wheel notch away from `offset`, towards the
    /// newest output with `down`, else into the history.
    pub fn scrolled(&self, offset: usize, down: bool) -> usize {
        let sb = self.screen.scrollback_len();
        if down {
            offset.saturating_sub(SCROLL_STEP).min(sb)
        } else {
            (offset + SCROLL_STEP).min(sb)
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
        let mut rows: Vec<Vec<Cell>> = Vec::with_capacity(ROWS);
        if off == 0 {
            rows.extend(screen.visible_rows().iter().map(|r| r.to_vec()));
        } else {
            rows.extend(
                screen
                    .scrollback_rows()
                    .iter()
                    .skip(sb - off)
                    .take(ROWS)
                    .cloned(),
            );
            if rows.len() < ROWS {
                rows.extend(
                    screen
                        .visible_rows()
                        .iter()
                        .take(ROWS - rows.len())
                        .map(|r| r.to_vec()),
                );
            }
        }
        let cursor_on = off == 0 && screen.cursor_visible && !ended;
        TermView {
            rows,
            cursor: cursor_on.then_some((screen.cursor_row, screen.cursor_col)),
            offset: off,
            back_to_live,
        }
    }
}

/// Regular container names for the terminal pane's container dropdown.
pub async fn fetch_containers(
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

/// Start `/bin/sh` in a container of a pod, or in the pod's default container
/// if `container` is empty. Dropping the process ends the connection.
pub async fn open_shell(
    client: kube::Client,
    namespace: &str,
    pod: &str,
    container: String,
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
    let mut proc = api
        .exec(pod, ["/bin/sh"], &ap)
        .await
        .map_err(|e| format!("{e:#}"))?;

    // Tell the container's TTY the grid size so line wrapping matches
    // what we render.
    if let Some(mut size_tx) = proc.terminal_size() {
        let _ = size_tx
            .send(TerminalSize {
                width: COLS as u16,
                height: ROWS as u16,
            })
            .await;
    }
    Ok(proc)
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

        let offset = state.scrolled(0, false);
        assert_eq!(offset, SCROLL_STEP);
        let history = state.view(offset, false);
        assert_eq!(history.rows.len(), ROWS);
        assert_eq!(text(&history.rows[0]), "line 2");
        assert_eq!((history.cursor, history.offset), (None, SCROLL_STEP));
        // Neither direction leaves the scrollback.
        assert_eq!(state.scrolled(offset, false), 5);
        assert_eq!(state.scrolled(1, true), 0);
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
