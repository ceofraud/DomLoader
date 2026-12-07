//! Colors and text measuring for the console. Lines are plain strings with
//! ANSI color codes in them; everything that measures or cuts a line skips
//! the codes, so a colored line is as wide as its text.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use unicode_width::UnicodeWidthChar;

/// Whether to color at all: not when the output is a file or a pipe, nor
/// under `NO_COLOR`.
static COLOR: AtomicBool = AtomicBool::new(true);
/// 2: 24-bit colors; 1: the 256-color palette.
static DEPTH: AtomicU8 = AtomicU8::new(1);

pub fn init(terminal: bool) {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    COLOR.store(terminal && !no_color, Ordering::Relaxed);
    let truecolor = std::env::var("COLORTERM")
        .is_ok_and(|v| v.contains("truecolor") || v.contains("24bit"))
        || cfg!(windows);
    DEPTH.store(if truecolor { 2 } else { 1 }, Ordering::Relaxed);
}

#[derive(Clone, Copy)]
pub enum Tone {
    /// The one warm color the console is drawn in: the spinner, the
    /// welcome, the prompt's selection.
    Accent,
    Ok,
    Error,
    Warn,
    /// Sizes, paths and other values.
    Info,
    Dim,
    /// Bold, in the terminal's own color.
    Strong,
    /// The background of the echoed prompt.
    Echo,
}

impl Tone {
    fn code(self) -> String {
        let depth = DEPTH.load(Ordering::Relaxed);
        let fg = |rgb: (u8, u8, u8), ansi: u8| {
            if depth == 2 {
                format!("38;2;{};{};{}", rgb.0, rgb.1, rgb.2)
            } else {
                format!("38;5;{ansi}")
            }
        };
        match self {
            Tone::Accent => fg((215, 119, 87), 173),
            Tone::Ok => fg((78, 186, 101), 71),
            Tone::Error => fg((255, 107, 128), 204),
            Tone::Warn => fg((255, 193, 7), 214),
            Tone::Info => fg((88, 157, 246), 75),
            Tone::Dim => fg((136, 136, 136), 245),
            Tone::Strong => "1".into(),
            Tone::Echo => {
                if depth == 2 {
                    "48;2;55;55;55".into()
                } else {
                    "48;5;237".into()
                }
            }
        }
    }
}

/// Whether lines are colored.
pub fn colored() -> bool {
    COLOR.load(Ordering::Relaxed)
}

/// `text` in `tone`.
pub fn paint(tone: Tone, text: impl AsRef<str>) -> String {
    let text = text.as_ref();
    if !COLOR.load(Ordering::Relaxed) || text.is_empty() {
        return text.to_string();
    }
    format!("\x1b[{}m{text}\x1b[0m", tone.code())
}

/// `text` bold and in `tone`.
pub fn bold(tone: Tone, text: impl AsRef<str>) -> String {
    let text = text.as_ref();
    if !COLOR.load(Ordering::Relaxed) || text.is_empty() {
        return text.to_string();
    }
    format!("\x1b[1;{}m{text}\x1b[0m", tone.code())
}

/// Inverse video: the cursor in a text that has none of the terminal's.
pub fn inverse(text: &str) -> String {
    if !COLOR.load(Ordering::Relaxed) {
        return text.to_string();
    }
    format!("\x1b[7m{text}\x1b[27m")
}

pub fn dim(text: impl AsRef<str>) -> String {
    paint(Tone::Dim, text)
}

/// The length of an escape sequence starting at `s[0]` (an ESC), so it
/// can be skipped.
fn escape_len(s: &[u8]) -> usize {
    if s.len() < 2 || s[1] != b'[' {
        return 1;
    }
    s.iter()
        .skip(2)
        .position(|b| (0x40..=0x7e).contains(b))
        .map_or(s.len(), |p| p + 3)
}

