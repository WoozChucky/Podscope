//! A small Rust-side VT100/xterm-compatible terminal emulator.
//!
//! `Screen` is the display model: a grid of styled cells with a cursor, SGR
//! state, scroll regions and an alternate screen buffer. It implements
//! `vte::Perform`, so output bytes read from `kubectl exec`'s stdout/stderr
//! streams are fed through a `vte::Parser` and land in the grid. The UI
//! renders the grid (see `ui::pod_terminal`) and turns keyboard events into
//! terminal bytes with [`key_bytes`].
//!
//! Scope is deliberately limited to what interactive shells and common CLI
//! tools emit: printable text, CUP/HVP, ED/EL, SGR (16/256/truecolor),
//! cursor save/restore, erase-in-line/-display modes, insert/delete lines,
//! scroll regions, tab stops, the alternate screen buffer (`?1049h/l`) and
//! a scrollback buffer for the main screen.

use std::collections::VecDeque;

/// Default grid size.
pub const DEFAULT_COLS: usize = 120;
pub const DEFAULT_ROWS: usize = 30;
/// Lines kept in the main screen's scrollback buffer.
pub const SCROLLBACK: usize = 1000;

#[derive(Clone, Debug, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// 24-bit color.
    const fn true24(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// The bright one of an ANSI color, for bold text. Other colors stay as
    /// they are, as in xterm.
    fn bright(self) -> Self {
        let base = (0..8).find(|index| Self::ansi(*index) == self);
        base.map_or(self, |index| Self::ansi(index + 8))
    }

    /// The 16 ANSI colors, using the standard bright palette for 8..=15. All
    /// but black can be read on the background of the terminal.
    fn ansi(idx: u8) -> Self {
        const PALETTE: [Color; 16] = [
            Color::rgb(0x00, 0x00, 0x00), // black
            Color::rgb(0xd1, 0x3c, 0x3c), // red
            Color::rgb(0x00, 0xaa, 0x00), // green
            Color::rgb(0xaa, 0x55, 0x00), // yellow (brown on classic VGA)
            Color::rgb(0x33, 0x77, 0xdd), // blue
            Color::rgb(0xbb, 0x3f, 0xbb), // magenta
            Color::rgb(0x00, 0xaa, 0xaa), // cyan
            Color::rgb(0xaa, 0xaa, 0xaa), // white (light gray)
            Color::rgb(0x77, 0x77, 0x77), // bright black (gray)
            Color::rgb(0xff, 0x55, 0x55), // bright red
            Color::rgb(0x55, 0xff, 0x55), // bright green
            Color::rgb(0xff, 0xff, 0x55), // bright yellow
            Color::rgb(0x55, 0x88, 0xff), // bright blue
            Color::rgb(0xff, 0x55, 0xff), // bright magenta
            Color::rgb(0x55, 0xff, 0xff), // bright cyan
            Color::rgb(0xff, 0xff, 0xff), // bright white
        ];
        PALETTE[(idx & 0x0f) as usize]
    }

    /// xterm's 256-color palette: 0..=15 are the ANSI colors, 16..=231 are a
    /// 6x6x6 color cube, 232..=255 are a 24-step grayscale ramp.
    fn palette256(idx: u8) -> Self {
        match idx {
            0..=15 => Self::ansi(idx),
            16..=231 => {
                let n = idx - 16;
                let r = [0, 95, 135, 175, 215, 255][(n / 36) as usize];
                let g = [0, 95, 135, 175, 215, 255][(n / 6 % 6) as usize];
                let b = [0, 95, 135, 175, 215, 255][(n % 6) as usize];
                Self::rgb(r, g, b)
            }
            _ => {
                let v = 8 + 10 * (idx - 232);
                Self::rgb(v, v, v)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    /// bit 0: bold/bright, bit 1: underline, bit 2: inverse
    pub flags: u8,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: Color::rgb(0xaa, 0xac, 0xae),
            bg: Color::rgb(0x18, 0x1a, 0x1c),
            flags: 0,
        }
    }
}

/// Which buffer the cursor currently lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferKind {
    Main,
    Alt,
}

#[derive(Debug, Clone, Copy)]
struct SavedCursor {
    row: usize,
    col: usize,
    buffer: BufferKind,
}

