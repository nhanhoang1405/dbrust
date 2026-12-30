//! The connection screen: URL, manual fields, and recent connections.

use super::ui::{button, click_text, field, input, panel, selected};
use crate::connection::{History, SavedConnection, manual_url};
use anyhow::{Result, bail};
use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers as M, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{prelude::*, widgets::*};
use ratatui_textarea::TextArea;

const DRIVERS: [&str; 7] = [
    "postgres", "mysql", "sqlite", "redis", "rediss", "valkey", "keydb",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Url,
    Manual,
    History,
    Password,
}
/// What the screen asks the app to do after an input event.
#[derive(Debug, PartialEq, Eq)]
pub enum FormAction {
    None,
    Connect,
    Leave,
}
pub struct ConnectionForm {
    pub mode: Mode,
    /// 0 is the method selector, then each field, then the Connect button.
    pub focus: usize,
    fields: Vec<TextArea<'static>>,
    selected: usize,
    history_state: ListState,
    field_rects: Vec<Rect>,
    tabs: Vec<Rect>,
    action: Rect,
    list: Rect,
}
impl ConnectionForm {
    pub fn new(has_history: bool) -> Self {
        let mut form = Self {
            mode: Mode::Url,
            fields: vec![],
            focus: 1,
            selected: 0,
            history_state: ListState::default(),
            field_rects: vec![],
            tabs: vec![],
            action: Rect::default(),
            list: Rect::default(),
        };
        form.set_mode(if has_history {
            Mode::History
        } else {
            Mode::Url
        });
        form
    }
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.focus = 1;
        self.fields = match mode {
            Mode::Url => vec![input("", true)],
            Mode::Manual => ["postgres", "localhost", "", "", "", ""]
                .iter()
                .enumerate()
                .map(|(i, v)| input(v, i == 5))
                .collect(),
            Mode::History => vec![],
            Mode::Password => vec![input("", true)],
        };
    }
    fn slots(&self) -> usize {
        if self.mode == Mode::History {
            3
        } else {
            self.fields.len() + 2
        }
    }
    fn cycle_mode(&mut self, backwards: bool) {
        let n = match self.mode {
            Mode::Url => 0,
            Mode::Manual => 1,
            _ => 2,
        };
        self.set_mode(
            [Mode::Url, Mode::Manual, Mode::History][(n + if backwards { 2 } else { 1 }) % 3],
        );
    }
    fn value(&self, i: usize) -> &str {
        &self.fields[i].lines()[0]
    }
    pub fn active_text(&mut self) -> Option<&mut TextArea<'static>> {
        self.fields.get_mut(self.focus.wrapping_sub(1))
    }
    /// The URL to connect to, or `None` after asking for the saved connection's password.
    pub fn url(&mut self, history: &History) -> Result<Option<String>> {
        Ok(Some(match self.mode {
            Mode::Url => self.value(0).trim().to_string(),
            Mode::Manual => manual_url(
                self.value(0).trim(),
                self.value(1).trim(),
                self.value(2).trim(),
                self.value(3).trim(),
                self.value(4),
                self.value(5),
            )?,
            Mode::History => {
                let Some(saved) = history.entries.get(self.selected) else {
                    bail!("No saved connections yet");
                };
                if saved.needs_password {
                    self.set_mode(Mode::Password);
                    return Ok(None);
                }
                saved.url.clone()
            }
            Mode::Password => self.saved(history)?.with_password(self.value(0))?,
        }))
    }
    fn saved<'a>(&self, history: &'a History) -> Result<&'a SavedConnection> {
        history
            .entries
            .get(self.selected)
            .ok_or_else(|| anyhow::anyhow!("Select a saved connection"))
    }
    pub fn key(&mut self, key: KeyEvent, saved: usize, can_leave: bool) -> FormAction {
        let last = self.slots() - 1;
        match key.code {
            KeyCode::Esc if can_leave => return FormAction::Leave,
            KeyCode::Esc => {
                if self.mode == Mode::Password {
                    self.set_mode(Mode::History);
                }
            }
            KeyCode::F(2) => self.cycle_mode(false),
            KeyCode::Tab | KeyCode::BackTab => {
                let back = key.code == KeyCode::BackTab || key.modifiers.contains(M::SHIFT);
                self.focus = (self.focus + if back { last } else { 1 }) % (last + 1);
            }
            KeyCode::Left | KeyCode::Right if self.focus == 0 => {
                self.cycle_mode(key.code == KeyCode::Left);
                self.focus = 0;
            }
            KeyCode::Left | KeyCode::Right if self.mode == Mode::Manual && self.focus == 1 => {
                let n = DRIVERS.len();
                let i = DRIVERS
                    .iter()
                    .position(|v| *v == self.value(0))
                    .unwrap_or(0);
                let step = if key.code == KeyCode::Left { n - 1 } else { 1 };
                self.fields[0] = input(DRIVERS[(i + step) % n], false);
            }
            KeyCode::Enter if self.focus == 0 => self.focus = 1,
            KeyCode::Enter => {
                if self.focus >= self.fields.len() || self.mode != Mode::Manual {
                    return FormAction::Connect;
                }
                self.focus += 1;
            }
            KeyCode::Up if self.mode == Mode::History => {
                self.selected = self.selected.saturating_sub(1)
            }
            KeyCode::Down if self.mode == Mode::History => {
                self.selected = (self.selected + 1).min(saved.saturating_sub(1))
            }
            KeyCode::Up => self.focus = self.focus.saturating_sub(1),
            KeyCode::Down => self.focus = (self.focus + 1).min(last),
            _ => {
                if let Some(field) = self.active_text() {
                    field.input(key);
                }
            }
        }
        FormAction::None
    }
    pub fn mouse(&mut self, mouse: MouseEvent, saved: usize) -> FormAction {
        let point = Position::new(mouse.column, mouse.row);
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            if let Some(i) = self.tabs.iter().position(|r| r.contains(point)) {
                self.set_mode([Mode::Url, Mode::Manual, Mode::History][i]);
            } else if let Some(i) = self.field_rects.iter().position(|r| r.contains(point)) {
                self.focus = i + 1;
                click_text(&mut self.fields[i], self.field_rects[i], point);
            } else if self.action.contains(point) {
                return FormAction::Connect;
            } else if self.mode == Mode::History && self.list.contains(point) {
                self.focus = 1;
                self.selected = (self.history_state.offset()
                    + mouse.row.saturating_sub(self.list.y + 1) as usize)
                    .min(saved.saturating_sub(1));
            }
        } else if self.mode == Mode::History {
            match mouse.kind {
                MouseEventKind::ScrollUp => self.selected = self.selected.saturating_sub(1),
                MouseEventKind::ScrollDown => {
                    self.selected = (self.selected + 1).min(saved.saturating_sub(1))
                }
                _ => {}
            }
        }
        FormAction::None
    }
    pub fn draw(&mut self, frame: &mut Frame, area: Rect, history: &History, busy: bool) {
        let outer = super::ui::centered(area, 88, 27);
        frame.render_widget(panel(" Connect to a database ", true), outer);
        let [methods, body, action] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(3),
        ])
        .areas(outer.inner(Margin::new(2, 1)));
        self.tabs = Layout::horizontal([Constraint::Ratio(1, 3); 3])
            .split(methods)
            .to_vec();
        let active = match self.mode {
            Mode::Url => 0,
            Mode::Manual => 1,
            Mode::History | Mode::Password => 2,
        };
        for (i, label) in ["Connection URL", "Manual fields", "Recent connections"]
            .iter()
            .enumerate()
        {
            button(frame, self.tabs[i], label, i == active);
        }
        self.field_rects.clear();
        if self.mode == Mode::History {
            self.draw_history(frame, body, history);
        } else {
            self.draw_fields(frame, body);
        }
        self.action = action;
        let label = if busy {
            "Connecting…"
        } else {
            "Connect  ↵"
        };
        button(frame, action, label, self.focus == self.slots() - 1);
    }
    fn draw_history(&mut self, frame: &mut Frame, area: Rect, history: &History) {
        self.list = area;
        let items = history
            .entries
            .iter()
            .map(|e| ListItem::new(e.url.as_str()))
            .collect::<Vec<_>>();
        self.history_state
            .select((!items.is_empty()).then_some(self.selected));
        frame.render_stateful_widget(
            List::new(items)
                .block(panel(" Select a saved connection ", self.focus == 1))
                .highlight_style(selected())
                .highlight_symbol("› "),
            area,
            &mut self.history_state,
        );
        if history.entries.is_empty() {
            frame.render_widget(
                Paragraph::new("No saved connections. Choose URL or Manual with F2."),
                area.inner(Margin::new(2, 2)),
            );
        }
    }
    fn draw_fields(&mut self, frame: &mut Frame, area: Rect) {
        let labels: &[&str] = match self.mode {
            Mode::Manual => &[
                "Driver ←→ (SQL / Redis / Valkey / KeyDB)",
                "Host",
                "Port (blank = default)",
                "Database / SQLite file path",
                "Username",
                "Password",
            ],
            Mode::Password => &["Password for selected connection"],
            _ => &["URL (masked; e.g. postgres://user:password@localhost/db or sqlite::memory:)"],
        };
        self.field_rects = if self.mode == Mode::Manual {
            Layout::vertical([Constraint::Length(3); 3])
                .split(area)
                .iter()
                .flat_map(|row| {
                    Layout::horizontal([Constraint::Percentage(50); 2])
                        .split(*row)
                        .to_vec()
                })
                .collect()
        } else {
            vec![Rect::new(area.x, area.y, area.width, 3)]
        };
        for (i, label) in labels.iter().enumerate() {
            field(
                frame,
                self.field_rects[i],
                &mut self.fields[i],
                label,
                self.focus == i + 1,
            );
        }
    }
}
