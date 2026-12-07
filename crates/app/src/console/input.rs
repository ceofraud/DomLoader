//! The prompt's one line of text: editing keys as in a shell (Ctrl+A/E,
//! Ctrl+W, Ctrl+U, Alt+←/→), and a history kept between runs.

use std::path::PathBuf;

use unicode_width::UnicodeWidthChar;

/// How many entered lines the history keeps.
const HISTORY: usize = 500;

#[derive(Default)]
pub struct Editor {
    buf: Vec<char>,
    /// Where the cursor is, in chars.
    cursor: usize,
    history: Vec<String>,
    /// The history entry shown, while going through it.
    browsing: Option<usize>,
    /// What was typed before going into the history.
    draft: String,
    file: Option<PathBuf>,
}

impl Editor {
    /// With the history in `file`, if there is one.
    pub fn new(file: Option<PathBuf>) -> Self {
        let history = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|s| {
                s.lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            history,
            file,
            ..Self::default()
        }
    }

    pub fn text(&self) -> String {
        self.buf.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Whether ↑ ↓ are going through the history.
    pub fn is_browsing(&self) -> bool {
        self.browsing.is_some()
    }

    pub fn set(&mut self, text: &str) {
        self.buf = text.chars().collect();
        self.cursor = self.buf.len();
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.cursor = 0;
        self.browsing = None;
    }

    /// Hand over the line and remember it.
    pub fn take(&mut self) -> String {
        let line = self.text();
        self.clear();
        let trimmed = line.trim();
        // a NickServ password typed in `/identify` stays out of the file
        let secret = trimmed
            .split_whitespace()
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case("/identify"));
        if !trimmed.is_empty()
            && !secret
            && self.history.last().map(String::as_str) != Some(trimmed)
        {
            self.history.push(trimmed.to_string());
            if self.history.len() > HISTORY {
                self.history.remove(0);
            }
            self.save();
        }
        line
    }

    fn save(&self) {
        if let Some(file) = &self.file {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(file, self.history.join("\n") + "\n");
        }
    }

    pub fn insert(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        self.buf.insert(self.cursor, c);
        self.cursor += 1;
    }

    /// Pasted text, on one line.
    pub fn paste(&mut self, text: &str) {
        for c in text.chars() {
            self.insert(if c == '\n' || c == '\t' { ' ' } else { c });
        }
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.buf.remove(self.cursor);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.buf.len() {
            self.buf.remove(self.cursor);
        }
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.buf.len());
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.buf.len();
    }

    /// The start of the word before the cursor.
    fn word_start(&self) -> usize {
        let mut i = self.cursor;
        while i > 0 && self.buf[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !self.buf[i - 1].is_whitespace() {
            i -= 1;
        }
        i
    }

    pub fn word_left(&mut self) {
        self.cursor = self.word_start();
    }

    pub fn word_right(&mut self) {
        let mut i = self.cursor;
        let n = self.buf.len();
        while i < n && self.buf[i].is_whitespace() {
            i += 1;
        }
        while i < n && !self.buf[i].is_whitespace() {
            i += 1;
        }
        self.cursor = i;
    }

    /// Ctrl+W.
    pub fn delete_word(&mut self) {
        let start = self.word_start();
        self.buf.drain(start..self.cursor);
        self.cursor = start;
    }

    /// Ctrl+U.
    pub fn kill_to_start(&mut self) {
        self.buf.drain(..self.cursor);
        self.cursor = 0;
    }

    /// Ctrl+K.
    pub fn kill_to_end(&mut self) {
        self.buf.truncate(self.cursor);
    }

    /// ↑: the entry before; false at the oldest.
    pub fn history_prev(&mut self) -> bool {
        let next = match self.browsing {
            None if self.history.is_empty() => return false,
            None => {
                self.draft = self.text();
                self.history.len() - 1
            }
            Some(0) => return false,
            Some(i) => i - 1,
        };
        self.browsing = Some(next);
        let entry = self.history[next].clone();
        self.set(&entry);
        true
    }

    /// ↓: the entry after, then what was being typed.
    pub fn history_next(&mut self) -> bool {
        let Some(i) = self.browsing else {
            return false;
        };
        if i + 1 < self.history.len() {
            self.browsing = Some(i + 1);
            let entry = self.history[i + 1].clone();
            self.set(&entry);
        } else {
            self.browsing = None;
            let draft = std::mem::take(&mut self.draft);
            self.set(&draft);
        }
        true
    }

    /// The part of the line that fits in `cols` columns, keeping the
    /// cursor in view, and the cursor's column in it.
    pub fn view(&self, cols: usize) -> (String, usize) {
        let w = |c: &char| c.width().unwrap_or(0);
        let cols = cols.max(4);
        // scroll so the cursor sits within the last few columns at most
        let mut start = 0;
        let before: usize = self.buf[..self.cursor].iter().map(w).sum();
        if before >= cols {
            let mut skipped = 0;
            while before - skipped >= cols && start < self.cursor {
                skipped += w(&self.buf[start]);
                start += 1;
            }
        }
        let mut shown = String::new();
        let mut used = 0;
        let mut cursor_col = 0;
        for (i, c) in self.buf.iter().enumerate().skip(start) {
            if i == self.cursor {
                cursor_col = used;
            }
            if used + w(c) > cols {
                break;
            }
            shown.push(*c);
            used += w(c);
        }
        if self.cursor >= self.buf.len() {
            cursor_col = used.min(cols);
        }
        (shown, cursor_col)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &str) -> Editor {
        let mut e = Editor::default();
        s.chars().for_each(|c| e.insert(c));
        e
    }

    #[test]
    fn words_go_with_ctrl_w() {
        let mut e = typed("ubuntu desktop iso");
        e.delete_word();
        assert_eq!(e.text(), "ubuntu desktop ");
        e.delete_word();
        assert_eq!(e.text(), "ubuntu ");
        e.home();
        e.word_right();
        e.kill_to_end();
        assert_eq!(e.text(), "ubuntu");
    }

    #[test]
    fn history_comes_back_and_the_draft_with_it() {
        let mut e = typed("first");
        e.take();
        "second".chars().for_each(|c| e.insert(c));
        e.take();
        "dra".chars().for_each(|c| e.insert(c));
        assert!(e.history_prev());
        assert_eq!(e.text(), "second");
        assert!(e.history_prev());
        assert_eq!(e.text(), "first");
        assert!(!e.history_prev());
        assert!(e.history_next());
        assert!(e.history_next());
        assert_eq!(e.text(), "dra");
    }

    #[test]
    fn a_long_line_scrolls_to_keep_the_cursor_in_view() {
        let e = typed("abcdefghijklmnopqrstuvwxyz");
        let (shown, col) = e.view(10);
        assert!(shown.ends_with('z'));
        assert!(col <= 10);
        let mut e = e;
        e.home();
        let (shown, col) = e.view(10);
        assert!(shown.starts_with('a'));
        assert_eq!(col, 0);
    }
}