/// The emulator display state.
pub struct Screen {
    pub cols: usize,
    pub rows: usize,
    main: Vec<Cell>,
    alt: Vec<Cell>,
    pub buffer: BufferKind,
    tab_stops: Vec<bool>,
    /// Cursor position in the *active* buffer.
    pub cursor_row: usize,
    pub cursor_col: usize,
    saved_cursor: Option<SavedCursor>,
    // SGR state
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub underline: bool,
    pub inverse: bool,
    // Scroll region (1-based inclusive, converted on use)
    top: usize,
    bottom: usize,
    // Erase/display modes
    pub origin_mode: bool,
    pub autowrap: bool,
    pub cursor_visible: bool,
    /// Set to true when the alternate screen is entered/left, so the UI can
    /// scroll the view to the bottom (like real terminals do).
    pub screen_switched: bool,
    /// Set by the alternate-screen exit sequence; the UI drains it to restore
    /// the main screen's scroll position.
    pub take_return_to_main: bool,
    /// The program wants to be told what is pasted and what is typed.
    pub bracketed_paste: bool,
    scrollback: VecDeque<Vec<Cell>>,
    /// Rows that ever went into the scrollback, also those it dropped since.
    scrolled_off: usize,
    pending_cr: bool,
}

impl Screen {
    pub fn new(cols: usize, rows: usize) -> Self {
        let mut s = Self {
            cols: cols.max(1),
            rows: rows.max(1),
            main: vec![Cell::default(); cols * rows],
            alt: vec![Cell::default(); cols * rows],
            buffer: BufferKind::Main,
            tab_stops: vec![false; cols],
            cursor_row: 0,
            cursor_col: 0,
            saved_cursor: None,
            fg: Color::rgb(0xaa, 0xac, 0xae),
            bg: Color::rgb(0x18, 0x1a, 0x1c),
            bold: false,
            underline: false,
            inverse: false,
            top: 0,
            bottom: rows,
            origin_mode: false,
            autowrap: true,
            cursor_visible: true,
            screen_switched: false,
            take_return_to_main: false,
            bracketed_paste: false,
            scrollback: VecDeque::with_capacity(SCROLLBACK),
            scrolled_off: 0,
            pending_cr: false,
        };
        s.rebuild_tab_stops();
        s
    }

    fn buf(&mut self) -> &mut Vec<Cell> {
        if self.buffer == BufferKind::Alt {
            &mut self.alt
        } else {
            &mut self.main
        }
    }

    fn buf_ref(&self) -> &Vec<Cell> {
        if self.buffer == BufferKind::Alt {
            &self.alt
        } else {
            &self.main
        }
    }

    /// Rows of scrollback currently stored for the main screen.
    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    /// Rows of scrollback currently stored for the main screen, oldest
    /// first. Each row has as many cells as the screen had then.
    pub fn scrollback_rows(&self) -> &VecDeque<Vec<Cell>> {
        &self.scrollback
    }

    /// The number of the row at the top of the screen, counted from the first
    /// one there was.
    pub fn first_row(&self) -> usize {
        self.scrolled_off
    }

    /// The row with this number, if it is still there.
    pub fn row(&self, number: usize) -> Option<&[Cell]> {
        match number.checked_sub(self.scrolled_off) {
            Some(row) => self.visible_rows().get(row).copied(),
            None => {
                let back = self.scrolled_off - number;
                let place = self.scrollback.len().checked_sub(back)?;
                self.scrollback.get(place).map(Vec::as_slice)
            }
        }
    }

    fn push_scrollback(&mut self, row: Vec<Cell>) {
        self.scrollback.push_back(row);
        self.scrolled_off += 1;
        if self.scrollback.len() > SCROLLBACK {
            self.scrollback.pop_front();
        }
    }

    /// Rows of the active buffer, top to bottom; each row has exactly `cols`
    /// cells.
    pub fn visible_rows(&self) -> Vec<&[Cell]> {
        let buf = self.buf_ref();
        (0..self.rows)
            .map(|r| &buf[r * self.cols..(r + 1) * self.cols])
            .collect()
    }

    fn rebuild_tab_stops(&mut self) {
        self.tab_stops = vec![false; self.cols];
        for c in (0..self.cols).step_by(8) {
            self.tab_stops[c] = true;
        }
    }

    fn clamp_cursor(&mut self) {
        let base = if self.origin_mode { self.top } else { 0 };
        self.cursor_row = self.cursor_row.clamp(base, (self.bottom - 1).max(base));
        self.cursor_col = self.cursor_col.min(self.cols - 1);
    }

    fn set_cursor(&mut self, row: usize, col: usize) {
        self.cursor_row = row;
        self.cursor_col = col;
        self.pending_cr = false;
        self.clamp_cursor();
    }

    fn cell_at(&mut self, row: usize, col: usize) -> &mut Cell {
        let idx = row * self.cols + col.min(self.cols - 1);
        &mut self.buf()[idx]
    }

