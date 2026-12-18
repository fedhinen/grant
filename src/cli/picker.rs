//! Interactive profile picker drawn on the controlling terminal.
//!
//! The shell function captures stdout for `eval`, so the picker reads keys and
//! draws on `/dev/tty` and never writes to stdout.
use std::{
    fs::{File, OpenOptions},
    io::Write,
};

use crossterm::{
    cursor::{Hide, MoveToColumn, MoveUp, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    queue,
    style::{Attribute, Color, Print, ResetColor, SetAttribute, SetForegroundColor},
    terminal::{self, Clear, ClearType},
};

/// One profile as the picker shows it.
pub struct Entry {
    pub id: String,
    pub group: String,
    pub title: String,
    pub detail: String,
    /// Also matched by the filter, never shown.
    pub keywords: String,
}

impl Entry {
    fn matches(&self, terms: &[String]) -> bool {
        let haystack = format!(
            "{} {} {} {}",
            self.group, self.title, self.detail, self.keywords
        )
        .to_lowercase();
        terms.iter().all(|term| haystack.contains(term))
    }
}

/// Indices of the entries that match every whitespace-separated term.
pub fn filter(entries: &[Entry], query: &str) -> Vec<usize> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    (0..entries.len())
        .filter(|&index| entries[index].matches(&terms))
        .collect()
}

enum Row {
    Header(usize),
    Item(usize),
}

/// Rows for the filtered entries: a header wherever the group changes.
fn rows(entries: &[Entry], visible: &[usize]) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut group = None;
    for &index in visible {
        if group != Some(&entries[index].group) {
            group = Some(&entries[index].group);
            rows.push(Row::Header(index));
        }
        rows.push(Row::Item(index));
    }
    rows
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.into();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Restores the terminal on every exit path, a panic included.
struct Session {
    tty: File,
    drawn: u16,
}

impl Session {
    fn erase(&mut self) -> std::io::Result<()> {
        queue!(self.tty, MoveToColumn(0))?;
        if self.drawn > 1 {
            queue!(self.tty, MoveUp(self.drawn - 1))?;
        }
        queue!(self.tty, Clear(ClearType::FromCursorDown))?;
        self.drawn = 0;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.erase();
        let _ = queue!(self.tty, Show, ResetColor);
        let _ = self.tty.flush();
        let _ = terminal::disable_raw_mode();
    }
}

/// Lets the user choose one entry. `Ok(None)` means they cancelled.
pub fn pick(entries: &[Entry], prompt: &str) -> Result<Option<String>, String> {
    const NO_TTY: &str = "No hay una terminal interactiva para elegir. Escribe el nombre del perfil: grant <perfil>.";
    let tty = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|_| NO_TTY)?;
    terminal::enable_raw_mode().map_err(|_| NO_TTY)?;
    let mut session = Session { tty, drawn: 0 };
    let mut query = String::new();
    let mut selected = 0usize;
    loop {
        let visible = filter(entries, &query);
        selected = selected.min(visible.len().saturating_sub(1));
        draw(&mut session, entries, &visible, selected, &query, prompt).map_err(|_| NO_TTY)?;
        let Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            ..
        }) = event::read().map_err(|_| NO_TTY)?
        else {
            continue;
        };
        let control = modifiers.contains(KeyModifiers::CONTROL);
        match code {
            KeyCode::Esc => return Ok(None),
            KeyCode::Char('c' | 'd') if control => return Ok(None),
            // Ctrl-J is a newline: some terminals send it for Enter.
            KeyCode::Enter | KeyCode::Char('j') if code == KeyCode::Enter || control => {
                if let Some(&index) = visible.get(selected) {
                    return Ok(Some(entries[index].id.clone()));
                }
            }
            KeyCode::Up => selected = selected.saturating_sub(1),
            KeyCode::Char('p') if control => selected = selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => selected += 1,
            KeyCode::Char('n') if control => selected += 1,
            KeyCode::Char('u') if control => {
                query.clear();
                selected = 0;
            }
            KeyCode::Backspace => {
                query.pop();
                selected = 0;
            }
            KeyCode::Char(c) if !control => {
                query.push(c);
                selected = 0;
            }
            _ => {}
        }
    }
}

fn draw(
    session: &mut Session,
    entries: &[Entry],
    visible: &[usize],
    selected: usize,
    query: &str,
    prompt: &str,
) -> std::io::Result<()> {
    // Some pseudo-terminals report 0×0; draw for a common size then.
    let (width, height) = terminal::size()
        .ok()
        .filter(|&(width, height)| width > 0 && height > 0)
        .unwrap_or((80, 24));
    let width = usize::from(width.max(20)) - 1;
    let rows = rows(entries, visible);
    let limit = usize::from(height.saturating_sub(3)).clamp(3, 16);
    let current = rows
        .iter()
        .position(|row| matches!(row, Row::Item(index) if Some(index) == visible.get(selected)))
        .unwrap_or(0);
    // Scroll only as far as the selection needs.
    let start = current
        .saturating_sub(limit - 1)
        .min(rows.len().saturating_sub(limit));
    let window = &rows[start..rows.len().min(start + limit)];

    session.erase()?;
    let tty = &mut session.tty;
    queue!(
        tty,
        Hide,
        SetForegroundColor(Color::Cyan),
        Print("? "),
        ResetColor,
        SetAttribute(Attribute::Bold),
        Print(prompt),
        SetAttribute(Attribute::Reset),
        Print(" › "),
        Print(truncate(
            query,
            width.saturating_sub(prompt.chars().count() + 5)
        )),
    )?;
    let mut lines = 1u16;
    if rows.is_empty() {
        queue!(
            tty,
            Print("\r\n"),
            SetAttribute(Attribute::Dim),
            Print("  Ningún perfil coincide."),
            SetAttribute(Attribute::Reset),
        )?;
        lines += 1;
    }
    for row in window {
        queue!(tty, Print("\r\n"))?;
        lines += 1;
        match *row {
            Row::Header(index) => queue!(
                tty,
                SetAttribute(Attribute::Bold),
                SetAttribute(Attribute::Dim),
                Print(truncate(&entries[index].group, width)),
                SetAttribute(Attribute::Reset),
            )?,
            Row::Item(index) => {
                let entry = &entries[index];
                let on = visible.get(selected) == Some(&index);
                let title = truncate(&entry.title, width.saturating_sub(4));
                let room = width.saturating_sub(4 + title.chars().count() + 2);
                queue!(
                    tty,
                    SetForegroundColor(if on { Color::Cyan } else { Color::Reset }),
                    Print(if on { "❯ " } else { "  " }),
                    SetAttribute(if on {
                        Attribute::Bold
                    } else {
                        Attribute::NormalIntensity
                    }),
                    Print(&title),
                    SetAttribute(Attribute::Reset),
                    ResetColor,
                )?;
                if room > 3 {
                    queue!(
                        tty,
                        SetAttribute(Attribute::Dim),
                        Print("  "),
                        Print(truncate(&entry.detail, room)),
                        SetAttribute(Attribute::Reset),
                    )?;
                }
            }
        }
    }
    queue!(
        tty,
        Print("\r\n"),
        SetAttribute(Attribute::Dim),
        Print(truncate(
            "↑↓ mover · escribe para filtrar · Enter elegir · Esc cancelar",
            width
        )),
        SetAttribute(Attribute::Reset),
    )?;
    session.drawn = lines + 1;
    session.tty.flush()
}