/// `line` as it may go to the terminal: its color codes kept, any other
/// escape sequence or control character dropped. File names, bots' queue
/// messages and NickServ's words are third-party text, which must not move
/// the cursor, retitle the window or write the clipboard.
pub fn safe(line: &str) -> String {
    let is_color = |seq: &str| {
        seq.len() >= 3
            && seq.starts_with("\x1b[")
            && seq.ends_with('m')
            && seq.as_bytes()[2..seq.len() - 1]
                .iter()
                .all(|b| b.is_ascii_digit() || *b == b';')
    };
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while let Some(c) = line[i..].chars().next() {
        if c == '\x1b' {
            // ends on an ASCII byte (or the end): a char boundary
            let len = escape_len(&line.as_bytes()[i..]);
            let seq = &line[i..i + len];
            if is_color(seq) {
                out.push_str(seq);
            }
            i += len;
            continue;
        }
        if !c.is_control() {
            out.push(c);
        }
        i += c.len_utf8();
    }
    out
}

/// How many columns `s` takes, its color codes not counted.
pub fn width(s: &str) -> usize {
    let mut w = 0;
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\x1b' {
            let skip = escape_len(&s.as_bytes()[i..]);
            for _ in 1..skip {
                chars.next();
            }
        } else {
            w += c.width().unwrap_or(0);
        }
    }
    w
}

/// `s` cut to `max` columns, its color codes kept; with an ellipsis where
/// it was cut.
pub fn truncate(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\x1b' {
            let skip = escape_len(&s.as_bytes()[i..]);
            out.push_str(&s[i..i + skip]);
            for _ in 1..skip {
                chars.next();
            }
            continue;
        }
        let cw = c.width().unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    if COLOR.load(Ordering::Relaxed) {
        out.push_str("\x1b[0m");
    }
    out
}

/// Plain text (no color codes) cut in the middle to `max` columns, so a
/// file name keeps both its start and its extension.
pub fn middle(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    if max < 6 {
        return truncate(s, max);
    }
    let chars: Vec<char> = s.chars().collect();
    let tail_cols = (max - 1) / 3;
    let head_cols = max - 1 - tail_cols;
    let mut head = String::new();
    let mut w = 0;
    for &c in &chars {
        let cw = c.width().unwrap_or(0);
        if w + cw > head_cols {
            break;
        }
        head.push(c);
        w += cw;
    }
    let mut tail = Vec::new();
    let mut w = 0;
    for &c in chars.iter().rev() {
        let cw = c.width().unwrap_or(0);
        if w + cw > tail_cols {
            break;
        }
        tail.push(c);
        w += cw;
    }
    tail.reverse();
    format!("{head}…{}", tail.into_iter().collect::<String>())
}

/// `s` padded with spaces to `cols` columns (cut first if longer).
pub fn pad(s: &str, cols: usize) -> String {
    let s = truncate(s, cols);
    let w = width(&s);
    format!("{s}{}", " ".repeat(cols.saturating_sub(w)))
}

/// `s` right-aligned in `cols` columns.
pub fn pad_left(s: &str, cols: usize) -> String {
    let w = width(s);
    format!("{}{s}", " ".repeat(cols.saturating_sub(w)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_codes_take_no_columns() {
        COLOR.store(true, Ordering::Relaxed);
        let s = paint(Tone::Ok, "done");
        assert_eq!(width(&s), 4);
        assert_eq!(width("╭─╮ ✻"), 5);
        assert_eq!(width("日本"), 4);
    }

    #[test]
    fn cutting_keeps_codes_and_marks_the_cut() {
        COLOR.store(true, Ordering::Relaxed);
        let s = format!("ab{}", paint(Tone::Ok, "cdefgh"));
        let t = truncate(&s, 5);
        assert_eq!(width(&t), 5);
        assert!(t.contains('…'));
        assert_eq!(truncate("abc", 5), "abc");
    }

    #[test]
    fn only_color_codes_reach_the_terminal() {
        let colored = "\x1b[38;5;71mdone\x1b[0m";
        assert_eq!(safe(colored), colored);
        assert_eq!(safe("a\x1b]52;c;aGk=\x07b"), "a]52;c;aGk=b");
        assert_eq!(safe("x\x1b[2Jy\r\nz\u{9b}"), "xyz");
        assert_eq!(safe("日本\x1b[é"), "日本");
    }

    #[test]
    fn names_are_cut_in_the_middle() {
        let m = middle("ubuntu-24.04.1-desktop-amd64.iso", 20);
        assert_eq!(width(&m), 20);
        assert!(m.starts_with("ubuntu") && m.ends_with(".iso"));
    }
}