    fn scroll_up_region(&mut self, n: usize) {
        let n = n.min(self.bottom - self.top);
        if self.buffer == BufferKind::Alt || self.top != 0 {
            // Inside the scroll region: move rows up, blank the bottom.
            let cols = self.cols;
            let (top, bottom) = (self.top, self.bottom);
            let blank = Cell::default();
            let buf = self.buf();
            for r in top..bottom - n {
                let src = (r + n) * cols;
                let dst = r * cols;
                buf.copy_within(src..src + cols, dst);
            }
            let start = (bottom - n) * cols;
            for c in buf[start..start + n * cols].iter_mut() {
                *c = blank;
            }
            return;
        }
        // Full-screen scroll on the main buffer: push the top line into the
        // scrollback.
        for _ in 0..n {
            let cols = self.cols;
            let line: Vec<Cell> = self.main.iter().take(cols).copied().collect();
            self.push_scrollback(line);
            self.main.drain(..cols);
            // Regrow to the full grid (resize truncates when given a
            // smaller length, so pass rows*cols, not cols).
            self.main.resize(self.rows * self.cols, Cell::default());
        }
    }

    fn scroll_down_region(&mut self, n: usize) {
        let n = n.min(self.bottom - self.top);
        if self.buffer == BufferKind::Alt || self.top != 0 {
            let cols = self.cols;
            let (top, bottom) = (self.top, self.bottom);
            let blank = Cell::default();
            let buf = self.buf();
            for r in (top + n..bottom).rev() {
                let src = (r - n) * cols;
                let dst = r * cols;
                buf.copy_within(src..src + cols, dst);
            }
            let start = top * cols;
            for c in buf[start..start + n * cols].iter_mut() {
                *c = blank;
            }
            return;
        }
        let cols = self.cols;
        for _ in 0..n {
            self.main.splice(0..0, vec![Cell::default(); cols]);
            self.main.drain(self.main.len() - cols..);
        }
    }

    fn newline(&mut self) {
        if self.pending_cr {
            self.pending_cr = false;
        }
        if self.cursor_row + 1 < self.bottom {
            self.cursor_row += 1;
        } else {
            self.scroll_up_region(1);
        }
    }

    fn reverse_linefeed(&mut self) {
        if self.cursor_row > self.top {
            self.cursor_row -= 1;
        } else {
            self.scroll_down_region(1);
        }
    }

    fn tab_forward(&mut self) {
        for c in (self.cursor_col + 1)..self.cols {
            if self.tab_stops[c] {
                self.cursor_col = c;
                self.pending_cr = false;
                return;
            }
        }
        self.cursor_col = self.cols - 1;
        self.pending_cr = false;
    }

    fn tab_backward(&mut self) {
        for c in (0..self.cursor_col).rev() {
            if self.tab_stops[c] {
                self.cursor_col = c;
                self.pending_cr = false;
                return;
            }
        }
        self.cursor_col = 0;
        self.pending_cr = false;
    }

    /// Apply a resize. Rows are cut off or filled up at the right, as in xterm;
    /// a program that hears of its new size draws its rows again.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(2);
        let rows = rows.max(2);
        if cols == self.cols && rows == self.rows {
            return;
        }
        // The rows above the cursor make room, so that the cursor stays in view.
        let (main_row, alt_row) = match (self.buffer, self.saved_cursor) {
            (BufferKind::Main, _) => (self.cursor_row, 0),
            (BufferKind::Alt, saved) => (saved.map_or(0, |saved| saved.row), self.cursor_row),
        };
        let main_above = (main_row + 1).saturating_sub(rows);
        let alt_above = (alt_row + 1).saturating_sub(rows);
        for row in 0..main_above {
            let row = self.main[row * self.cols..(row + 1) * self.cols].to_vec();
            self.push_scrollback(row);
        }
        self.main = resized(&self.main, self.cols, main_above, cols, rows);
        self.alt = resized(&self.alt, self.cols, alt_above, cols, rows);
        let above = |buffer| match buffer {
            BufferKind::Main => main_above,
            BufferKind::Alt => alt_above,
        };
        self.cursor_row = (self.cursor_row - above(self.buffer)).min(rows - 1);
        self.cursor_col = self.cursor_col.min(cols - 1);
        if let Some(saved) = self.saved_cursor.as_mut() {
            saved.row = saved.row.saturating_sub(above(saved.buffer)).min(rows - 1);
            saved.col = saved.col.min(cols - 1);
        }
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bottom = rows;
        self.rebuild_tab_stops();
        self.screen_switched = true;
    }
}

/// The rows of `cells` from `above` on, in a grid of another size.
fn resized(cells: &[Cell], old_cols: usize, above: usize, cols: usize, rows: usize) -> Vec<Cell> {
    let mut grid = Vec::with_capacity(cols * rows);
    for row in cells.chunks(old_cols).skip(above).take(rows) {
        grid.extend(row.iter().take(cols));
        grid.resize(grid.len() + cols.saturating_sub(old_cols), Cell::default());
    }
    grid.resize(cols * rows, Cell::default());
    grid
}

