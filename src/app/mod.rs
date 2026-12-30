//! The application shell: it routes input, runs database work, and lays out the screens.

mod form;
mod grid;
mod popups;
mod redis_panel;
mod tables;
#[cfg(test)]
mod tests;
mod ui;

use crate::{
    connection::{History, SavedConnection},
    db::{Database, QueryResult, TableName},
    redis_browser::{BrowserEntry, BrowserSnapshot, KeyFilter},
    schema::TableView,
};
use anyhow::Result;
use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers as M, MouseButton, MouseEvent, MouseEventKind,
};
use form::{ConnectionForm, FormAction};
use grid::Grid;
use popups::{Help, Viewer};
use ratatui::{prelude::*, widgets::*};
use ratatui_textarea::{CursorMove, TextArea};
use redis_panel::{Control, FilterAction, FilterForm, RedisPanel};
use std::{sync::Arc, time::Duration};
use tables::TableBrowser;
use tokio::sync::{Mutex, mpsc};
use ui::{ACCENT, button, centered, click_text, field, input, muted, panel, selected_text};

type Db = Arc<Mutex<Database>>;

enum Message {
    Connected(Result<(Database, Vec<TableName>)>, SavedConnection),
    Queried(Result<QueryResult>),
    Tables(Result<(Vec<TableName>, String, BrowserSnapshot)>),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Browser,
    Editor,
    Results,
}
impl Focus {
    const ALL: [Self; 3] = [Self::Browser, Self::Editor, Self::Results];
    fn after(self, step: usize) -> Self {
        Self::ALL[(self as usize + step) % 3]
    }
}
enum Popup {
    Value(Viewer),
    Filters(Box<FilterForm>),
    Find(Box<TextArea<'static>>),
}

pub struct App {
    history: History,
    clipboard: crate::clipboard::TextClipboard,
    form: ConnectionForm,
    /// The connection screen is open.
    connecting: bool,
    db: Option<Db>,
    label: String,
    focus: Focus,
    tables: TableBrowser,
    /// Present while connected to a Redis-compatible server, in place of `tables`.
    redis: Option<RedisPanel>,
    editor: TextArea<'static>,
    grid: Grid,
    /// The table or key shown in the results panel.
    active_object: String,
    popup: Option<Popup>,
    /// Opens above any other popup.
    help: Option<Help>,
    status: String,
    busy: bool,
    quit: bool,
    tx: mpsc::UnboundedSender<Message>,
    rx: mpsc::UnboundedReceiver<Message>,
    panes: [Rect; 3],
    buttons: [Rect; 4],
}
impl App {
    pub fn new(history: History) -> Self {
        let form = ConnectionForm::new(!history.entries.is_empty());
        let status = history
            .warning()
            .unwrap_or_else(|| "Welcome. Choose a connection method. F1 for help.".into());
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            history,
            clipboard: crate::clipboard::TextClipboard::default(),
            form,
            connecting: true,
            db: None,
            label: String::new(),
            focus: Focus::Editor,
            tables: TableBrowser::default(),
            redis: None,
            editor: input("SELECT 1 AS hello;", false),
            grid: Grid::default(),
            active_object: String::new(),
            popup: None,
            help: None,
            status,
            busy: false,
            quit: false,
            tx,
            rx,
            panes: [Rect::default(); 3],
            buttons: [Rect::default(); 4],
        }
    }
    pub fn should_quit(&self) -> bool {
        self.quit
    }
    pub fn busy(&self) -> bool {
        self.busy
    }

    // --- Background work ---

