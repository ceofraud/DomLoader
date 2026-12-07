//! The terminal, drawn the way chat-style CLIs draw it: what has happened
//! is printed once and scrolls away like any program's output, and below
//! it a live region (spinner, downloads, the prompt box, its menu) is
//! redrawn in place as things change.

use std::io::{self, Write};

use crossterm::{cursor, queue, terminal};

use super::style;

pub struct Term {
    out: io::Stdout,
    /// Raw mode and the live region; off when output is not a terminal, and
    /// then lines are just printed.
    live: bool,
    /// How many rows the cursor is below the top of the live region.
    cursor_row: u16,
    /// What was drawn last, to skip redrawing the same.
    last: Vec<String>,
    last_cursor: (usize, usize),
}

impl Term {
    pub fn new(live: bool) -> io::Result<Self> {
        let mut out = io::stdout();
        if live {
            terminal::enable_raw_mode()?;
            queue!(out, crossterm::event::EnableBracketedPaste)?;
            out.flush()?;
        }
        Ok(Self {
            out,
            live,
            cursor_row: 0,
            last: Vec::new(),
            last_cursor: (0, 0),
        })
    }

    pub fn is_live(&self) -> bool {
        self.live
    }

    /// Columns and rows; 80 × 24 when it can't tell.
    pub fn size(&self) -> (usize, usize) {
        if !self.live {
            return (100, 40);
        }
        terminal::size().map_or((80, 24), |(w, h)| (w.max(20) as usize, h.max(8) as usize))
    }

    /// Wipe the live region, leaving the cursor where it started.
    fn wipe(&mut self) -> io::Result<()> {
        queue!(self.out, cursor::Hide, cursor::MoveToColumn(0))?;
        if self.cursor_row > 0 {
            queue!(self.out, cursor::MoveUp(self.cursor_row))?;
        }
        queue!(
            self.out,
            terminal::Clear(terminal::ClearType::FromCursorDown)
        )?;
        self.cursor_row = 0;
        self.last.clear();
        Ok(())
    }

    /// Print `lines` above the live region, for good.
    pub fn commit(&mut self, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        if !self.live {
            let mut out = self.out.lock();
            for line in lines {
                let _ = writeln!(out, "{}", style::safe(line));
            }
            let _ = out.flush();
            return;
        }
        let _ = self.wipe();
        for line in lines {
            let _ = write!(self.out, "{}\r\n", style::safe(line));
        }
        let _ = self.out.flush();
    }

    /// Draw the live region: `lines`, each cut to the width, with the
    /// cursor left at `cursor` (row, column) and shown, or hidden if None.
    pub fn draw(&mut self, lines: &[String], cursor: Option<(usize, usize)>) {
        if !self.live {
            return;
        }
        let (width, height) = self.size();
        // never taller than the screen: rows that scrolled off the top
        // could not be moved back to and wiped
        if lines.is_empty() {
            return;
        }
        let keep = lines.len().min(height.saturating_sub(1)).max(1);
        let dropped = lines.len() - keep;
        let lines: Vec<String> = lines[dropped..]
            .iter()
            .map(|l| style::truncate(&style::safe(l), width - 1))
            .collect();
        let cursor_at = cursor.map(|(r, c)| (r.saturating_sub(dropped), c));
        let cursor_at_or = cursor_at.unwrap_or((lines.len() - 1, 0));
        if lines == self.last && cursor_at_or == self.last_cursor {
            return;
        }
        let _ = self.wipe();
        for (i, line) in lines.iter().enumerate() {
            let _ = write!(self.out, "{line}");
            if i + 1 < lines.len() {
                let _ = write!(self.out, "\r\n");
            }
        }
        let (row, col) = cursor_at_or;
        let row = row.min(lines.len() - 1);
        let up = (lines.len() - 1 - row) as u16;
        if up > 0 {
            let _ = queue!(self.out, cursor::MoveUp(up));
        }
        let _ = queue!(self.out, cursor::MoveToColumn(col as u16));
        if cursor_at.is_some() {
            let _ = queue!(self.out, cursor::Show);
        }
        let _ = self.out.flush();
        self.cursor_row = row as u16;
        self.last = lines;
        self.last_cursor = cursor_at_or;
    }

    /// Clear the whole screen, as Ctrl+L does in a shell.
    pub fn clear_screen(&mut self) {
        if !self.live {
            return;
        }
        let _ = queue!(
            self.out,
            terminal::Clear(terminal::ClearType::All),
            terminal::Clear(terminal::ClearType::Purge),
            cursor::MoveTo(0, 0)
        );
        let _ = self.out.flush();
        self.cursor_row = 0;
        self.last.clear();
    }

    /// After the window changed size the old region may have rewrapped:
    /// start again from a clean screen.
    pub fn resized(&mut self) {
        if !self.live {
            return;
        }
        let _ = queue!(
            self.out,
            terminal::Clear(terminal::ClearType::All),
            cursor::MoveTo(0, 0)
        );
        let _ = self.out.flush();
        self.cursor_row = 0;
        self.last.clear();
    }

    /// Wipe the live region and give the terminal back as it was.
    pub fn finish(&mut self) {
        if !self.live {
            return;
        }
        let _ = self.wipe();
        let _ = queue!(
            self.out,
            crossterm::event::DisableBracketedPaste,
            cursor::Show
        );
        let _ = self.out.flush();
        let _ = terminal::disable_raw_mode();
        self.live = false;
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        self.finish();
    }
}