impl Default for Screen {
    fn default() -> Self {
        Self::new(DEFAULT_COLS, DEFAULT_ROWS)
    }
}

impl vte::Perform for Screen {
    fn print(&mut self, c: char) {
        match c {
            '\u{8}' => {
                // backspace
                self.cursor_col = self.cursor_col.saturating_sub(1);
                self.pending_cr = false;
            }
            '\t' => self.tab_forward(),
            '\n' | '\u{b}' | '\u{c}' => self.newline(),
            '\r' => {
                self.cursor_col = 0;
                self.pending_cr = false;
            }
            _ => {
                let mut fg = self.fg;
                let mut bg = self.bg;
                let mut flags = 0u8;
                if self.bold {
                    fg = fg.bright();
                    flags |= 1;
                }
                if self.underline {
                    flags |= 2;
                }
                if self.inverse {
                    std::mem::swap(&mut fg, &mut bg);
                    flags |= 4;
                }
                if self.cursor_col >= self.cols {
                    if self.autowrap {
                        self.cursor_col = 0;
                        self.newline();
                    } else {
                        self.cursor_col = self.cols - 1;
                        self.pending_cr = true;
                    }
                }
                if self.pending_cr {
                    // A further printable after a deferred CR overwrites the
                    // last column (xterm behavior).
                    self.pending_cr = false;
                }
                let cell = self.cell_at(self.cursor_row, self.cursor_col);
                cell.ch = c;
                cell.fg = fg;
                cell.bg = bg;
                cell.flags = flags;
                self.cursor_col += 1;
            }
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\r' => {
                self.cursor_col = 0;
                self.pending_cr = false;
            }
            b'\n' => self.newline(),
            0x08 => {
                self.cursor_col = self.cursor_col.saturating_sub(1);
                self.pending_cr = false;
            }
            b'\t' => self.tab_forward(),
            _ => {}
        }
    }

    fn hook(&mut self, _params: &vte::Params, _intermediates: &[u8], _ignore: bool, _action: char) {
    }
    fn put(&mut self, _byte: u8) {}
    fn unhook(&mut self) {}
    fn osc_dispatch(&mut self, _params: &[&[u8]], _bell_terminated: bool) {
        // Window titles, hyperlinks etc. are not rendered.
    }
    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if ignore {
            return;
        }
        // CSI final bytes are ASCII; match them as bytes below.
        let action = action as u8;
        let mut it = params.iter();
        let p1 = it.next().and_then(|s| s.first()).copied().unwrap_or(0) as usize;
        let p2 = it.next().and_then(|s| s.first()).copied().unwrap_or(0) as usize;

        match action {
            b'A' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.cursor_row = self.cursor_row.saturating_sub(n);
                self.pending_cr = false;
            }
            b'B' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.cursor_row = (self.cursor_row + n).min(self.rows - 1);
                self.pending_cr = false;
            }
            b'C' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.cursor_col = (self.cursor_col + n).min(self.cols - 1);
                self.pending_cr = false;
            }
            b'D' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.cursor_col = self.cursor_col.saturating_sub(n);
                self.pending_cr = false;
            }
            b'E' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.cursor_row = (self.cursor_row + n).min(self.rows - 1);
                self.cursor_col = 0;
                self.pending_cr = false;
            }
            b'F' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.cursor_row = self.cursor_row.saturating_sub(n);
                self.cursor_col = 0;
                self.pending_cr = false;
            }
            b'G' | b'`' => {
                let col = if p1 == 0 { 1 } else { p1 };
                self.cursor_col = (col - 1).min(self.cols - 1);
                self.pending_cr = false;
            }
            b'd' => {
                let row = if p1 == 0 { 1 } else { p1 };
                let base = if self.origin_mode { self.top } else { 0 };
                self.cursor_row = (base + row - 1).min(self.bottom - 1);
                self.pending_cr = false;
            }
            b'H' | b'f' => {
                let row = if p1 == 0 { 1 } else { p1 };
                let col = if p2 == 0 { 1 } else { p2 };
                let base = if self.origin_mode { self.top } else { 0 };
                self.cursor_row = (base + row - 1).min(self.bottom - 1);
                self.cursor_col = (col - 1).min(self.cols - 1);
                self.pending_cr = false;
            }
            b'J' => self.erase_display(p1),
            b'K' => self.erase_line(p1),
            b'L' => {
                let n = if p1 == 0 { 1 } else { p1 };
                for _ in 0..n {
                    self.insert_lines(1);
                }
            }
            b'M' => self.delete_lines(p1.max(1)),
            b'P' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.delete_chars(n);
            }
            b'@' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.insert_chars(n);
            }
            b'S' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.scroll_up_region(n);
            }
            b'T' => {
                let n = if p1 == 0 { 1 } else { p1 };
                self.scroll_down_region(n);
            }
            b'X' => {
                self.erase_chars(p1);
            }
            b'Z' => {
                // CBT: cursor backward tab.
                let n = if p1 == 0 { 1 } else { p1 };
                for _ in 0..n {
                    self.tab_backward();
                }
            }
            b'g' => {
                if p1 == 3 {
                    self.tab_stops = vec![false; self.cols];
                } else {
                    // Treat any other value as clearing the stop at this column.
                    let col = if p1 == 0 { 1 } else { p1 } - 1;
                    if col < self.cols {
                        self.tab_stops[col] = false;
                    }
                }
            }
            b'r' => {
                let top = if p1 == 0 { 1 } else { p1 };
                let bottom = if p2 == 0 { self.rows } else { p2 };
                if top < bottom && bottom <= self.rows {
                    self.top = top - 1;
                    self.bottom = bottom;
                    self.set_cursor(if self.origin_mode { self.top } else { 0 }, 0);
                }
            }
            b's' => {
                // Save cursor (xterm without ?... prefix does not move it;
                // DECSC does not either — only our own ESC 7 does).
                self.save_cursor();
            }
            b'u' => self.restore_cursor(),
            b'm' => self.sgr(params),
            b'h' | b'l' => {
                // SM/RM. Only the DEC private modes (`CSI ?...h/l`) are
                // implemented; plain mode set/reset is ignored.
                if intermediates.first() == Some(&b'?') {
                    let set = action == b'h';
                    match p1 {
                        25 => self.cursor_visible = set, // DECTCTLE
                        7 => self.autowrap = set,        // DECAWM
                        6 => self.origin_mode = set,     // DECOM
                        47 | 1047 | 1049 => self.set_alt_buffer(set),
                        2004 => self.bracketed_paste = set,
                        _ => {}
                    }
                }
            }
            // `CSI c` asks what terminal this is. No answer is fine.
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, byte: u8) {
        match byte {
            b'D' => self.newline(), // IND
            b'E' => {
                self.cursor_col = 0;
                self.newline();
            } // NEL
            b'M' => self.reverse_linefeed(), // RI
            b'7' => self.save_cursor(), // DECSC
            b'8' => self.restore_cursor(), // DECRC
            b'c' => {
                // RIS. The numbers of the rows go on.
                let scrolled_off = self.scrolled_off;
                *self = Screen::new(self.cols, self.rows);
                self.scrolled_off = scrolled_off;
            }
            _ => {}
        }
    }
}

