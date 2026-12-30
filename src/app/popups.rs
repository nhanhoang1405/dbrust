//! Popups: the full-value viewer, confirmations, and the help.

use super::ui::{ACCENT, centered, muted, panel, warning};
use crate::{db::Cell, json};
use crossterm::event::{KeyCode, KeyEvent, MouseEvent, MouseEventKind};
use ratatui::{prelude::*, widgets::*};
use unicode_width::UnicodeWidthStr;

/// Vertical scrolling shared by the popups.
#[derive(Default)]
struct Scroll {
    y: u16,
    limit: u16,
}
impl Scroll {
    fn by(&mut self, amount: i16) {
        self.y = self.y.saturating_add_signed(amount).min(self.limit);
    }
    fn fit(&mut self, lines: usize, height: u16) {
        self.limit = lines.saturating_sub(height as usize).min(u16::MAX as usize) as u16;
        self.y = self.y.min(self.limit);
    }
    /// Returns true when the key closes the popup.
    fn key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => return true,
            KeyCode::Up => self.by(-1),
            KeyCode::Down => self.by(1),
            KeyCode::PageUp => self.by(-10),
            KeyCode::PageDown => self.by(10),
            KeyCode::Home => self.y = 0,
            KeyCode::End => self.y = self.limit,
            _ => {}
        }
        false
    }
    /// Returns true when the mouse closes the popup.
    fn mouse(&mut self, mouse: MouseEvent) -> bool {
        match mouse.kind {
            MouseEventKind::Down(_) => return true,
            MouseEventKind::ScrollUp => self.by(-3),
            MouseEventKind::ScrollDown => self.by(3),
            _ => {}
        }
        false
    }
}

/// Shows long text with wrapping.
pub struct Viewer {
    title: &'static str,
    /// What Ctrl+C copies.
    pub text: String,
    lines: Vec<Line<'static>>,
    scroll: Scroll,
}
impl Viewer {
    pub fn new(text: String) -> Self {
        let lines = text.lines().map(|line| Line::from(line.to_owned()));
        Self {
            title: " Full value · ↑↓ / wheel scroll · Enter/Esc close ",
            lines: lines.collect(),
            text,
            scroll: Scroll::default(),
        }
    }
    /// Shows every value of a row below each other.
    pub fn row(fields: &[(&str, &Cell)]) -> Self {
        let names = fields.iter().map(|(name, _)| name.width());
        let indent = names.max().unwrap_or(0).min(24);
        let mut lines = vec![];
        for (name, cell) in fields {
            let title = Style::default().fg(ACCENT).bold();
            let name = Span::styled(format!("{name:<indent$}  "), title);
            let value = match cell {
                Cell::Json(text) | Cell::Text(text) => {
                    json::pretty(text).unwrap_or_else(|| text.clone())
                }
                _ => cell.to_string(),
            };
            let mut parts = value.lines().map(ToOwned::to_owned);
            if value.lines().count() < 2 {
                let style = if cell.is_null() {
                    muted().italic()
                } else {
                    Style::default()
                };
                let value = parts.next().unwrap_or_default();
                lines.push(Line::from(vec![name, Span::styled(value, style)]));
            } else {
                lines.push(name.into());
                lines.extend(parts.map(|line| Line::from(format!("  {line}"))));
            }
        }
        let text = lines.iter().map(Line::to_string).collect::<Vec<_>>();
        Self {
            title: " Row · ←→ other rows · ↑↓ scroll · Esc close ",
            lines,
            text: text.join("\n"),
            scroll: Scroll::default(),
        }
    }
    pub fn key(&mut self, key: KeyEvent) -> bool {
        self.scroll.key(key)
    }
    pub fn mouse(&mut self, mouse: MouseEvent) -> bool {
        self.scroll.mouse(mouse)
    }
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let popup = centered(area, 90, area.height.saturating_sub(4));
        let width = popup.width.saturating_sub(2).max(1) as usize;
        let height = |line: &Line| line.width().max(1).div_ceil(width);
        let lines = self.lines.iter().map(height).sum();
        self.scroll.fit(lines, popup.height.saturating_sub(2));
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(self.lines.clone())
                .wrap(Wrap { trim: false })
                .scroll((self.scroll.y, 0))
                .block(panel(self.title, true)),
            popup,
        );
    }
}

