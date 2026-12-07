//! `/pick`: the results as a list in the prompt's place, to move through
//! with the arrow keys, mark with Space and download with Enter; typing
//! narrows it.

use std::cell::Cell;
use std::collections::HashSet;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::style::{self, bold, dim, paint, Tone};
use super::{view, Console, Mode};
use crate::format::unix_now;
use crate::search::PackKey;

#[derive(Default)]
pub struct Picker {
    cursor: usize,
    /// The first row in view.
    top: Cell<usize>,
    marked: HashSet<PackKey>,
    filter: String,
    /// The sources of the row under the cursor show.
    open: bool,
}

impl Picker {
    pub fn type_text(&mut self, text: &str) {
        self.filter.extend(text.chars().filter(|c| !c.is_control()));
        self.cursor = 0;
    }

    /// The results it lists: their index in the console's files, and their
    /// number in its listing.
    fn items(&self, c: &Console) -> Vec<(usize, usize)> {
        let terms: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        c.shown
            .iter()
            .enumerate()
            .filter(|(_, &i)| c.files[i].matches(&terms))
            .map(|(n, &i)| (i, n + 1))
            .collect()
    }

    fn rows(height: usize) -> usize {
        height.saturating_sub(12).clamp(4, 14)
    }

    pub fn render(&self, c: &Console, width: usize) -> Vec<String> {
        let (_, height) = c.term.size();
        let items = self.items(c);
        let rows = Self::rows(height);
        let cursor = self.cursor.min(items.len().saturating_sub(1));
        let mut top = self.top.get();
        if cursor < top {
            top = cursor;
        } else if cursor >= top + rows {
            top = cursor + 1 - rows;
        }
        self.top.set(top);
        let inner = width.saturating_sub(5);
        let title = format!(
            " {} {} ",
            bold(Tone::Accent, "Pick files to download"),
            dim(format!("{} of {}", items.len(), c.shown.len()))
        );
        let marked = if self.marked.is_empty() {
            String::new()
        } else {
            format!(
                " {} ",
                paint(Tone::Accent, format!("{} marked", self.marked.len()))
            )
        };
        let fill = (inner + 2).saturating_sub(style::width(&title) + style::width(&marked) + 1);
        let mut lines = vec![format!(
            "{}{title}{}{marked}{}",
            paint(Tone::Accent, "╭─"),
            paint(Tone::Accent, "─".repeat(fill)),
            paint(Tone::Accent, "╮")
        )];
        let side = |s: String| {
            format!(
                "{} {} {}",
                paint(Tone::Accent, "│"),
                style::pad(&s, inner),
                paint(Tone::Accent, "│")
            )
        };
        lines.push(side(if self.filter.is_empty() {
            dim("Type to narrow the list")
        } else {
            format!("{} {}{}", dim("filter:"), self.filter, style::inverse(" "))
        }));
        if items.is_empty() {
            lines.push(side(dim("  Nothing matches.")));
        }
        let now = unix_now();
        for (row, &(i, n)) in items.iter().enumerate().skip(top).take(rows) {
            let file = &c.files[i];
            let here = row == cursor;
            let pointer = if here {
                paint(Tone::Accent, "❯")
            } else {
                " ".into()
            };
            let check = if self.marked.contains(&file.id) {
                paint(Tone::Accent, "◉")
            } else {
                dim("○")
            };
            let t = c.engine.transfers.iter().rev().find(|t| t.is_of(file));
            let row_text = view::file_row(n, file, t, inner.saturating_sub(4), now);
            let row_text = if here {
                bold(Tone::Strong, style::truncate(&row_text, inner))
            } else {
                row_text
            };
            lines.push(side(format!("{pointer} {check}{row_text}")));
            if here && self.open {
                for line in view::sources(file, inner.saturating_sub(2))
                    .into_iter()
                    .skip(1)
                {
                    lines.push(side(format!("        {line}")));
                }
            }
        }
        let more = items.len().saturating_sub(top + rows);
        lines.push(side(if more > 0 || top > 0 {
            dim(format!("        {top} above · {more} below"))
        } else {
            String::new()
        }));
        lines.push(paint(Tone::Accent, format!("╰{}╯", "─".repeat(inner + 2))));
        lines.push(dim(
            "  ↑↓ move · space mark · enter download · → sources · ctrl+a mark all · esc back",
        ));
        lines
    }
}

impl Console {
    pub(super) fn picker_key(&mut self, key: KeyEvent) {
        let Mode::Picker(mut p) = std::mem::replace(&mut self.mode, Mode::Prompt) else {
            return;
        };
        // not with Alt: AltGr (Ctrl+Alt on Windows) types characters
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        let items = p.items(self);
        let (_, height) = self.term.size();
        let page = Picker::rows(height);
        let last = items.len().saturating_sub(1);
        let mut keep = true;
        match key.code {
            KeyCode::Up => p.cursor = p.cursor.saturating_sub(1),
            KeyCode::Down => p.cursor = (p.cursor + 1).min(last),
            KeyCode::PageUp => p.cursor = p.cursor.saturating_sub(page),
            KeyCode::PageDown => p.cursor = (p.cursor + page).min(last),
            KeyCode::Home => p.cursor = 0,
            KeyCode::End => p.cursor = last,
            KeyCode::Right | KeyCode::Tab => p.open = true,
            KeyCode::Left => p.open = false,
            // Space marks, except right after a word of the filter, where
            // it types the space between words (a second Space marks)
            KeyCode::Char(' ') if p.filter.is_empty() || p.filter.ends_with(' ') => {
                if let Some(&(i, _)) = items.get(p.cursor) {
                    let id = self.files[i].id.clone();
                    if !p.marked.remove(&id) {
                        p.marked.insert(id);
                    }
                    p.cursor = (p.cursor + 1).min(last);
                }
            }
            KeyCode::Char('a') if ctrl => {
                let all: HashSet<PackKey> = items
                    .iter()
                    .map(|&(i, _)| self.files[i].id.clone())
                    .collect();
                if all.is_subset(&p.marked) {
                    p.marked.retain(|k| !all.contains(k));
                } else {
                    p.marked.extend(all);
                }
            }
            KeyCode::Char('c') if ctrl => keep = false,
            KeyCode::Char(c) if !ctrl => p.type_text(&c.to_string()),
            KeyCode::Backspace => {
                p.filter.pop();
                p.cursor = 0;
            }
            KeyCode::Esc => {
                if p.filter.is_empty() {
                    keep = false;
                } else {
                    p.filter.clear();
                    p.cursor = 0;
                }
            }
            KeyCode::Enter => {
                let files: Vec<_> = if p.marked.is_empty() {
                    items
                        .get(p.cursor)
                        .map(|&(i, _)| self.files[i].clone())
                        .into_iter()
                        .collect()
                } else {
                    // in the order listed
                    self.shown
                        .iter()
                        .map(|&i| &self.files[i])
                        .filter(|f| p.marked.contains(&f.id))
                        .cloned()
                        .collect()
                };
                keep = false;
                for file in files {
                    let (tone, head, body) = self.download(&file);
                    self.report(tone, head, body);
                }
            }
            _ => {}
        }
        if keep {
            self.mode = Mode::Picker(p);
        }
    }
}