impl Screen {
    fn save_cursor(&mut self) {
        self.saved_cursor = Some(SavedCursor {
            row: self.cursor_row,
            col: self.cursor_col,
            buffer: self.buffer,
        });
    }

    fn restore_cursor(&mut self) {
        if let Some(sc) = self.saved_cursor {
            self.buffer = sc.buffer;
            self.set_cursor(sc.row, sc.col);
        }
    }

    /// Enter (`?1049h` & co) or leave the alternate screen buffer. Full-screen
    /// apps (vim, less) draw here so the shell's scrollback survives.
    fn set_alt_buffer(&mut self, enter: bool) {
        self.top = 0;
        self.bottom = self.rows;
        if enter {
            if self.buffer != BufferKind::Alt {
                self.save_cursor();
                let blank = Cell::default();
                for c in self.alt.iter_mut() {
                    *c = blank;
                }
                self.buffer = BufferKind::Alt;
                self.set_cursor(0, 0);
                self.screen_switched = true;
            }
        } else if self.buffer == BufferKind::Alt {
            self.buffer = BufferKind::Main;
            self.restore_cursor();
            self.take_return_to_main = true;
            self.screen_switched = true;
        }
    }

    fn erase_display(&mut self, mode: usize) {
        let blank = Cell {
            ch: ' ',
            fg: self.fg,
            bg: self.bg,
            flags: 0,
        };
        match mode {
            0 => {
                // cursor to end of screen
                for c in self.cursor_col..self.cols {
                    *self.cell_at(self.cursor_row, c) = blank;
                }
                for r in (self.cursor_row + 1)..self.rows {
                    for c in 0..self.cols {
                        *self.cell_at(r, c) = blank;
                    }
                }
            }
            1 => {
                // start of screen to cursor
                for r in 0..self.cursor_row {
                    for c in 0..self.cols {
                        *self.cell_at(r, c) = blank;
                    }
                }
                for c in 0..=self.cursor_col.min(self.cols - 1) {
                    *self.cell_at(self.cursor_row, c) = blank;
                }
            }
            2 | 3 => {
                // whole screen (mode 3 also clears scrollback)
                for r in 0..self.rows {
                    for c in 0..self.cols {
                        *self.cell_at(r, c) = blank;
                    }
                }
                if mode == 3 {
                    self.scrollback.clear();
                }
            }
            _ => {}
        }
    }