type HelpSection = (&'static str, &'static [(&'static str, &'static str)]);
/// Asks before doing something that cannot be undone or that removes a safeguard.
pub struct Confirm {
    title: String,
    text: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
}
impl Confirm {
    pub fn new(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
        }
    }
    pub fn key(&self, key: KeyEvent) -> Option<Answer> {
        match key.code {
            KeyCode::Enter => Some(Answer::Yes),
            KeyCode::Esc => Some(Answer::No),
            _ => None,
        }
    }
    pub fn draw(&self, frame: &mut Frame, area: Rect) {
        let popup = centered(area, 60, 7);
        frame.render_widget(Clear, popup);
        let block = panel(&format!(" {} ", self.title), true)
            .title_bottom(Line::from(" Enter yes · Esc no ").style(warning()));
        let text = Paragraph::new(self.text.as_str()).wrap(Wrap { trim: true });
        frame.render_widget(text.block(block.padding(Padding::uniform(1))), popup);
    }
}

pub const HELP: &[HelpSection] = &[
    (
        "Everywhere",
        &[
            ("Tab / Shift+Tab", "Next / previous panel"),
            ("Ctrl+P", "Search all actions"),
            ("F5 / Ctrl+Enter", "Run statement or selection"),
            ("Shift+F5", "Run everything"),
            ("Esc", "Cancel (twice: drop connection)"),
            ("F2", "Connections"),
            ("Alt+W", "Allow or block writes"),
            ("F3", "Refresh tables or scan keys"),
            ("Ctrl+C / Ctrl+V", "Copy / paste"),
            ("Shift+arrows", "Scroll by 1"),
            ("Ctrl/Alt+arrows", "Scroll by 10"),
            ("Ctrl+Q", "Quit"),
        ],
    ),
    (
        "Tables",
        &[
            ("Enter", "View the table"),
            ("/", "Search the list by name"),
            ("E", "Add its query to the editor"),
            ("F6, Alt+1–5", "Rows, columns, indexes, FKs, DDL"),
        ],
    ),
    (
        "Editor",
        &[
            ("Ctrl+A / Z / Y", "Select all / undo / redo"),
            ("Ctrl+Space", "Suggest names; Tab accepts"),
            ("Ctrl+F", "Find; Enter next, ↑ previous"),
            ("Ctrl+R", "Search past queries"),
            ("Enter", "New line"),
        ],
    ),
    (
        "Results",
        &[
            ("Arrows, Home, End", "Select a cell"),
            ("Enter", "Open the full value or error"),
            ("PageUp / PageDown", "Scroll by a page"),
            ("C", "Copy or export rows"),
            ("Space", "Show the whole row"),
            ("S", "Sort by the selected column"),
            ("/", "Filter; SQL condition on tables"),
            ("=", "Keep rows with this value"),
            ("N / P", "Next / previous page of a table"),
            ("[ and ]", "Previous / next result"),
        ],
    ),
    (
        "Redis",
        &[
            ("F4", "Filter keys"),
            ("Shift+F3", "Start a new scan"),
            ("F6, Backspace", "Tree view, up one level"),
            ("F7 / F8", "Sort / reverse order"),
            ("F9", "Filter the loaded values"),
        ],
    ),
    (
        "Good to know",
        &[
            ("Writes", "SQL runs exactly as written"),
            ("Limit", "The grid keeps 10,000 rows"),
            ("Production", "Blocks writes; Alt+W allows them"),
            ("Passwords", "Only saved in the system keyring"),
        ],
    ),
];

#[derive(Default)]
pub struct Help {
    scroll: Scroll,
}
impl Help {
    pub fn key(&mut self, key: KeyEvent) -> bool {
        self.scroll.key(key)
    }
    pub fn mouse(&mut self, mouse: MouseEvent) -> bool {
        self.scroll.mouse(mouse)
    }
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let mut lines = vec![];
        for (title, entries) in HELP {
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.push(Line::from(*title).style(Style::default().fg(ACCENT).bold()));
            for (keys, action) in *entries {
                lines.push(Line::from(vec![
                    Span::raw(format!("{keys:<20} ")),
                    Span::styled(*action, muted()),
                ]));
            }
        }
        let popup = centered(area, 80, lines.len() as u16 + 2);
        self.scroll.fit(lines.len(), popup.height - 2);
        let title = if self.scroll.limit > 0 {
            " Help · ↑↓ / wheel scroll · Esc close "
        } else {
            " Help · Esc close "
        };
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(lines)
                .scroll((self.scroll.y, 0))
                .block(panel(title, true)),
            popup,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn help_fits_the_smallest_terminal() {
        for (_, entries) in HELP {
            for (keys, action) in *entries {
                assert!(keys.width() <= 20, "{keys} is too long");
                assert!(
                    action.width() + 21 <= 53,
                    "{action} is cut off at 55 columns"
                );
            }
        }
    }
}