    /// Applies finished background work and reports whether anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(message) = self.rx.try_recv() {
            changed = true;
            self.busy = false;
            match message {
                Message::Connected(Ok((db, tables)), saved) => self.connected(db, tables, saved),
                Message::Connected(Err(e), _) => self.status = format!("Connection failed: {e}"),
                Message::Queried(Ok(result)) => self.show_result(result),
                Message::Queried(Err(e)) => {
                    self.grid.fail(e.to_string());
                    self.status = "Query failed. Earlier statements may have executed.".into();
                }
                Message::Tables(Ok((tables, summary, snapshot))) => {
                    if let Some(redis) = &mut self.redis {
                        redis.set_snapshot(snapshot);
                        self.status = summary;
                    } else {
                        self.tables.set_tables(tables);
                        self.status = "Table list refreshed.".into();
                    }
                }
                Message::Tables(Err(e)) => self.status = format!("Cannot list tables: {e}"),
            }
        }
        changed
    }
    fn connected(&mut self, db: Database, tables: Vec<TableName>, saved: SavedConnection) {
        let redis = db.is_redis();
        if redis || self.redis.is_some() {
            self.editor = input(if redis { "PING" } else { "SELECT 1 AS hello;" }, false);
        }
        self.redis = redis.then(|| RedisPanel::new(db.redis_snapshot()));
        self.tables = TableBrowser::new(if redis { vec![] } else { tables });
        self.db = Some(Arc::new(Mutex::new(db)));
        self.grid = Grid {
            wide_last_column: redis,
            ..Default::default()
        };
        self.active_object.clear();
        self.popup = None;
        self.label = saved.url.clone();
        self.connecting = false;
        self.form = ConnectionForm::new(true); // Discard in-memory password input.
        self.status = match self.history.remember(saved) {
            Ok(()) => String::new(),
            Err(e) => format!("Could not save connection history: {e}"),
        };
    }
    fn show_result(&mut self, mut result: QueryResult) {
        self.status = format!(
            "{} rows · {} affected · {} ms · {} statement(s){}",
            result.rows.len(),
            result.affected,
            result.elapsed_ms,
            result.statements,
            if result.truncated {
                " · preview limited"
            } else {
                ""
            }
        );
        if let Some(redis) = &mut self.redis {
            redis.clear_value();
            if !self.active_object.is_empty() {
                redis.inspect(&mut result);
            }
        }
        self.grid.show(result);
    }
    fn connect(&mut self) -> Result<()> {
        if self.busy {
            return Ok(());
        }
        let Some(raw) = self.form.url(&self.history)? else {
            self.status = "Enter the password for the selected connection.".into();
            return Ok(());
        };
        let saved = SavedConnection::from_url(&raw)?;
        self.busy = true;
        self.status = "Connecting… (15 second timeout)".into();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let outcome = tokio::time::timeout(Duration::from_secs(15), async {
                let mut db = Database::connect(&raw).await?;
                let tables = db.tables().await?;
                Ok((db, tables))
            })
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Connection timed out")));
            let _ = tx.send(Message::Connected(outcome, saved));
        });
        Ok(())
    }
    fn try_connect(&mut self) {
        if let Err(e) = self.connect() {
            self.status = e.to_string();
        }
    }
    /// The database, when it is connected and nothing else is running.
    fn idle_db(&self) -> Option<Db> {
        if self.busy { None } else { self.db.clone() }
    }
    fn run_query(&mut self) {
        let Some(db) = self.idle_db() else {
            return;
        };
        self.tables.view = TableView::Records;
        self.active_object.clear();
        if let Some(redis) = &mut self.redis {
            redis.clear_value();
        }
        let sql = self.editor.lines().join("\n");
        self.busy = true;
        self.status = "Executing… You can keep editing.".into();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = db.lock().await.execute(&sql).await;
            let _ = tx.send(Message::Queried(result));
        });
    }
    /// Reloads the table list, or continues a Redis scan. `restart` starts that scan over.
    fn refresh(&mut self, restart: bool) {
        let Some(db) = self.idle_db() else {
            return;
        };
        self.busy = true;
        self.status = if self.redis.is_some() {
            "Scanning keys…"
        } else {
            "Refreshing tables…"
        }
        .into();
        let filter = match &self.redis {
            Some(redis) => redis.filter.clone(),
            None => KeyFilter::default(),
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let mut db = db.lock().await;
            let result = match db.configure_redis(filter, restart) {
                Ok(()) => db
                    .tables()
                    .await
                    .map(|tables| (tables, db.browser_summary(), db.redis_snapshot())),
                Err(e) => Err(e),
            };
            let _ = tx.send(Message::Tables(result));
        });
    }
    /// Loads the selected table or key without touching the editor.
    fn preview(&mut self) {
        if self.busy {
            return;
        }
        let (table, what) = if let Some(redis) = &mut self.redis {
            match redis.entries().get(redis.list.selected).cloned() {
                Some(BrowserEntry::Folder(prefix, _)) => {
                    redis.open_namespace(prefix);
                    return;
                }
                Some(BrowserEntry::Key(key)) => {
                    redis.clear_value();
                    let table = TableName {
                        schema: String::new(),
                        name: key.label,
                    };
                    (Some(table), "Value")
                }
                None => (None, ""),
            }
        } else {
            (self.tables.selected().cloned(), self.tables.view.label())
        };
        let Some(table) = table else {
            self.status = "Select a table or key first.".into();
            return;
        };
        let Some(db) = self.idle_db() else {
            return;
        };
        self.active_object = table.label();
        self.busy = true;
        self.status = format!("Loading {} · {what}…", self.active_object);
        self.grid.clear();
        let tx = self.tx.clone();
        let view = self.tables.view;
        tokio::spawn(async move {
            let result = db.lock().await.inspect(&table, view).await;
            let _ = tx.send(Message::Queried(result));
        });
    }
    fn show_view(&mut self, view: TableView) {
        if self.busy || self.redis.is_some() {
            return;
        }
        if self.tables.tables.is_empty() {
            self.status = "Select a table first.".into();
            return;
        }
        self.tables.view = view;
        self.preview();
    }
    /// Adds the selected table's preview query after the existing SQL. Ctrl+Z removes it.
    fn edit_preview_query(&mut self) {
        let Some(table) = self.tables.selected() else {
            self.status = "Select a table first.".into();
            return;
        };
        let query = table.preview_sql(self.label.starts_with("mysql:"));
        self.editor.cancel_selection();
        self.editor.move_cursor(CursorMove::Bottom);
        self.editor.move_cursor(CursorMove::End);
        let empty = self.editor.lines().iter().all(|l| l.trim().is_empty());
        self.editor
            .insert_str(if empty { query } else { format!("\n\n{query}") });
        self.focus = Focus::Editor;
        self.status = "Preview query added to the editor. Ctrl+Z removes it.".into();
    }

    // --- Text and clipboard ---

    /// The text field that currently receives typing.
    fn active_text(&mut self) -> Option<&mut TextArea<'static>> {
        if self.help.is_some() {
            return None;
        }
        match &mut self.popup {
            Some(Popup::Value(_)) => None,
            Some(Popup::Find(text)) => Some(text),
            Some(Popup::Filters(form)) => form.active_text(),
            None if self.connecting => self.form.active_text(),
            None if self.focus == Focus::Editor => Some(&mut self.editor),
            None => None,
        }
    }
    pub fn paste(&mut self, value: &str) {
        let multiline = !self.connecting && self.popup.is_none();
        if let Some(text) = self.active_text() {
            if multiline {
                text.insert_str(value);
            } else {
                text.insert_str(value.replace(['\r', '\n'], ""));
            }
        }
    }
    fn copy_text(&mut self) -> Option<String> {
        if let Some(text) = self.active_text() {
            return Some(selected_text(text));
        }
        if self.help.is_some() || self.connecting {
            return None;
        }
        match (&self.popup, self.focus) {
            (Some(Popup::Value(viewer)), _) => Some(viewer.text.clone()),
            (Some(_), _) => None,
            (None, Focus::Browser) => match &self.redis {
                Some(redis) => redis.entries().get(redis.list.selected).map(|e| match e {
                    BrowserEntry::Folder(name, _) => name.clone(),
                    BrowserEntry::Key(key) => key.name.clone(),
                }),
                None => self.tables.selected().map(TableName::label),
            },
            (None, _) => self.result_text(),
        }
    }
    fn result_text(&self) -> Option<String> {
        let document = self.redis.as_ref().and_then(RedisPanel::document);
        match document {
            Some(document) if self.grid.error.is_none() => Some(document.clone()),
            _ => self.grid.selected_text(),
        }
    }

    // --- Input ---

    pub fn key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(M::CONTROL)
            && let KeyCode::Char(c) = key.code
            && self.control_key(c.to_ascii_lowercase())
        {
            return;
        }
        if key.code == KeyCode::F(1) {
            self.help = match self.help {
                Some(_) => None,
                None => Some(Help::default()),
            };
        } else if let Some(help) = &mut self.help {
            if help.key(key) {
                self.help = None;
            }
        } else if self.connecting {
            if !self.busy {
                let saved = self.history.entries.len();
                let action = self.form.key(key, saved, self.db.is_some());
                self.form_action(action);
            }
        } else if self.popup.is_some() {
            self.popup_key(key);
        } else {
            self.workspace_key(key);
        }
    }
    /// Handles Ctrl+letter shortcuts that work on every screen.
    fn control_key(&mut self, c: char) -> bool {
        match c {
            'q' => self.quit = true,
            'c' => match self.copy_text() {
                Some(text) => self.clipboard.copy(text),
                None => self.status = "Select a cell, key, or text field to copy.".into(),
            },
            'v' if self.active_text().is_none() => {
                self.status = "Focus an editor or filter text field to paste.".into()
            }
            'v' => match self.clipboard.paste() {
                Ok(text) => {
                    self.paste(&text);
                    self.status = "Pasted from clipboard.".into();
                }
                Err(e) => self.status = e.to_string(),
            },
            'a' | 'z' | 'y' => {
                let Some(text) = self.active_text() else {
                    return false;
                };
                match c {
                    'a' => text.select_all(),
                    'z' => {
                        text.undo();
                    }
                    _ => {
                        text.redo();
                    }
                }
            }
            _ => return false,
        }
        true
    }
    fn form_action(&mut self, action: FormAction) {
        match action {
            FormAction::None => {}
            FormAction::Connect => self.try_connect(),
            FormAction::Leave => {
                self.connecting = false;
                self.status.clear();
            }
        }
    }
    fn popup_key(&mut self, key: KeyEvent) {
        match &mut self.popup {
            Some(Popup::Value(viewer)) => {
                if viewer.key(key) {
                    self.popup = None;
                }
            }
            Some(Popup::Filters(form)) => {
                let action = form.key(key);
                self.filter_action(action);
            }
            Some(Popup::Find(text)) => match key.code {
                KeyCode::Esc => self.popup = None,
                KeyCode::Enter => {
                    let query = text.lines()[0].clone();
                    self.popup = None;
                    if let Some(redis) = &mut self.redis {
                        redis.find_value(&query, &mut self.grid);
                    }
                }
                _ => {
                    text.input(key);
                }
            },
            None => {}
        }
    }
    fn filter_action(&mut self, action: FilterAction) {
        match action {
            FilterAction::None => {}
            FilterAction::Cancel => self.popup = None,
            FilterAction::Invalid(message) => self.status = message,
            FilterAction::Apply(filter) => self.set_redis_filter(filter),
            FilterAction::Reset => self.set_redis_filter(KeyFilter::default()),
        }
    }
    fn set_redis_filter(&mut self, filter: KeyFilter) {
        if self.busy {
            return;
        }
        self.popup = None;
        if let Some(redis) = &mut self.redis {
            redis.set_filter(filter);
            self.refresh(true);
        }
    }
    fn redis_control(&mut self, control: Control) {
        let Some(redis) = &mut self.redis else {
            return;
        };
        match control {
            Control::Filter(focus) if !self.busy => {
                self.popup = Some(Popup::Filters(Box::new(FilterForm::new(
                    &redis.filter,
                    focus,
                ))))
            }
            Control::Filter(_) => {}
            Control::ClearFilters => self.set_redis_filter(KeyFilter::default()),
            Control::More => self.refresh(false),
            Control::Rescan => self.refresh(true),
            Control::Tree => redis.toggle_tree(),
            Control::Sort => redis.next_sort(),
            Control::Order => redis.reverse_order(),
            Control::Find => {
                self.popup = Some(Popup::Find(Box::new(input(&redis.value_query, false))))
            }
        }
    }
    fn workspace_key(&mut self, key: KeyEvent) {
        let shift = key.modifiers.contains(M::SHIFT);
        if self.redis.is_some() {
            let control = match key.code {
                KeyCode::F(3) if shift => Some(Control::Rescan),
                KeyCode::F(4) => Some(Control::Filter(0)),
                KeyCode::F(6) => Some(Control::Tree),
                KeyCode::F(7) => Some(Control::Sort),
                KeyCode::F(8) => Some(Control::Order),
                KeyCode::F(9) => Some(Control::Find),
                _ => None,
            };
            if let Some(control) = control {
                return self.redis_control(control);
            }
        } else {
            match key.code {
                KeyCode::F(6) => {
                    return self.show_view(self.tables.view_after(if shift { 4 } else { 1 }));
                }
                KeyCode::Char(c @ '1'..='5')
                    if self.focus != Focus::Editor || key.modifiers.contains(M::ALT) =>
                {
                    return self.show_view(TableView::ALL[c as usize - '1' as usize]);
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::F(2) if !self.busy => {
                self.connecting = true;
                self.status = "Choose another connection. Esc returns to the workspace.".into();
            }
            KeyCode::F(3) => self.refresh(false),
            KeyCode::F(5) => self.run_query(),
            KeyCode::Enter if key.modifiers.contains(M::CONTROL) => self.run_query(),
            KeyCode::Tab | KeyCode::BackTab => {
                let back = key.code == KeyCode::BackTab || shift;
                self.focus = self.focus.after(if back { 2 } else { 1 });
            }
            KeyCode::Esc => {
                self.focus = Focus::Browser;
                if !self.busy {
                    self.status.clear();
                }
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right
                if key.modifiers.intersects(M::SHIFT | M::CONTROL | M::ALT) =>
            {
                let far = key.modifiers.intersects(M::CONTROL | M::ALT);
                let step = if far { 10 } else { 1 };
                let (dy, dx) = match key.code {
                    KeyCode::Up => (-step, 0),
                    KeyCode::Down => (step, 0),
                    KeyCode::Left => (0, -step),
                    _ => (0, step),
                };
                self.scroll(self.focus, dy, dx);
            }
            _ => match self.focus {
                Focus::Browser => self.browser_key(key),
                Focus::Editor => {
                    self.editor.input(key);
                }
                Focus::Results if key.code == KeyCode::Enter => {
                    self.popup = self.result_text().map(|t| Popup::Value(Viewer::new(t)))
                }
                Focus::Results => self.grid.key(key),
            },
        }
    }
    fn browser_key(&mut self, key: KeyEvent) {
        match (key.code, &mut self.redis) {
            (KeyCode::Up, Some(redis)) => redis.list.up(),
            (KeyCode::Up, None) => self.tables.list.up(),
            (KeyCode::Down, Some(redis)) => redis.list.down(redis.entries().len()),
            (KeyCode::Down, None) => self.tables.list.down(self.tables.tables.len()),
            (KeyCode::Enter, _) => {
                self.preview();
                if self.busy {
                    self.focus = Focus::Results;
                }
            }
            (KeyCode::Backspace, Some(redis)) if redis.tree => redis.namespace_up(),
            (KeyCode::Char('e' | 'E'), None) => self.edit_preview_query(),
            (KeyCode::Left, None) => self.show_view(self.tables.view_after(4)),
            (KeyCode::Right, None) => self.show_view(self.tables.view_after(1)),
            _ => {}
        }
    }
    fn scroll(&mut self, pane: Focus, dy: i16, dx: i16) {
        match (pane, &mut self.redis) {
            (Focus::Browser, Some(redis)) => {
                let labels = redis.labels();
                redis.list.scroll(dy, dx, &labels);
            }
            (Focus::Browser, None) => {
                let labels = self.tables.labels();
                self.tables.list.scroll(dy, dx, &labels);
            }
            (Focus::Editor, _) => self.editor.scroll((dy, dx)),
            (Focus::Results, _) => self.grid.scroll(dy, dx),
        }
    }
    pub fn mouse(&mut self, mouse: MouseEvent) {
        let point = Position::new(mouse.column, mouse.row);
        let click = mouse.kind == MouseEventKind::Down(MouseButton::Left);
        if let Some(help) = &mut self.help {
            if help.mouse(mouse) {
                self.help = None;
            }
        } else if self.connecting {
            if click && self.buttons[3].contains(point) {
                self.help = Some(Help::default());
            } else if !self.busy {
                let action = self.form.mouse(mouse, self.history.entries.len());
                self.form_action(action);
            }
        } else if let Some(popup) = &mut self.popup {
            match popup {
                Popup::Value(viewer) => {
                    if viewer.mouse(mouse) {
                        self.popup = None;
                    }
                }
                Popup::Filters(form) if click => {
                    let action = form.click(point);
                    self.filter_action(action);
                }
                Popup::Filters(_) | Popup::Find(_) => {}
            }
        } else {
            self.workspace_mouse(mouse, point);
        }
    }
    fn workspace_mouse(&mut self, mouse: MouseEvent, point: Position) {
        let pane = self.panes.iter().position(|r| r.contains(point));
        let pane = pane.map(|i| Focus::ALL[i]);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.click(point, pane),
            MouseEventKind::Drag(MouseButton::Left) => {
                if !self.grid.drag_scrollbar(point) && pane == Some(Focus::Editor) {
                    click_text(&mut self.editor, self.panes[1], point);
                }
            }
            _ => {
                let far = mouse.modifiers.intersects(M::CONTROL | M::ALT);
                let amount = if far { 10 } else { 3 };
                let sideways = mouse.modifiers.contains(M::SHIFT);
                let (dy, dx) = match mouse.kind {
                    MouseEventKind::ScrollUp if sideways => (0, -amount),
                    MouseEventKind::ScrollDown if sideways => (0, amount),
                    MouseEventKind::ScrollUp => (-amount, 0),
                    MouseEventKind::ScrollDown => (amount, 0),
                    MouseEventKind::ScrollLeft => (0, -amount),
                    MouseEventKind::ScrollRight => (0, amount),
                    _ => return,
                };
                if let Some(pane) = pane {
                    self.scroll(pane, dy, dx);
                }
            }
        }
    }
    fn click(&mut self, point: Position, pane: Option<Focus>) {
        if let Some(control) = self.redis.as_ref().and_then(|r| r.control_at(point)) {
            return self.redis_control(control);
        }
        if self.redis.is_none()
            && let Some(view) = self.tables.view_at(point)
        {
            return self.show_view(view);
        }
        if self.grid.drag_scrollbar(point) {
            return;
        }
        if let Some(i) = self.buttons.iter().position(|r| r.contains(point)) {
            return self.key(KeyEvent::new(KeyCode::F([5, 2, 3, 1][i]), M::NONE));
        }
        let Some(pane) = pane else {
            return;
        };
        self.focus = pane;
        match pane {
            Focus::Browser => {
                match &mut self.redis {
                    Some(redis) => redis.list.click(point.y, redis.entries().len()),
                    None => self.tables.list.click(point.y, self.tables.tables.len()),
                }
                self.preview();
            }
            Focus::Editor => {
                self.editor.cancel_selection();
                click_text(&mut self.editor, self.panes[1], point);
                self.editor.start_selection();
            }
            Focus::Results => self.grid.click(point),
        }
    }

    // --- Drawing ---

    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        self.buttons = [Rect::default(); 4];
        if area.width < 55 || area.height < 26 {
            frame.render_widget(
                Paragraph::new("Please resize to at least 55 × 26. Ctrl+Q quits.")
                    .wrap(Wrap { trim: true }),
                area,
            );
            return;
        }
        let has_status = self.busy || !self.status.is_empty();
        let [main, status, footer] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(if has_status { 2 } else { 0 }),
            Constraint::Length(3),
        ])
        .areas(area);
        if self.connecting {
            self.form.draw(frame, main, &self.history, self.busy);
        } else {
            self.draw_workspace(frame, main);
        }
        if has_status {
            let (mark, style) = if self.busy {
                ("◌ ", Style::default().fg(ACCENT))
            } else {
                ("", muted())
            };
            frame.render_widget(
                Paragraph::new(format!(" {mark}{}", self.status))
                    .style(style)
                    .wrap(Wrap { trim: false }),
                status,
            );
        }
        self.draw_footer(frame, footer);
        match &mut self.popup {
            Some(Popup::Value(viewer)) => viewer.draw(frame, area),
            Some(Popup::Filters(form)) => form.draw(frame, area),
            Some(Popup::Find(text)) => {
                let popup = centered(area, 70, 5);
                frame.render_widget(Clear, popup);
                let title = " Find in loaded values · Enter apply · blank clears · Esc cancel ";
                field(frame, popup, text, title, true);
            }
            None => {}
        }
        if let Some(help) = &mut self.help {
            help.draw(frame, area);
        }
    }
    fn draw_footer(&mut self, frame: &mut Frame, area: Rect) {
        let labels = ["F5 Run", "F2 Connections", "F3 Refresh", "F1 Help"];
        let widths = std::array::from_fn::<_, 4, _>(|i| {
            if self.connecting && i < 3 {
                Constraint::Length(0)
            } else {
                let padding = if area.width >= 70 { 4 } else { 2 };
                Constraint::Length(labels[i].len() as u16 + padding)
            }
        });
        let [shortcuts, run, connections, refresh, help] = Layout::horizontal([
            Constraint::Fill(1),
            widths[0],
            widths[1],
            widths[2],
            widths[3],
        ])
        .areas(area);
        self.buttons = [run, connections, refresh, help];
        for (label, area) in labels.into_iter().zip(self.buttons) {
            if area.width > 0 {
                button(frame, area, label, false);
            }
        }
        let help_lines = if self.connecting {
            ["Tab / ↑↓ fields · F2 method", "Enter connect · Ctrl+Q quit"]
        } else if shortcuts.width >= 48 {
            [
                "Ctrl+Enter run · Tab focus · Ctrl+Q quit",
                "Ctrl+C copy · Ctrl+V paste · Shift+arrows scroll",
            ]
        } else if shortcuts.width >= 26 {
            ["Ctrl+Enter run · Ctrl+Q", "Ctrl+C copy · Ctrl+V paste"]
        } else {
            ["Ctrl+Enter", "Ctrl+Q"]
        };
        frame.render_widget(
            Paragraph::new(help_lines.map(Line::from).to_vec()).style(muted()),
            shortcuts,
        );
    }
    fn draw_workspace(&mut self, frame: &mut Frame, area: Rect) {
        let is_redis = self.redis.is_some();
        let area = match &mut self.redis {
            Some(redis) => redis.draw_toolbar(frame, area),
            None => area,
        };
        let [browser, right] = Layout::horizontal([
            Constraint::Percentage(if is_redis { 43 } else { 23 }),
            Constraint::Min(25),
        ])
        .areas(area);
        let editor_height = if is_redis {
            Constraint::Length(6)
        } else {
            Constraint::Percentage(35)
        };
        let [editor, results] = Layout::vertical([editor_height, Constraint::Min(5)]).areas(right);
        self.panes = [browser, editor, results];

        let focused = self.focus == Focus::Browser;
        match &mut self.redis {
            Some(redis) => redis.draw_browser(frame, browser, focused),
            None => self.tables.draw(frame, browser, focused),
        }
        let title = if is_redis {
            " Redis commands · F5 execute "
        } else {
            " SQL editor · F5 execute "
        };
        let focused = self.focus == Focus::Editor;
        field(frame, editor, &mut self.editor, title, focused);
        self.draw_results(frame, results);
    }
    fn draw_results(&mut self, frame: &mut Frame, area: Rect) {
        let shown = if self.active_object.is_empty() {
            &self.label
        } else {
            &self.active_object
        };
        let kind = match self.redis {
            Some(_) => "Key / command results",
            None => self.tables.view.label(),
        };
        let mut block = panel(&format!(" {kind} · {shown} "), self.focus == Focus::Results);
        if let Some(title) = self.grid.title() {
            block = block.title_bottom(title);
        }
        frame.render_widget(block, area);
        let inner = area.inner(Margin::new(1, 1));
        let (inner, hint) = match &self.redis {
            Some(redis) => (
                redis.draw_key_info(frame, inner),
                "Select a key to inspect its value, or run a command.",
            ),
            None => (
                self.tables.draw_tabs(frame, inner),
                "Run a query to see results here.",
            ),
        };
        self.grid.draw(frame, inner, hint);
    }
}
