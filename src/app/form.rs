//! The connection screen: URL, manual fields, and recent connections.

use super::ui::{button, click_text, field, input, muted, panel, selected, warning};
use crate::connection::{History, Options, SavedConnection, manual_url};
use anyhow::{Context, Result};
use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers as M, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{prelude::*, widgets::*};
use ratatui_textarea::TextArea;

const DRIVERS: [&str; 7] = [
    "postgres", "mysql", "sqlite", "redis", "rediss", "valkey", "keydb",
];

const MANUAL_FIELDS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Url,
    Manual,
    History,
    /// Asks for the password of the selected saved connection.
    Password,
    /// Changes the selected saved connection.
    Edit,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Toggle {
    Production,
    SavePassword,
    KeepHistory,
}
impl Toggle {
    fn label(self) -> &'static str {
        match self {
            Self::Production => "Production",
            Self::SavePassword => "Save password",
            Self::KeepHistory => "Keep history",
        }
    }
    fn of(self, options: &mut Options) -> &mut bool {
        match self {
            Self::Production => &mut options.production,
            Self::SavePassword => &mut options.save_password,
            Self::KeepHistory => &mut options.keep_history,
        }
    }
}
/// What the screen asks the app to do after an input event.
#[derive(Debug, PartialEq, Eq)]
pub enum FormAction {
    None,
    Connect,
    Leave,
    /// Replace the saved connection at this index.
    Save(usize, SavedConnection),
    Delete(usize),
    Invalid(String),
}
pub struct Request {
    pub saved: SavedConnection,
    /// Includes the password. `None` when it has to come from the system keyring.
    pub url: Option<String>,
}
pub struct ConnectionForm {
    pub mode: Mode,
    /// 0 is the method selector, then each field and toggle, then the action button.
    pub focus: usize,
    fields: Vec<TextArea<'static>>,
    options: Options,
    selected: usize,
    /// Delete was pressed once for the selected connection.
    deleting: bool,
    history_state: ListState,
    field_rects: Vec<Rect>,
    toggle_rects: Vec<Rect>,
    tabs: Vec<Rect>,
    action: Rect,
    list: Rect,
}
impl ConnectionForm {
    pub fn new(has_history: bool) -> Self {
        let mut form = Self {
            mode: Mode::Url,
            fields: vec![],
            options: Options::default(),
            focus: 1,
            selected: 0,
            deleting: false,
            history_state: ListState::default(),
            field_rects: vec![],
            toggle_rects: vec![],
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
    /// Fills in a connection URL given on the command line.
    pub fn with_url(url: &str) -> Self {
        let mut form = Self::new(false);
        form.fields[0] = input(url, true);
        form
    }
    /// Selects a saved connection.
    pub fn with_saved(index: usize) -> Self {
        let mut form = Self::new(true);
        form.selected = index;
        form
    }
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.focus = 1;
        self.deleting = false;
        self.options = Options::default();
        self.fields = match mode {
            Mode::Url => vec![input("", true), input("", false)],
            Mode::Manual => ["postgres", "localhost", "", "", "", "", ""]
                .iter()
                .enumerate()
                .map(|(i, v)| input(v, i == 5))
                .collect(),
            Mode::Password => vec![input("", true)],
            Mode::History | Mode::Edit => vec![],
        };
    }
    /// Asks for the password of the selected connection.
    pub fn ask_password(&mut self, history: &History) {
        self.set_mode(Mode::Password);
        if let Some(saved) = history.entries.get(self.selected) {
            self.options = saved.options;
        }
    }
    fn edit(&mut self, saved: &SavedConnection) {
        self.set_mode(Mode::Edit);
        self.fields = vec![input(&saved.url, false), input(&saved.name, false)];
        self.options = saved.options;
        self.focus = 2;
    }
    fn toggles(&self) -> &'static [Toggle] {
        match self.mode {
            Mode::History => &[],
            Mode::Password => &[Toggle::SavePassword],
            Mode::Url | Mode::Manual | Mode::Edit => &[
                Toggle::Production,
                Toggle::SavePassword,
                Toggle::KeepHistory,
            ],
        }
    }
    /// The toggle that has keyboard focus.
    fn focused_toggle(&self) -> Option<Toggle> {
        let i = self.focus.checked_sub(self.fields.len() + 1)?;
        self.toggles().get(i).copied()
    }
    fn flip(&mut self, toggle: Toggle) {
        let value = toggle.of(&mut self.options);
        *value = !*value;
    }
    fn slots(&self) -> usize {
        if self.mode == Mode::History {
            3
        } else {
            self.fields.len() + self.toggles().len() + 2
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
    /// What to connect to, or `None` after asking for the saved connection's password.
    pub fn request(&mut self, history: &History) -> Result<Option<Request>> {
        let (url, name) = match self.mode {
            Mode::Url => (self.value(0).trim().to_string(), self.value(1)),
            Mode::Manual => (
                manual_url(
                    self.value(0).trim(),
                    self.value(1).trim(),
                    self.value(2).trim(),
                    self.value(3).trim(),
                    self.value(4),
                    self.value(5),
                )?,
                self.value(6),
            ),
            Mode::Password => {
                let mut saved = self.saved(history)?.clone();
                let url = saved.with_password(self.value(0))?;
                saved.options.save_password = self.options.save_password;
                return Ok(Some(Request {
                    saved,
                    url: Some(url),
                }));
            }
            Mode::History | Mode::Edit => {
                let saved = self.saved(history)?.clone();
                let url = (!saved.needs_password).then(|| saved.url.clone());
                if url.is_none() && !saved.options.save_password {
                    self.ask_password(history);
                    return Ok(None);
                }
                return Ok(Some(Request { saved, url }));
            }
        };
        let saved = SavedConnection {
            name: name.trim().into(),
            options: self.options,
            ..SavedConnection::from_url(&url)?
        };
        Ok(Some(Request {
            saved: history.merge(saved),
            url: Some(url),
        }))
    }
    fn saved<'a>(&self, history: &'a History) -> Result<&'a SavedConnection> {
        history
            .entries
            .get(self.selected)
            .context("No saved connections yet")
    }
    /// The edited connection, which keeps asking for a password if it did before.
    fn edited(&self, history: &History) -> Result<FormAction> {
        let old = self.saved(history)?;
        let mut saved = SavedConnection::from_url(self.value(0).trim())?;
        saved.needs_password |= old.needs_password;
        saved.name = self.value(1).trim().into();
        saved.options = self.options;
        Ok(FormAction::Save(self.selected, saved))
    }
    /// Runs the main button of the current screen.
    fn submit(&self, history: &History) -> FormAction {
        if self.mode == Mode::Edit {
            self.edited(history)
                .unwrap_or_else(|e| FormAction::Invalid(e.to_string()))
        } else {
            FormAction::Connect
        }
    }
    pub fn key(&mut self, key: KeyEvent, history: &History, can_leave: bool) -> FormAction {
        let last = self.slots() - 1;
        if self.mode == Mode::History && self.focus == 1 {
            let deleting = std::mem::take(&mut self.deleting);
            match (key.code, history.entries.get(self.selected)) {
                (KeyCode::Enter, _) if deleting => return FormAction::Delete(self.selected),
                (KeyCode::Esc, _) if deleting => return FormAction::None,
                (KeyCode::Delete, Some(_)) => self.deleting = true,
                (KeyCode::Char('e' | 'E'), Some(saved)) => self.edit(saved),
                (KeyCode::Up, _) => self.select(self.selected.saturating_sub(1), history),
                (KeyCode::Down, _) => self.select(self.selected + 1, history),
                _ => return self.common_key(key, history, can_leave, last),
            }
            return FormAction::None;
        }
        self.common_key(key, history, can_leave, last)
    }
    fn common_key(
        &mut self,
        key: KeyEvent,
        history: &History,
        can_leave: bool,
        last: usize,
    ) -> FormAction {
        match key.code {
            KeyCode::Esc if matches!(self.mode, Mode::Password | Mode::Edit) => {
                self.set_mode(Mode::History)
            }
            KeyCode::Esc if can_leave => return FormAction::Leave,
            KeyCode::Esc => {}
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
            KeyCode::Char(' ') if self.focused_toggle().is_some() => {
                if let Some(toggle) = self.focused_toggle() {
                    self.flip(toggle);
                }
            }
            KeyCode::Enter if self.focus == 0 => self.focus = 1,
            // The optional fields after the password do not need a visit.
            KeyCode::Enter if self.mode == Mode::Manual && self.focus < MANUAL_FIELDS => {
                self.focus += 1
            }
            KeyCode::Enter => return self.submit(history),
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
    fn select(&mut self, index: usize, history: &History) {
        self.selected = index.min(history.entries.len().saturating_sub(1));
        self.deleting = false;
    }
    pub fn mouse(&mut self, mouse: MouseEvent, history: &History) -> FormAction {
        let point = Position::new(mouse.column, mouse.row);
        let at = |rects: &[Rect]| rects.iter().position(|r| r.contains(point));
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            if let Some(i) = at(&self.tabs) {
                self.set_mode([Mode::Url, Mode::Manual, Mode::History][i]);
            } else if let Some(i) = at(&self.field_rects) {
                self.focus = i + 1;
                click_text(&mut self.fields[i], self.field_rects[i], point);
            } else if let Some(i) = at(&self.toggle_rects) {
                self.focus = self.fields.len() + 1 + i;
                self.flip(self.toggles()[i]);
            } else if self.action.contains(point) {
                return self.submit(history);
            } else if self.mode == Mode::History && self.list.contains(point) {
                self.focus = 1;
                let row = mouse.row.saturating_sub(self.list.y + 1) as usize;
                self.select(self.history_state.offset() + row, history);
            }
        } else if self.mode == Mode::History {
            match mouse.kind {
                MouseEventKind::ScrollUp => self.select(self.selected.saturating_sub(1), history),
                MouseEventKind::ScrollDown => self.select(self.selected + 1, history),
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
            Mode::History | Mode::Password | Mode::Edit => 2,
        };
        for (i, label) in ["Connection URL", "Manual fields", "Recent connections"]
            .iter()
            .enumerate()
        {
            button(frame, self.tabs[i], label, i == active);
        }
        self.field_rects.clear();
        self.toggle_rects.clear();
        if self.mode == Mode::History {
            self.draw_history(frame, body, history);
        } else {
            self.draw_fields(frame, body);
        }
        self.action = action;
        let label = match self.mode {
            _ if busy => "Connecting…",
            Mode::Edit => "Save  ↵",
            _ => "Connect  ↵",
        };
        button(frame, action, label, self.focus == self.slots() - 1);
    }
    fn draw_history(&mut self, frame: &mut Frame, area: Rect, history: &History) {
        self.list = area;
        let items = history
            .entries
            .iter()
            .map(|e| {
                let mut spans = vec![];
                if e.options.production {
                    spans.push(Span::styled("PRODUCTION", warning()));
                    spans.push(" ".into());
                }
                if e.name.is_empty() {
                    spans.push(e.url.as_str().into());
                } else {
                    spans.push(e.name.as_str().bold());
                    spans.push(Span::styled(format!("  {}", e.url), muted()));
                }
                ListItem::new(Line::from(spans))
            })
            .collect::<Vec<_>>();
        self.history_state
            .select((!items.is_empty()).then_some(self.selected));
        let mut block = panel(" Saved · E edit · Del delete ", self.focus == 1);
        if self.deleting {
            block = block.title_bottom(
                Line::from(" Delete this connection? Enter yes · Esc no ").style(warning()),
            );
        }
        frame.render_stateful_widget(
            List::new(items)
                .block(block)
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
        const NAME: &str = "Name (optional)";
        let labels: &[&str] = match self.mode {
            Mode::Manual => &[
                "Driver ←→ (SQL / Redis / Valkey / KeyDB)",
                "Host",
                "Port (blank = default)",
                "Database / SQLite file path",
                "Username",
                "Password",
                NAME,
            ],
            Mode::Password => &["Password for selected connection"],
            Mode::Edit => &["URL (a password is not saved here)", NAME],
            Mode::Url | Mode::History => &[
                "URL (masked; e.g. postgres://user:password@localhost/db or sqlite::memory:)",
                NAME,
            ],
        };
        let manual = self.mode == Mode::Manual;
        let rows = Layout::vertical([Constraint::Length(3); 4]).split(area);
        self.field_rects = if manual {
            rows[..3]
                .iter()
                .flat_map(|row| {
                    Layout::horizontal([Constraint::Percentage(50); 2])
                        .split(*row)
                        .to_vec()
                })
                .chain([rows[3]])
                .collect()
        } else {
            rows[..self.fields.len()].to_vec()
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
        let mut x = area.x;
        let y = self.field_rects.last().map_or(area.y, |r| r.bottom());
        for (i, toggle) in self.toggles().iter().enumerate() {
            let mark = if *toggle.of(&mut self.options) {
                "x"
            } else {
                " "
            };
            let label = format!("[{mark}] {}", toggle.label());
            let rect = Rect::new(x, y, label.len() as u16, 1).intersection(area);
            let style = if self.focus == self.fields.len() + 1 + i {
                selected()
            } else {
                Style::default()
            };
            frame.render_widget(Paragraph::new(label).style(style), rect);
            self.toggle_rects.push(rect);
            x = rect.right() + 2;
        }
        if self.focused_toggle().is_some() && y + 2 < area.bottom() {
            let hint = match self.focused_toggle() {
                Some(Toggle::Production) => {
                    "Read-only until you allow writes with Alt+W. Space changes this."
                }
                Some(Toggle::KeepHistory) => {
                    "Keeps the editor text and past queries on this computer. Space changes this."
                }
                _ => "Keeps the password in the system keyring. Space changes this.",
            };
            let rect = Rect::new(area.x, y + 1, area.width, area.bottom() - y - 1);
            let hint = Paragraph::new(hint).style(muted());
            frame.render_widget(hint.wrap(Wrap { trim: true }), rect);
        }
    }
}
