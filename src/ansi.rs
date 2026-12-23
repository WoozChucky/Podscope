//! Minimal ANSI escape-sequence parser for rendering container logs with
//! their original colors.
//!
//! Only SGR (select graphic render, `ESC[…m`) codes carry visual state;
//! everything else (cursor movement, OSC window titles, …) is dropped.
//! Supported: reset, bold, dim (rendered at 50% opacity),
//! italic, underline, strikethrough, the 16 basic colors, the 256-color
//! palette and 24-bit truecolor (`38;2;r;g;b` / `48;2;r;g;b`, also with
//! `:` separators).

/// Visual state applied to a run of text.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Style {
    pub fg: Option<[u8; 3]>,
    pub bg: Option<[u8; 3]>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// A run of plain text (all escape sequences removed) with its style.
#[derive(Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

impl Style {
    /// Inline CSS for this style. `keep_bg` is false when a search-match
    /// highlight should win over the line's own background (the highlight
    /// is a class, so the inline background would otherwise override it).
    pub fn css(&self, keep_bg: bool) -> String {
        let mut s = String::new();
        if let Some(fg) = self.fg {
            s.push_str(&format!("color:#{:02x}{:02x}{:02x};", fg[0], fg[1], fg[2]));
        }
        if keep_bg {
            if let Some(bg) = self.bg {
                s.push_str(&format!(
                    "background:#{:02x}{:02x}{:02x};",
                    bg[0], bg[1], bg[2]
                ));
            }
        }
        if self.bold {
            s.push_str("font-weight:700;");
        }
        if self.dim {
            s.push_str("opacity:0.5;");
        }
        if self.italic {
            s.push_str("font-style:italic;");
        }
        if self.underline && self.strike {
            s.push_str("text-decoration:underline line-through;");
        } else if self.underline {
            s.push_str("text-decoration:underline;");
        } else if self.strike {
            s.push_str("text-decoration:line-through;");
        }
        s
    }
}

/// The 16 basic ANSI colors (xterm's standard table), used for codes
/// 30–37 / 90–97 and their background counterparts.
const BASIC: [[u8; 3]; 16] = [
    [0x00, 0x00, 0x00],
    [0xcd, 0x00, 0x00],
    [0x00, 0xcd, 0x00],
    [0xcd, 0xcd, 0x00],
    [0x00, 0x00, 0xee],
    [0xcd, 0x00, 0xcd],
    [0x00, 0xcd, 0xcd],
    [0xe5, 0xe5, 0xe5],
    [0x4d, 0x4d, 0x4d],
    [0xff, 0x00, 0x00],
    [0x00, 0xff, 0x00],
    [0xff, 0xff, 0x00],
    [0x5c, 0x5c, 0xff],
    [0xff, 0x00, 0xff],
    [0x00, 0xff, 0xff],
    [0xff, 0xff, 0xff],
];

/// Resolve a 256-color palette index. 0–15 are the basic colors, 16–231
/// the 6×6×6 color cube, 232–255 the grayscale ramp.
fn palette(n: u16) -> [u8; 3] {
    match n {
        0..=15 => BASIC[n as usize],
        16..=231 => {
            let n = n - 16;
            let levels = [0u8, 95, 135, 175, 215, 255];
            [
                levels[(n / 36) as usize],
                levels[((n % 36) / 6) as usize],
                levels[(n % 6) as usize],
            ]
        }
        _ => {
            let g = 8 + 10 * (n - 232) as u8;
            [g, g, g]
        }
    }
}