    fn erase_line(&mut self, mode: usize) {
        let blank = Cell {
            ch: ' ',
            fg: self.fg,
            bg: self.bg,
            flags: 0,
        };
        match mode {
            0 => {
                for c in self.cursor_col..self.cols {
                    *self.cell_at(self.cursor_row, c) = blank;
                }
            }
            1 => {
                for c in 0..=self.cursor_col.min(self.cols - 1) {
                    *self.cell_at(self.cursor_row, c) = blank;
                }
            }
            2 => {
                for c in 0..self.cols {
                    *self.cell_at(self.cursor_row, c) = blank;
                }
            }
            _ => {}
        }
    }

    fn erase_chars(&mut self, n: usize) {
        let n = n.max(1);
        let blank = Cell {
            ch: ' ',
            fg: self.fg,
            bg: self.bg,
            flags: 0,
        };
        for c in self.cursor_col..(self.cursor_col + n).min(self.cols) {
            *self.cell_at(self.cursor_row, c) = blank;
        }
    }

    fn insert_lines(&mut self, n: usize) {
        if self.cursor_row < self.top || self.cursor_row >= self.bottom {
            return;
        }
        let n = n.min(self.bottom - self.cursor_row);
        let cols = self.cols;
        let row_start = self.cursor_row * cols;
        let region_end = self.bottom * cols;
        let blank = Cell::default();
        let buf = self.buf();
        buf.copy_within(row_start..region_end - n * cols, row_start + n * cols);
        for c in buf[row_start..row_start + n * cols].iter_mut() {
            *c = blank;
        }
    }

    fn delete_lines(&mut self, n: usize) {
        if self.cursor_row < self.top || self.cursor_row >= self.bottom {
            return;
        }
        let n = n.min(self.bottom - self.cursor_row);
        let cols = self.cols;
        let row_start = self.cursor_row * cols;
        let region_end = self.bottom * cols;
        let buf = self.buf();
        buf.copy_within(row_start + n * cols..region_end, row_start);
        buf[region_end - n * cols..region_end].fill(Cell::default());
    }

    fn insert_chars(&mut self, n: usize) {
        if self.cursor_row >= self.bottom {
            return;
        }
        let n = n.min(self.cols - self.cursor_col);
        let cols = self.cols;
        let start = self.cursor_row * cols + self.cursor_col;
        let end = (self.cursor_row + 1) * cols;
        let blank = Cell::default();
        let buf = self.buf();
        buf.copy_within(start..end - n, start + n);
        for c in buf[start..start + n].iter_mut() {
            *c = blank;
        }
    }

    fn delete_chars(&mut self, n: usize) {
        if self.cursor_row >= self.bottom {
            return;
        }
        let n = n.max(1);
        let cols = self.cols;
        let start = self.cursor_row * cols + self.cursor_col;
        let end = (self.cursor_row + 1) * cols;
        let n_eff = n.min(end - start);
        if n_eff > 0 {
            let blank = Cell::default();
            let buf = self.buf();
            buf.copy_within(start + n_eff..end, start);
            for c in buf[(end - n_eff)..end].iter_mut() {
                *c = blank;
            }
        }
    }

    fn sgr(&mut self, params: &vte::Params) {
        // Flatten all params/subparams into one list; SGR codes are `;`-separated
        // (each a separate iter item) but some sequences use `:` subparams, and
        // flattening handles both uniformly.
        let mut codes: Vec<u16> = Vec::new();
        for sub in params.iter() {
            codes.extend_from_slice(sub);
        }
        // `CSI m` with no parameters is `CSI 0 m` (reset).
        if codes.is_empty() {
            codes.push(0);
        }
        let mut i = 0;
        while i < codes.len() {
            let v = codes[i];
            match v {
                0 => {
                    self.fg = Color::rgb(0xaa, 0xac, 0xae);
                    self.bg = Color::rgb(0x18, 0x1a, 0x1c);
                    self.bold = false;
                    self.underline = false;
                    self.inverse = false;
                }
                1 => self.bold = true,
                4 => self.underline = true,
                7 => self.inverse = true,
                22 => self.bold = false,
                24 => self.underline = false,
                27 => self.inverse = false,
                30..=37 => self.fg = Color::ansi((v - 30) as u8),
                38 | 48 => {
                    // Extended color: 5;n (256) or 2;r;g;b (truecolor), where the
                    // mode and components are the following `;`-separated codes.
                    let fg = v == 38;
                    if i + 1 < codes.len() {
                        match codes[i + 1] {
                            5 => {
                                if let Some(&idx) = codes.get(i + 2) {
                                    let c = Color::palette256(idx as u8);
                                    if fg {
                                        self.fg = c;
                                    } else {
                                        self.bg = c;
                                    }
                                    i += 2;
                                }
                            }
                            2 => {
                                if let (Some(&r), Some(&g), Some(&b)) =
                                    (codes.get(i + 2), codes.get(i + 3), codes.get(i + 4))
                                {
                                    let c = Color::true24(r as u8, g as u8, b as u8);
                                    if fg {
                                        self.fg = c;
                                    } else {
                                        self.bg = c;
                                    }
                                    i += 4;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                39 => self.fg = Color::rgb(0xaa, 0xac, 0xae),
                40..=47 => self.bg = Color::ansi((v - 40) as u8),
                49 => self.bg = Color::rgb(0x18, 0x1a, 0x1c),
                90..=97 => self.fg = Color::ansi((v - 90 + 8) as u8),
                100..=107 => self.bg = Color::ansi((v - 100 + 8) as u8),
                _ => {}
            }
            i += 1;
        }
    }
}

/// Map a Dioxus keyboard event to the bytes to write to the exec stream.
///
/// Returns `None` for keys that should not be sent (or should reach the
/// browser). Printable characters come through as UTF-8; control keys use the
/// conventional xterm escape sequences.
pub fn key_bytes(
    key: &keyboard_types::Key,
    ctrl: bool,
    alt: bool,
    _shift: bool,
) -> Option<Vec<u8>> {
    use keyboard_types::Key;

    // Ctrl combinations: C0/0x1b-prefixed codes, like xterm's ctrl() mode.
    if ctrl {
        let code = match key {
            Key::Character(c) if c.len() == 1 => {
                let ch = c.chars().next().unwrap();
                match ch {
                    'a'..='z' => Some((ch as u32 - 'a' as u32 + 1) as u8),
                    'A'..='Z' => Some((ch as u32 - 'A' as u32 + 1) as u8),
                    // The digits as in xterm.
                    '0' | '1' | '9' => Some(ch as u8),
                    '2' => Some(0),
                    '3'..='7' => Some(ch as u8 - b'3' + 27),
                    '8' => Some(0x7f),
                    '[' => Some(27),
                    '\\' => Some(28),
                    ']' => Some(29),
                    '^' => Some(30),
                    '_' => Some(31),
                    ' ' => Some(0), // Ctrl-Space == NUL
                    _ => None,
                }
            }
            Key::Enter => Some(b'\r'),
            Key::Backspace => Some(0x7f),
            _ => None,
        };
        if let Some(b) = code {
            return Some(vec![b]);
        }
        return None;
    }

    let mut out = Vec::new();
    if alt {
        out.push(0x1b);
    }
    match key {
        Key::Character(c) => {
            for ch in c.chars() {
                out.extend(ch.encode_utf8(&mut [0; 4]).as_bytes());
            }
            Some(out)
        }
        Key::Enter => {
            out.push(b'\r');
            Some(out)
        }
        Key::Backspace => {
            out.push(0x7f);
            Some(out)
        }
        Key::Tab => {
            out.push(b'\t');
            Some(out)
        }
        Key::Escape => {
            out.push(0x1b);
            Some(out)
        }
        Key::ArrowUp => {
            out.extend_from_slice(b"\x1b[A");
            Some(out)
        }
        Key::ArrowDown => {
            out.extend_from_slice(b"\x1b[B");
            Some(out)
        }
        Key::ArrowRight => {
            out.extend_from_slice(b"\x1b[C");
            Some(out)
        }
        Key::ArrowLeft => {
            out.extend_from_slice(b"\x1b[D");
            Some(out)
        }
        Key::Delete => {
            out.extend_from_slice(b"\x1b[3~");
            Some(out)
        }
        Key::Home => {
            out.extend_from_slice(b"\x1b[H");
            Some(out)
        }
        Key::End => {
            out.extend_from_slice(b"\x1b[F");
            Some(out)
        }
        Key::PageUp => {
            out.extend_from_slice(b"\x1b[5~");
            Some(out)
        }
        Key::PageDown => {
            out.extend_from_slice(b"\x1b[6~");
            Some(out)
        }
        Key::Insert => {
            out.extend_from_slice(b"\x1b[2~");
            Some(out)
        }
        // F1-F4 send SS3 sequences, like xterm.
        Key::F1 => {
            out.extend_from_slice(b"\x1bOP");
            Some(out)
        }
        Key::F2 => {
            out.extend_from_slice(b"\x1bOQ");
            Some(out)
        }
        Key::F3 => {
            out.extend_from_slice(b"\x1bOR");
            Some(out)
        }
        Key::F4 => {
            out.extend_from_slice(b"\x1bOS");
            Some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen_after(input: &str) -> Vec<String> {
        let mut screen = Screen::new(10, 4);
        vte::Parser::new().advance(&mut screen, input.as_bytes());
        let text = |row: &[Cell]| row.iter().map(|cell| cell.ch).collect::<String>();
        let rows = screen.visible_rows();
        rows.iter().map(|row| text(row).trim_end().into()).collect()
    }

    fn color_after(codes: &str) -> Color {
        let mut screen = Screen::new(10, 4);
        let input = format!("\x1b[{codes}mx");
        vte::Parser::new().advance(&mut screen, input.as_bytes());
        screen.visible_rows()[0][0].fg
    }

    #[test]
    fn bold_text_has_the_bright_color() {
        for color in 0..8 {
            let bright = color_after(&format!("{}", 90 + color));
            assert_eq!(color_after(&format!("1;{}", 30 + color)), bright);
        }
        // Colors that a program mixed itself stay as they are.
        let mixed = Color::rgb(10, 20, 30);
        assert_eq!(color_after("1;38;2;10;20;30"), mixed);
        assert_eq!(color_after("1;38;5;17"), color_after("38;5;17"));
    }

    #[test]
    fn every_color_but_black_can_be_read() {
        let brightness = |color: Color| {
            let part = |value: u8| {
                let value = f64::from(value) / 255.0;
                match value <= 0.03928 {
                    true => value / 12.92,
                    false => ((value + 0.055) / 1.055).powf(2.4),
                }
            };
            0.2126 * part(color.r) + 0.7152 * part(color.g) + 0.0722 * part(color.b)
        };
        let background = brightness(Cell::default().bg) + 0.05;
        for code in (31..=37).chain(91..=97) {
            let contrast = (brightness(color_after(&code.to_string())) + 0.05) / background;
            assert!(
                contrast >= 3.0,
                "color {code} has a contrast of {contrast:.1}"
            );
        }
    }

    #[test]
    fn deleting_lines_moves_the_rest_up() {
        let text = "one\r\ntwo\r\nthree\r\nfour";
        assert_eq!(
            screen_after(&format!("{text}\x1b[2;1H\x1b[M")),
            ["one", "three", "four", ""]
        );
        // Lines below the scroll region stay where they are.
        assert_eq!(
            screen_after(&format!("{text}\x1b[1;3r\x1b[1;1H\x1b[2M")),
            ["three", "", "", "four"]
        );
    }

    #[test]
    fn a_new_size_keeps_the_rows_and_the_cursor_in_view() {
        let mut screen = Screen::new(6, 4);
        let mut parser = vte::Parser::new();
        parser.advance(&mut screen, b"one\r\ntwo\r\nthree\r\nfo");
        let text = |cells: &[Cell]| -> String {
            let text: String = cells.iter().map(|cell| cell.ch).collect();
            text.trim_end().into()
        };
        let rows = |screen: &Screen| -> Vec<String> {
            screen.visible_rows().into_iter().map(text).collect()
        };
        screen.resize(4, 2);
        assert_eq!(rows(&screen), ["thre", "fo"]);
        assert_eq!((screen.cursor_row, screen.cursor_col), (1, 2));
        assert_eq!((screen.scrollback_len(), screen.first_row()), (2, 2));
        assert_eq!(text(screen.row(0).unwrap()), "one");
        assert_eq!(text(screen.row(3).unwrap()), "fo");
        assert!(screen.row(4).is_none());

        screen.resize(8, 3);
        parser.advance(&mut screen, b"ur\r\nand five");
        assert_eq!(rows(&screen), ["thre", "four", "and five"]);
    }

    #[test]
    fn a_new_size_keeps_the_main_screen_behind_a_full_screen_program() {
        let mut screen = Screen::new(6, 4);
        let mut parser = vte::Parser::new();
        parser.advance(&mut screen, b"one\r\ntwo\x1b[?1049h\x1b[4;1Hvim");
        screen.resize(8, 2);
        assert_eq!((screen.cursor_row, screen.cursor_col), (1, 3));
        parser.advance(&mut screen, b"\x1b[?1049l!");
        let text: String = screen.row(1).unwrap().iter().map(|cell| cell.ch).collect();
        assert_eq!(text, "two!    ");
        assert_eq!(screen.scrollback_len(), 0);
    }

    #[test]
    fn asking_for_the_terminal_type_keeps_the_screen() {
        assert_eq!(screen_after("text\x1b[c\x1b[>c")[0], "text");
    }

    #[test]
    fn ctrl_and_a_digit_does_not_interrupt() {
        let key = |c: &str| {
            key_bytes(
                &keyboard_types::Key::Character(c.into()),
                true,
                false,
                false,
            )
        };
        assert_eq!(key("2"), Some(vec![0]));
        assert_eq!(key("3"), Some(vec![0x1b]));
        assert_eq!(key("7"), Some(vec![0x1f]));
        assert_eq!(key("8"), Some(vec![0x7f]));
        assert_eq!(key("c"), Some(vec![3]));
    }
}