/// Apply one SGR parameter group to `style`. `params` are the raw `;`/`:`
/// separated numbers between `ESC[` and the final `m`.
fn apply_sgr(style: &mut Style, params: &[u16]) {
    let mut i = 0;
    // An empty parameter list (ESC[m) means reset.
    if params.is_empty() || params == [0] {
        *style = Style::default();
        return;
    }
    while i < params.len() {
        match params[i] {
            0 => *style = Style::default(),
            1 => style.bold = true,
            2 => style.dim = true,
            3 => style.italic = true,
            4 | 21 => style.underline = true,
            9 => style.strike = true,
            22 => {
                style.bold = false;
                style.dim = false;
            }
            23 => style.italic = false,
            24 => style.underline = false,
            29 => style.strike = false,
            30..=37 => style.fg = Some(palette(params[i] - 30)),
            39 => style.fg = None,
            90..=97 => style.fg = Some(palette(params[i] - 90 + 8)),
            40..=47 => style.bg = Some(palette(params[i] - 40)),
            49 => style.bg = None,
            100..=107 => style.bg = Some(palette(params[i] - 100 + 8)),
            // Extended color: 38/48 [5;n | 2;r;g;b] (underline color 58/59
            // is parsed and ignored — there is no underline color here).
            38 | 48 | 58 | 59 => {
                let fg = params[i] != 48 && params[i] != 49;
                match params.get(i + 1) {
                    Some(5) => {
                        if let Some(&c) = params.get(i + 2) {
                            let rgb = Some(palette(c));
                            if fg {
                                style.fg = rgb;
                            } else {
                                style.bg = rgb;
                            }
                        }
                        i += 2;
                    }
                    Some(2) => {
                        if let (Some(&r), Some(&g), Some(&b)) =
                            (params.get(i + 2), params.get(i + 3), params.get(i + 4))
                        {
                            let rgb = Some([r as u8, g as u8, b as u8]);
                            if fg {
                                style.fg = rgb;
                            } else {
                                style.bg = rgb;
                            }
                        }
                        i += 4;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Scan `line`, splitting it into plain-text runs and applying the SGR
/// state found in between. Every other escape sequence is dropped.
fn scan(line: &str, mut style: Style, out: &mut Vec<(usize, usize, Style)>) {
    let b = line.as_bytes();
    let mut i = 0;
    let mut run_start = 0;
    while i < b.len() {
        if b[i] != 0x1b {
            i += 1;
            continue;
        }
        // ESC found: flush the text run before it.
        if i > run_start {
            out.push((run_start, i, style));
        }
        let next = if i + 1 < b.len() {
            Some(b[i + 1])
        } else {
            None
        };
        match next {
            // CSI … : parameters up to a final byte in 0x40..=0x7e.
            Some(b'[') => {
                let mut j = i + 2;
                while j < b.len() && !(0x40..=0x7e).contains(&b[j]) {
                    j += 1;
                }
                if j < b.len() {
                    if b[j] == b'm' {
                        let param_str = &line[i + 2..j];
                        let params: Vec<u16> = param_str
                            .split([';', ':'])
                            .filter(|p| !p.is_empty())
                            .filter_map(|p| p.parse().ok())
                            .collect();
                        apply_sgr(&mut style, &params);
                    }
                    i = j + 1;
                } else {
                    // Truncated sequence at end of line: drop it.
                    i = b.len();
                }
            }
            // OSC … : ends with BEL or ESC \.
            Some(b']') => {
                let mut j = i + 2;
                while j < b.len() {
                    if b[j] == 0x07 {
                        j += 1;
                        break;
                    }
                    if b[j] == 0x1b && j + 1 < b.len() && b[j + 1] == b'\\' {
                        j += 2;
                        break;
                    }
                    j += 1;
                }
                i = j;
            }
            // Two-character escape (e.g. ESC c): drop both.
            Some(_) => i += 2,
            None => i += 1,
        }
        run_start = i;
    }
    if run_start < b.len() {
        out.push((run_start, b.len(), style));
    }
}

/// Parse a log line into styled plain-text spans (escape sequences
/// removed, colors kept as `Style`).
pub fn spans(line: &str) -> Vec<Span> {
    let mut runs = Vec::new();
    scan(line, Style::default(), &mut runs);
    runs.into_iter()
        .map(|(s, e, style)| Span {
            text: line[s..e].to_string(),
            style,
        })
        .collect()
}

/// Remove every escape sequence from a line, keeping the printable text
/// (used for searching: a query must not match inside color codes).
pub fn strip(line: &str) -> String {
    if !line.contains('\u{1b}') {
        return line.to_string();
    }
    let mut runs = Vec::new();
    scan(line, Style::default(), &mut runs);
    let mut out = String::with_capacity(line.len());
    for (s, e, _) in runs {
        out.push_str(&line[s..e]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_line_is_one_span() {
        let s = spans("hello world");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].text, "hello world");
        assert_eq!(s[0].style, Style::default());
    }

    #[test]
    fn basic_color_and_reset() {
        let s = spans("\x1b[31mred\x1b[0m plain");
        assert_eq!(s[0].text, "red");
        assert_eq!(s[0].style.fg, Some([0xcd, 0x00, 0x00]));
        assert_eq!(s[1].text, " plain");
        assert_eq!(s[1].style.fg, None);
    }

    #[test]
    fn bold_dim_italic_underline_strike() {
        let s = spans("\x1b[1;2;3;4;9mx");
        let st = s[0].style;
        assert!(st.bold && st.dim && st.italic && st.underline && st.strike);
        let s2 = spans("\x1b[22;23;24;29mx");
        let st2 = s2[0].style;
        assert!(!st2.bold && !st2.dim && !st2.italic && !st2.underline && !st2.strike);
    }

    #[test]
    fn bright_and_256_and_truecolor() {
        // Codes with no text between them simply accumulate; the run that
        // follows carries the style in effect when the run starts.
        let s = spans("\x1b[91mA\x1b[38;5;208mB\x1b[38;2;10;20;30mC");
        assert_eq!(s[0].style.fg, Some([0xff, 0x00, 0x00]));
        assert_eq!(s[1].style.fg, Some(palette(208)));
        assert_eq!(s[2].style.fg, Some([10, 20, 30]));
    }

    #[test]
    fn background_and_extended_bg() {
        let s = spans("\x1b[42mg\x1b[48;5;195mb\x1b[48;2;1;2;3mc");
        assert_eq!(s[0].style.bg, Some(palette(2)));
        assert_eq!(s[1].style.bg, Some(palette(195)));
        assert_eq!(s[2].style.bg, Some([1, 2, 3]));
    }

    #[test]
    fn other_csi_and_osc_are_dropped() {
        // Cursor movement + an OSC title must not leak into the text.
        let s = spans("a\x1b[2Kb\x1b]0;title\x07c");
        assert_eq!(s.iter().map(|x| x.text.as_str()).collect::<String>(), "abc");
    }

    #[test]
    fn truncated_sequence_at_eol_is_dropped() {
        let s = spans("abc\x1b[");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].text, "abc");
    }

    #[test]
    fn strip_removes_all_codes() {
        assert_eq!(strip("\x1b[31mred\x1b[0m plain"), "red plain");
        assert_eq!(strip("no codes"), "no codes");
        assert_eq!(strip("\x1b[1mb\x1b[0m"), "b");
    }

    #[test]
    fn style_css_renders_expected_properties() {
        let st = Style {
            fg: Some([1, 2, 3]),
            bg: Some([4, 5, 6]),
            bold: true,
            ..Default::default()
        };
        assert_eq!(
            st.css(true),
            "color:#010203;background:#040506;font-weight:700;"
        );
        // keep_bg=false drops the background (search highlight wins).
        assert_eq!(st.css(false), "color:#010203;font-weight:700;");
    }

    #[test]
    fn palette_cube_and_grayscale() {
        // Cube: 16 is the origin (black), 196 pure red, 231 white.
        assert_eq!(palette(16), [0, 0, 0]);
        assert_eq!(palette(196), [255, 0, 0]);
        assert_eq!(palette(231), [255, 255, 255]);
        // Grayscale ramp: 232 = #080808 … 255 = #eeeeee.
        assert_eq!(palette(232), [8, 8, 8]);
        assert_eq!(palette(255), [238, 238, 238]);
    }
}
