//! The application shell: it routes input, runs database work, and lays out the screens.

mod actions;
mod assist;
mod copy;
mod form;
mod grid;
mod picker;
mod popups;
mod redis_panel;
mod results;
mod tables;
#[cfg(test)]
mod tests;
mod ui;

use crate::{
    complete::{self, Columns, Schema},
    connection::{History, SavedConnection},
    db::{Event, QueryResult, Summary, TableName},
    export::Destination,
    preview::{PAGE_SIZE, Page},
    redis_browser::{BrowserEntry, BrowserSnapshot, KeyFilter},
    schema::TableView,
    secrets::Keyring,
    session::{self, Cancel, Output, Report, Session, Transaction, Work},
    sql::{self, Dialect},
    storage::{self, Entry, Storage},
};
use actions::Action;
use anyhow::Result;
use assist::{Completion, Highlighter};
use copy::{Choice, ExportForm, count_rows};
use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers as M, MouseButton, MouseEvent, MouseEventKind,
};
use form::{ConnectionForm, FormAction, Request};
use grid::Grid;
use picker::{Item, Picked, Picker};
use popups::{Answer, Confirm, Help, Viewer};
use ratatui::{prelude::*, widgets::*};
use ratatui_textarea::{CursorMove, TextArea};
use redis_panel::{Control, FilterAction, FilterForm, RedisPanel};
use results::{Results, tab_name};
use std::{
    collections::HashMap,
    ops::Range,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tables::TableBrowser;
use tokio::sync::{Mutex, mpsc};
use ui::{ACCENT, button, click_text, field, input, muted, panel, selected_text};

enum Message {
    Connected(Result<Connected, ConnectError>, SavedConnection),
    Event(Event),
    Finished(Report),
    Notice(String),
}
struct Connected {
    session: Session,
    tables: Vec<TableName>,
    columns: Columns,
    snapshot: BrowserSnapshot,
}
enum ConnectError {
    Failed(String),
    /// The user has to type the password.
    NeedsPassword(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Task {
    Connect,
    /// Fills the results panel.
    Query,
    Tables,
    /// Allows or blocks writes.
    Access,
    Export,
}
/// The one piece of background work that can run at a time.
struct Job {
    task: Task,
    cancel: Cancel,
    /// A result set has started to arrive.
    received: bool,
    /// Which part of a longer script this runs, for the status line.
    part: String,
    /// The running statement, how many have started, and how many there are.
    statement: String,
    started: usize,
    total: usize,
    /// The SQL to add to the history when it has finished.
    record: Option<(String, Instant)>,
}
impl Job {
    fn new(task: Task, cancel: Cancel) -> Self {
        Self {
            task,
            cancel,
            received: false,
            part: String::new(),
            statement: String::new(),
            started: 0,
            total: 0,
            record: None,
        }
    }
}
/// Text typed to search one panel.
struct Search {
    pane: Focus,
    text: TextArea<'static>,
    applied: String,
    /// Where the editor's cursor was, so that a longer text can match earlier again.
    origin: (usize, usize),
}
/// The table whose rows are shown.
struct OpenTable {
    page: Page,
    /// The selected column, which stays selected when the rows are loaded again.
    column: usize,
    /// Another page follows.
    more: bool,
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
    Row(Viewer),
    Filters(Box<FilterForm>),
    Actions(Box<Picker>, Vec<Action>),
    PastQueries(Box<Picker>, Vec<Entry>),
    Copy(Box<Picker>, Vec<Choice>),
    Export(Box<ExportForm>),
    /// Asks before replacing a file. Keeps whether to export the whole table.
    Replace(Confirm, bool, Destination),
    AllowWrites(Confirm),
}

pub struct App {
    history: History,
    clipboard: crate::clipboard::TextClipboard,
    form: ConnectionForm,
    /// The connection screen is open.
    connecting: bool,
    session: Option<Arc<Mutex<Session>>>,
    state: session::State,
    connection: SavedConnection,
    keyring: Keyring,
    /// Holds the files of every connection.
    data_folder: Option<PathBuf>,
    /// The files of this connection.
    storage: Storage,
    highlighter: Highlighter,
    completion: Option<Completion>,
    /// The editor text in its file, and when to look for changes next.
    saved_text: String,
    save_at: Option<Instant>,
    /// Editor text that is not in a file, by connection URL, for as long as dbrust runs.
    unsaved: HashMap<String, String>,
    focus: Focus,
    tables: TableBrowser,
    /// Suggested while typing.
    columns: Columns,
    /// Present while connected to a Redis-compatible server, in place of `tables`.
    redis: Option<RedisPanel>,
    editor: TextArea<'static>,
    results: Results,
    /// The table or key shown in the results panel.
    active_object: String,
    /// Present while table rows are shown, which sort and filter on the server.
    open_table: Option<OpenTable>,
    dialect: Dialect,
    search: Option<Search>,
    popup: Option<Popup>,
    /// Opens above any other popup.
    help: Option<Help>,
    pub status: String,
    job: Option<Job>,
    quit: bool,
    tx: mpsc::UnboundedSender<Message>,
    rx: mpsc::UnboundedReceiver<Message>,
    panes: [Rect; 3],
    buttons: [Rect; 4],
}
impl App {
    pub fn new(history: History, data_folder: Option<PathBuf>) -> Self {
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
            session: None,
            state: session::State::default(),
            connection: SavedConnection::default(),
            data_folder,
            storage: Storage::default(),
            highlighter: Highlighter::default(),
            completion: None,
            saved_text: String::new(),
            save_at: None,
            unsaved: HashMap::new(),
            #[cfg(not(test))]
            keyring: Keyring::System,
            #[cfg(test)]
            keyring: Keyring::Memory(Default::default()),
            focus: Focus::Editor,
            tables: TableBrowser::default(),
            columns: Columns::default(),
            redis: None,
            editor: editor("SELECT 1 AS hello;"),
            results: Results::default(),
            active_object: String::new(),
            open_table: None,
            dialect: Dialect::Postgres,
            search: None,
            popup: None,
            help: None,
            status,
            job: None,
            quit: false,
            tx,
            rx,
            panes: [Rect::default(); 3],
            buttons: [Rect::default(); 4],
        }
    }
    /// Connects to a saved name or a URL given on the command line.
    pub fn open(&mut self, target: &str) {
        let known = self.history.find(target).or_else(|| {
            let typed = SavedConnection::from_url(target).ok()?;
            let index = self.history.find(&typed.url)?;
            (!typed.needs_password).then_some(index)
        });
        self.form = match known {
            Some(index) => ConnectionForm::with_saved(index),
            None if target.contains(':') => ConnectionForm::with_url(target),
            None => {
                self.status = format!("No saved connection is named {target:?}.");
                return;
            }
        };
        self.try_connect();
    }
    pub fn should_quit(&self) -> bool {
        self.quit
    }
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    // --- Background work ---

    /// Applies finished background work and reports whether anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if self.save_at.is_some_and(|at| at <= Instant::now()) {
            changed |= !self.save_editor();
        }
        while let Ok(message) = self.rx.try_recv() {
            changed = true;
            match message {
                Message::Connected(outcome, saved) => {
                    self.job = None;
                    match outcome {
                        Ok(connected) => self.connected(connected, saved),
                        Err(ConnectError::Failed(e)) => {
                            self.status = format!("Connection failed: {e}");
                        }
                        Err(ConnectError::NeedsPassword(why)) => {
                            self.form.ask_password(&self.history);
                            self.status = why;
                        }
                    }
                }
                Message::Notice(notice) => self.status = notice,
                Message::Event(event) => self.receive(event),
                Message::Finished(report) => self.finished(report),
            }
        }
        changed
    }
    fn grid(&self, name: &str) -> Grid {
        Grid::new(name, self.redis.is_some())
    }
    /// Removes the previous run's tabs before the first result of this one.
    fn new_results(&mut self) {
        let received = match &mut self.job {
            Some(job) => std::mem::replace(&mut job.received, true),
            None => false,
        };
        if !received {
            self.results.reset(self.grid(""));
        }
    }
    /// Shows part of a result while the rest is still loading.
    fn receive(&mut self, event: Event) {
        let skipped = match event {
            Event::Statement(statement) => {
                if let Some(job) = &mut self.job {
                    job.started += 1;
                    job.statement = statement;
                    if job.total > 1 {
                        let what = format!("Executing statement {} of {}…", job.started, job.total);
                        self.running(&what);
                    }
                }
                return;
            }
            Event::Columns(columns) => {
                self.new_results();
                let statement = self.job.as_ref().map_or("", |job| &job.statement);
                let mut grid = self.grid(&tab_name(statement));
                grid.show(QueryResult {
                    columns,
                    ..Default::default()
                });
                self.results.push(grid);
                if let Some(open) = &self.open_table {
                    self.results.select_column(open.column);
                }
                return;
            }
            Event::Exported(rows) => {
                self.running(&format!("Exported {rows} rows…"));
                return;
            }
            Event::Skipped(n) => n,
            Event::Rows(_) => 0,
        };
        self.results.apply(event);
        let rows = self.results.result.rows.len() as u64 + skipped;
        self.running(&format!("Received {rows} rows…"));
    }
    fn running(&mut self, what: &str) {
        self.status = format!("{what} Esc cancels.");
    }
    fn finished(&mut self, report: Report) {
        let Some(mut job) = self.job.take() else {
            return;
        };
        if let Some((text, started)) = job.record.take() {
            let entry = Entry::new(text, started.elapsed().as_millis(), report.outcome.is_ok());
            self.keep(self.storage.record(entry));
        }
        self.state = report.state;
        let status = match report.outcome {
            Ok(Output::Done(summary)) => {
                if !job.received {
                    self.results.reset(self.grid(""));
                }
                format!("{}{}", job.part, self.summary(summary))
            }
            Ok(Output::Exported(rows, path)) => {
                format!("Exported {} to {}.", count_rows(rows), path.display())
            }
            Ok(Output::Page(summary, key)) => self.page_loaded(summary, key),
            Ok(Output::Whole(result)) => {
                let summary = result.summary;
                self.show_result(result);
                format!("{}{}", job.part, self.summary(summary))
            }
            Ok(Output::Tables {
                tables,
                columns,
                summary,
                snapshot,
            }) => match &mut self.redis {
                Some(redis) => {
                    redis.set_snapshot(snapshot);
                    summary
                }
                None => {
                    self.tables.set_tables(tables);
                    self.columns = columns;
                    "Table list refreshed.".into()
                }
            },
            Ok(Output::AccessChanged) if self.state.read_only => "Writes are blocked.".into(),
            Ok(Output::AccessChanged) => {
                "Writes are allowed until you disconnect. Alt+W blocks them again.".into()
            }
            Err(_) if report.cancelled && job.received => {
                self.results.result.truncated = true;
                format!(
                    "Cancelled. Showing the {} rows received before that.",
                    self.results.result.rows.len()
                )
            }
            Err(_) if report.cancelled && job.task == Task::Export => {
                "Cancelled. No file was written.".into()
            }
            Err(_) if report.cancelled => {
                if job.task == Task::Query {
                    self.results.reset(self.grid(""));
                    self.results
                        .fail("Cancelled before any rows arrived.".into());
                }
                "Cancelled.".into()
            }
            Err(e) if job.task == Task::Tables => {
                format!("Cannot list tables: {}", session::error_text(&e))
            }
            Err(e) if matches!(job.task, Task::Access | Task::Export) => session::error_text(&e),
            Err(e) => {
                let error = session::error_text(&e);
                let words = error.to_ascii_lowercase().replace(['-', ' '], "");
                let mut grid = self.grid("Error");
                grid.fail(error);
                if !job.received {
                    self.results.reset(self.grid(""));
                }
                self.results.push(grid);
                if self.state.read_only && words.contains("readonly") {
                    "Blocked: this connection is read-only. Alt+W allows writes.".into()
                } else {
                    "Query failed.".into()
                }
            }
        };
        self.status = match report.notice {
            Some(notice) => format!("{notice} {status}"),
            None => status,
        };
    }
    fn page_loaded(&mut self, summary: Summary, key: Vec<String>) -> String {
        let rows = &mut self.results.result.rows;
        let more = rows.len() > PAGE_SIZE;
        rows.truncate(PAGE_SIZE);
        let shown = rows.len();
        let Some(open) = &mut self.open_table else {
            return String::new();
        };
        open.page.key = Some(key);
        open.more = more;
        let first = open.page.number * PAGE_SIZE;
        let mut status = if shown == 0 {
            "No rows".into()
        } else {
            format!("Rows {}–{}", first + 1, first + shown)
        };
        if more {
            status += " · N next page";
        }
        if open.page.number > 0 {
            status += " · P previous page";
        }
        status += &format!(" · {} ms", summary.elapsed_ms);
        if !open.page.is_stable() && (more || open.page.number > 0) {
            status += " · No primary key, so pages can overlap or miss rows";
        }
        status
    }
    fn summary(&self, summary: Summary) -> String {
        let rows = match self.results.tab_count() {
            0 | 1 => format!("{} rows", self.results.result.rows.len()),
            n => format!("{n} results"),
        };
        format!(
            "{rows} · {} affected · {} ms · {} statement(s){}",
            summary.affected,
            summary.elapsed_ms,
            summary.statements,
            if self.results.any_truncated() {
                " · preview limited"
            } else {
                ""
            }
        )
    }
    fn connected(&mut self, connected: Connected, saved: SavedConnection) {
        let redis = connected.session.is_redis();
        let unsaved = !self.save_editor() || !self.storage.is_enabled();
        if self.session.is_some() && unsaved {
            let text = self.editor.lines().join("\n");
            self.unsaved.insert(self.connection.url.clone(), text);
        }
        self.storage = match &self.data_folder {
            Some(folder) if saved.options.keep_history => Storage::new(folder, &saved.url),
            _ => Storage::default(),
        };
        let kept = self.storage.load_editor();
        self.redis = redis.then(|| RedisPanel::new(connected.snapshot));
        self.tables = TableBrowser::new(if redis { vec![] } else { connected.tables });
        self.columns = connected.columns;
        self.completion = None;
        self.state = connected.session.state();
        self.dialect = connected.session.dialect();
        self.session = Some(Arc::new(Mutex::new(connected.session)));
        self.results.reset(self.grid(""));
        self.search = None;
        self.active_object.clear();
        self.open_table = None;
        self.popup = None;
        self.connecting = false;
        self.form = ConnectionForm::new(true); // Discard in-memory password input.
        self.status = if self.state.exposed {
            let fix = match saved.url.split(':').next() {
                Some("mysql") => "add ?ssl-mode=REQUIRED to the URL",
                Some("postgres" | "postgresql") => "add ?sslmode=require to the URL",
                _ => "use a rediss:// URL",
            };
            format!("Traffic to this server is not encrypted. To require encryption, {fix}.")
        } else {
            String::new()
        };
        if let Some(old) = self.history.find(&saved.url)
            && !saved.options.save_password
        {
            self.forget_password(old);
        }
        self.connection = saved.clone();
        let text = match kept {
            Ok(text) => text.filter(|text| !text.trim().is_empty()),
            Err(e) => {
                // Writing now could replace text that is only unreadable for the moment.
                self.storage = Storage::default();
                self.status = format!("The editor text is not being saved: {e:#}");
                None
            }
        };
        self.saved_text = text.clone().unwrap_or_default();
        let text = self.unsaved.remove(&saved.url).or(text);
        let example = if redis { "PING" } else { "SELECT 1 AS hello;" };
        self.editor = editor(text.as_deref().unwrap_or(example));
        if let Err(e) = self.history.remember(saved) {
            self.status = format!("Could not save the connection: {e}");
        }
    }
    /// Saves the editor text in two seconds, along with what is typed until then.
    fn save_soon(&mut self) {
        let at = Instant::now() + Duration::from_secs(2);
        self.save_at.get_or_insert(at);
    }
    /// Writes the editor text to its file if it changed. Returns whether that went well.
    pub fn save_editor(&mut self) -> bool {
        self.save_at = None;
        if self.session.is_none() || !self.storage.is_enabled() {
            return true;
        }
        let text = self.editor.lines().join("\n");
        if text == self.saved_text {
            return true;
        }
        let saved = self.keep(self.storage.save_editor(&text));
        if saved {
            self.saved_text = text;
        }
        saved
    }
    /// Reports when SQL could not be kept.
    fn keep(&mut self, outcome: Result<()>) -> bool {
        if let Err(e) = &outcome {
            self.status = format!("Could not save your SQL: {e:#}");
        }
        outcome.is_ok()
    }
    /// Removes the saved connection's password from the system keyring, if it has one there.
    fn forget_password(&self, index: usize) {
        let saved = self.history.entries[index].clone();
        if !saved.options.save_password {
            return;
        }
        let (keyring, tx) = (self.keyring.clone(), self.tx.clone());
        tokio::spawn(async move {
            if let Err(e) = keyring.delete(&saved).await {
                let notice = format!("Could not remove the saved password: {e:#}");
                let _ = tx.send(Message::Notice(notice));
            }
        });
    }
    fn show_result(&mut self, mut result: QueryResult) {
        if let Some(redis) = &mut self.redis {
            redis.clear_value();
            if !self.active_object.is_empty() {
                redis.inspect(&mut result);
            }
        }
        self.results.reset(self.grid(""));
        self.results.show(result);
    }
    fn connect(&mut self) -> Result<()> {
        if self.busy() {
            return Ok(());
        }
        let Some(Request { saved, url }) = self.form.request(&self.history)? else {
            self.status = "Enter the password for the selected connection.".into();
            return Ok(());
        };
        let (cancel, mut signal) = session::cancellation();
        self.job = Some(Job::new(Task::Connect, cancel));
        self.running("Connecting… (15 second timeout)");
        let (keyring, tx) = (self.keyring.clone(), self.tx.clone());
        tokio::spawn(async move {
            // A typed password is stored once it has proven to work.
            let new_password = url
                .clone()
                .filter(|_| saved.needs_password && saved.options.save_password);
            let outcome = tokio::select! {
                outcome = open(&saved, url, &keyring) => outcome,
                () = signal.raised() => Err(ConnectError::Failed("Cancelled".into())),
            };
            let connected = outcome.is_ok();
            let _ = tx.send(Message::Connected(outcome, saved.clone()));
            if let Some(url) = new_password
                && connected
                && let Err(e) = keyring.store(&saved, &url).await
            {
                let notice = format!("Could not save the password: {e:#}");
                let _ = tx.send(Message::Notice(notice));
            }
        });
        Ok(())
    }
    fn try_connect(&mut self) {
        if let Err(e) = self.connect() {
            self.status = e.to_string();
        }
    }
    /// Starts database work in the background. Does nothing while other work is running.
    fn start(&mut self, task: Task, work: Work, status: &str) {
        if self.busy() {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let (cancel, signal) = session::cancellation();
        self.job = Some(Job::new(task, cancel));
        self.running(status);
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let mut send = |event| {
                let _ = tx.send(Message::Event(event));
            };
            let report = session.lock().await.perform(work, signal, &mut send).await;
            let _ = tx.send(Message::Finished(report));
        });
    }
    fn cancel(&mut self) {
        if let Some(job) = &self.job {
            self.status = match job.cancel.request() {
                1 => "Cancelling… Esc again drops the connection.".into(),
                _ => "Dropping the connection…".into(),
            };
        }
    }
    /// Runs the selection or the statement at the cursor, or the whole editor.
    fn run(&mut self, everything: bool) {
        if self.busy() {
            return;
        }
        let text = self.editor.lines().join("\n");
        let (ranges, partial) = self.script(&text, everything);
        let part = match ranges.first() {
            Some(first) if partial => {
                format!("Line {} · ", text[..first.start].matches('\n').count() + 1)
            }
            _ => String::new(),
        };
        self.tables.view = TableView::Records;
        self.active_object.clear();
        self.open_table = None;
        if let Some(redis) = &mut self.redis {
            redis.clear_value();
        }
        self.save_editor();
        let total = ranges.len();
        let dialect = self.redis.is_none().then_some(self.dialect);
        let ran = match (ranges.first(), ranges.last()) {
            (Some(first), Some(last)) => text[first.start..last.end].to_owned(),
            _ => String::new(),
        };
        let record = !ran.is_empty()
            && ran.len() <= storage::MAX_LENGTH
            && !storage::has_password(&ran, dialect);
        self.start(
            Task::Query,
            Work::Script { text, ranges },
            &format!("{part}Executing…"),
        );
        if let Some(job) = &mut self.job {
            job.part = part;
            job.total = total;
            job.record = record.then(|| (ran, Instant::now()));
        }
    }
    /// The parts of `text` to run, and whether that leaves some of it out.
    fn script(&self, text: &str, everything: bool) -> (Vec<Range<usize>>, bool) {
        let split = |part: Range<usize>| -> Vec<Range<usize>> {
            let start = part.start;
            let text = &text[part];
            let ranges = if self.redis.is_some() {
                command_lines(text)
            } else {
                sql::statements(text, self.dialect)
            };
            let moved = ranges.into_iter();
            moved.map(|r| r.start + start..r.end + start).collect()
        };
        let all = split(0..text.len());
        if everything {
            return (all, false);
        }
        let selection = self.editor.selection_range().filter(|(a, b)| a != b);
        let ranges = if let Some((from, to)) = selection {
            split(self.editor_byte(from)..self.editor_byte(to))
        } else {
            let cursor = self.cursor_byte();
            let current = if self.redis.is_some() {
                let started = all.iter().rfind(|line| line.start <= cursor);
                started.or(all.first()).cloned()
            } else {
                sql::statement_at(text, self.dialect, cursor)
            };
            current.into_iter().collect()
        };
        let partial = ranges != all;
        (ranges, partial)
    }
    /// Converts a row and character column in the editor to a byte offset.
    fn editor_byte(&self, (row, column): (usize, usize)) -> usize {
        let lines = self.editor.lines();
        let before: usize = lines[..row].iter().map(|line| line.len() + 1).sum();
        let in_line: usize = lines[row].chars().take(column).map(char::len_utf8).sum();
        before + in_line
    }
    fn cursor_byte(&self) -> usize {
        let cursor = self.editor.cursor();
        self.editor_byte((cursor.0, cursor.1))
    }
    /// Reloads the table list, or continues a Redis scan. `restart` starts that scan over.
    fn refresh(&mut self, restart: bool) {
        let (filter, status) = match &self.redis {
            Some(redis) => (redis.filter.clone(), "Scanning keys…"),
            None => (KeyFilter::default(), "Refreshing tables…"),
        };
        self.start(Task::Tables, Work::Tables { filter, restart }, status);
    }
    fn toggle_writes(&mut self) {
        if !self.connection.options.production {
            self.status = "Only connections marked as production block writes.".into();
        } else if self.state.read_only {
            let text = format!(
                "Statements can change data on {} until you disconnect.",
                self.connection.label()
            );
            self.popup = Some(Popup::AllowWrites(Confirm::new("Allow writes?", text)));
        } else {
            self.start(Task::Access, Work::SetReadOnly(true), "Blocking writes…");
        }
    }
    /// Loads the selected table or key without touching the editor.
    fn preview(&mut self) {
        if self.busy() {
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
        self.active_object = table.label();
        self.open_table = None;
        self.results.reset(self.grid(""));
        if self.redis.is_none() && self.tables.view == TableView::Records {
            self.open_table = Some(OpenTable {
                page: Page::new(table),
                column: 0,
                more: false,
            });
            return self.load_page();
        }
        let status = format!("Loading {} · {what}…", self.active_object);
        let view = self.tables.view;
        self.start(Task::Query, Work::Inspect(table, view), &status);
    }
    /// Loads the rows of the open table with its current page, sorting, and condition.
    fn load_page(&mut self) {
        if let Some(open) = &self.open_table {
            let page = Box::new(open.page.clone());
            let status = format!("Loading {}…", self.active_object);
            self.start(Task::Query, Work::Page(page), &status);
        }
    }
    /// Changes the open table's page and loads it.
    fn change_page(&mut self, change: impl FnOnce(&mut OpenTable, &Results, Dialect)) {
        if self.busy() {
            return;
        }
        let Some(open) = &mut self.open_table else {
            return;
        };
        open.column = self.results.col;
        change(open, &self.results, self.dialect);
        self.load_page();
    }
    fn turn_page(&mut self, forward: bool) {
        let Some(open) = &self.open_table else {
            self.status = "Only table rows have pages.".into();
            return;
        };
        let number = open.page.number;
        if forward && !open.more {
            self.status = "This is the last page.".into();
        } else if !forward && number == 0 {
            self.status = "This is the first page.".into();
        } else {
            let number = if forward { number + 1 } else { number - 1 };
            self.change_page(|open, _, _| open.page.number = number);
        }
    }
    /// Sorts a table on the server, and other results among the loaded rows.
    fn sort_column(&mut self) {
        if self.open_table.is_none() {
            self.results.cycle_sort();
            self.status = if self.results.is_sorted() {
                "Sorted the loaded rows only.".into()
            } else {
                "Rows are in their original order.".into()
            };
            return;
        }
        self.change_page(|open, results, _| {
            if let Some(column) = results.result.columns.get(results.col) {
                open.page.cycle_sort(&column.name);
            }
        });
    }
    /// Keeps only rows with the selected value.
    fn match_cell(&mut self) {
        let Some(cell) = self.results.selected().cloned() else {
            self.status = "Select a value first.".into();
            return;
        };
        if self.open_table.is_none() {
            self.results.set_filter(cell.as_str());
            return;
        }
        self.change_page(|open, results, dialect| {
            if let Some(column) = results.result.columns.get(results.col) {
                open.page.require(&column.name, &cell, dialect);
            }
        });
    }
    fn set_condition(&mut self, condition: &str) {
        if let Some(open) = &mut self.open_table
            && let Err(e) = open.page.set_condition(condition, self.dialect)
        {
            self.status = e.to_string();
            return;
        }
        self.change_page(|_, _, _| {});
    }
    fn has_condition(&self) -> bool {
        let open = self.open_table.as_ref();
        open.is_some_and(|open| !open.page.condition.is_empty())
    }
    fn show_row(&mut self) {
        let columns = self.results.result.columns.iter().map(|c| c.name.as_str());
        if let Some(row) = self.results.row(self.results.row) {
            let fields: Vec<_> = columns.zip(row).collect();
            self.popup = Some(Popup::Row(Viewer::row(&fields)));
        }
    }
    fn show_view(&mut self, view: TableView) {
        if self.busy() || self.redis.is_some() {
            return;
        }
        if self.tables.selected().is_none() {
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
        // Continue from the sorting and condition when the table is open.
        let query = match &self.open_table {
            Some(open) if open.page.table == *table => open.page.editable_sql(self.dialect),
            _ => Page::new(table.clone()).editable_sql(self.dialect),
        };
        self.append_to_editor(&query);
        self.status = "Preview query added to the editor. Ctrl+Z removes it.".into();
    }
    /// Adds text after the existing SQL, so that nothing is lost and one undo removes it.
    fn append_to_editor(&mut self, text: &str) {
        self.editor.cancel_selection();
        self.editor.move_cursor(CursorMove::Bottom);
        self.editor.move_cursor(CursorMove::End);
        let empty = self.editor.lines().iter().all(|l| l.trim().is_empty());
        let gap = if empty { "" } else { "\n\n" };
        self.editor.insert_str(format!("{gap}{text}"));
        self.save_soon();
        self.focus = Focus::Editor;
    }
    fn past_queries(&mut self) {
        if !self.storage.is_enabled() {
            self.status = "This connection does not keep a history.".into();
            return;
        }
        match self.storage.history() {
            Ok(entries) if entries.is_empty() => self.status = "No past queries yet.".into(),
            Ok(entries) => {
                let hint = " Enter add to editor · Tab pin · Del remove · Esc ";
                let picker = Picker::new("Past queries", hint, past_items(&entries));
                self.popup = Some(Popup::PastQueries(Box::new(picker), entries));
            }
            Err(e) => self.status = format!("Cannot read the past queries: {e:#}"),
        }
    }
    /// Pins or removes the selected past query.
    fn change_past_query(&mut self, remove: bool) {
        let Some(Popup::PastQueries(picker, entries)) = &mut self.popup else {
            return;
        };
        let Picked::Item(i) = picker.current() else {
            return;
        };
        let text = entries[i].text.clone();
        let outcome = if remove {
            self.storage.forget(&text)
        } else {
            self.storage.toggle_pin(&text)
        };
        match outcome.and_then(|()| self.storage.history()) {
            Ok(changed) => {
                let moved = changed.iter().position(|e| e.text == text);
                picker.set_items(past_items(&changed), moved);
                *entries = changed;
            }
            Err(e) => self.status = format!("Could not change the past queries: {e:#}"),
        }
    }

    // --- Actions and search ---

    /// The action behind a workspace shortcut.
    fn shortcut(&self, key: KeyEvent) -> Option<Action> {
        let shift = key.modifiers.contains(M::SHIFT);
        let alt = key.modifiers.contains(M::ALT);
        let control = key.modifiers.contains(M::CONTROL);
        let redis = self.redis.is_some();
        let typing = self.focus == Focus::Editor;
        Some(match key.code {
            KeyCode::F(2) => Action::Connections,
            KeyCode::F(3) if redis && shift => Action::Rescan,
            KeyCode::F(3) => Action::Refresh,
            KeyCode::F(5) if shift => Action::RunAll,
            KeyCode::F(5) => Action::Run,
            KeyCode::Enter if control => Action::Run,
            KeyCode::F(4) if redis => Action::FilterKeys,
            KeyCode::F(6) if redis => Action::KeyTree,
            KeyCode::F(7) if redis => Action::SortKeys,
            KeyCode::F(8) if redis => Action::ReverseKeys,
            KeyCode::F(9) if redis => Action::FilterValue,
            KeyCode::F(6) if shift => Action::PreviousView,
            KeyCode::F(6) => Action::NextView,
            KeyCode::Char('w' | 'W') if alt => Action::ToggleWrites,
            KeyCode::Char(c @ '1'..='5') if !redis && (alt || !typing) => {
                Action::View(TableView::ALL[c as usize - '1' as usize])
            }
            KeyCode::Char('/') if !typing => Action::Search,
            KeyCode::Char(' ') if self.focus == Focus::Results => Action::ShowRow,
            KeyCode::Char('s' | 'S') if self.focus == Focus::Results => Action::SortColumn,
            KeyCode::Char('c' | 'C') if self.focus == Focus::Results => Action::CopyRows,
            KeyCode::Char('=') if self.focus == Focus::Results => Action::MatchCell,
            KeyCode::Char('n' | 'N') if self.focus == Focus::Results => Action::NextPage,
            KeyCode::Char('p' | 'P') if self.focus == Focus::Results => Action::PreviousPage,
            KeyCode::Char('[') if self.focus == Focus::Results => Action::PreviousResult,
            KeyCode::Char(']') if self.focus == Focus::Results => Action::NextResult,
            KeyCode::Char('e' | 'E') if self.focus == Focus::Browser && !redis => {
                Action::EditPreview
            }
            _ => return None,
        })
    }
    fn act(&mut self, action: Action) {
        match action {
            Action::Run => self.run(false),
            Action::RunAll => self.run(true),
            Action::Connections if self.busy() => {}
            Action::Connections => {
                self.connecting = true;
                self.status = "Choose another connection. Esc returns to the workspace.".into();
            }
            Action::Refresh => self.refresh(false),
            Action::ToggleWrites => self.toggle_writes(),
            Action::Search => self.start_search(self.focus),
            Action::FindInEditor => {
                self.focus = Focus::Editor;
                self.start_search(Focus::Editor);
            }
            Action::PastQueries => self.past_queries(),
            Action::EditPreview => self.edit_preview_query(),
            Action::View(view) => self.show_view(view),
            Action::NextView => self.show_view(self.tables.view_after(1)),
            Action::PreviousView => self.show_view(self.tables.view_after(4)),
            Action::CopyRows => self.copy_menu(),
            Action::ShowRow => self.show_row(),
            Action::SortColumn => self.sort_column(),
            Action::MatchCell => self.match_cell(),
            Action::NextPage => self.turn_page(true),
            Action::PreviousPage => self.turn_page(false),
            Action::NextResult => self.results.step(true),
            Action::PreviousResult => self.results.step(false),
            Action::FilterKeys => self.redis_control(Control::Filter(0)),
            Action::ClearKeyFilters => self.redis_control(Control::ClearFilters),
            Action::Rescan => self.redis_control(Control::Rescan),
            Action::KeyTree => self.redis_control(Control::Tree),
            Action::SortKeys => self.redis_control(Control::Sort),
            Action::ReverseKeys => self.redis_control(Control::Order),
            Action::FilterValue => self.redis_control(Control::Find),
            Action::Help => self.help = Some(Help::default()),
            Action::Quit => self.quit = true,
        }
    }
    fn start_search(&mut self, pane: Focus) {
        let text = match (pane, &self.open_table) {
            (Focus::Results, Some(open)) => open.page.condition.clone(),
            (Focus::Results, None) => self.results.filter().to_owned(),
            (Focus::Browser | Focus::Editor, _) => String::new(),
        };
        let cursor = self.editor.cursor();
        let mut text = input(&text, false);
        text.move_cursor(CursorMove::End);
        self.search = Some(Search {
            pane,
            text,
            applied: String::new(),
            origin: (cursor.0, cursor.1),
        });
    }
    /// Applies the typed search text, if it changed.
    fn update_search(&mut self) {
        let Some(search) = &mut self.search else {
            return;
        };
        let text = search.text.lines()[0].clone();
        if text == search.applied {
            return;
        }
        search.applied.clone_from(&text);
        match (search.pane, &mut self.redis) {
            (Focus::Browser, Some(redis)) => redis.set_search(&text),
            (Focus::Browser, None) => self.tables.set_search(&text),
            // A condition runs on the server, so it waits for Enter.
            (Focus::Results, _) if self.open_table.is_some() => {}
            (Focus::Results, _) => self.results.set_filter(&text),
            (Focus::Editor, _) => {
                let (row, column) = search.origin;
                self.editor.cancel_selection();
                self.editor
                    .move_cursor(CursorMove::Jump(row as u16, column as u16));
                let _ = self.editor.set_search_pattern(literal_pattern(&text));
                if !text.is_empty() && !self.editor.search_forward(true) {
                    self.status = format!("{text:?} is not in the editor.");
                }
            }
        }
    }
    /// Closes the search bar. Only a results filter stays, because it can be seen and cleared.
    fn close_search(&mut self, keep: bool) {
        let Some(search) = self.search.take() else {
            return;
        };
        match (search.pane, &mut self.redis) {
            (Focus::Browser, Some(redis)) => redis.set_search(""),
            (Focus::Browser, None) => self.tables.set_search(""),
            (Focus::Results, _) if !keep => self.results.set_filter(""),
            (Focus::Results, _) => {}
            (Focus::Editor, _) => {
                let _ = self.editor.set_search_pattern("");
            }
        }
    }
    /// Handles a key while the search bar is open. Returns false to let the workspace have it.
    fn search_key(&mut self, key: KeyEvent) -> bool {
        let Some(search) = &mut self.search else {
            return false;
        };
        let pane = search.pane;
        match (key.code, pane) {
            (KeyCode::Esc, _) => self.close_search(false),
            (KeyCode::F(_) | KeyCode::Tab | KeyCode::BackTab, _) => {
                self.close_search(true);
                return false;
            }
            (KeyCode::Enter, Focus::Results) if self.open_table.is_some() => {
                let condition = search.text.lines()[0].clone();
                self.set_condition(&condition);
                if self.busy() {
                    self.close_search(true);
                }
            }
            (KeyCode::Enter, Focus::Results) => self.close_search(true),
            (KeyCode::Enter, Focus::Browser) => {
                self.browser_key(key);
                self.close_search(true);
            }
            (KeyCode::Enter | KeyCode::Down, Focus::Editor) => {
                self.editor.search_forward(false);
            }
            (KeyCode::Up, Focus::Editor) => {
                self.editor.search_back(false);
            }
            (KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown, _) => {
                return false;
            }
            _ => {
                search.text.input(key);
            }
        }
        true
    }

    // --- Text and clipboard ---

    /// The text field that currently receives typing.
    fn active_text(&mut self) -> Option<&mut TextArea<'static>> {
        if self.help.is_some() {
            return None;
        }
        match &mut self.popup {
            Some(Popup::Value(_) | Popup::Row(_) | Popup::AllowWrites(_) | Popup::Replace(..)) => {
                None
            }
            Some(
                Popup::Actions(picker, _) | Popup::PastQueries(picker, _) | Popup::Copy(picker, _),
            ) => Some(picker.text()),
            Some(Popup::Export(form)) => Some(&mut form.text),
            Some(Popup::Filters(form)) => form.active_text(),
            None if self.connecting => self.form.active_text(),
            None if self.search.is_some() => self.search.as_mut().map(|s| &mut s.text),
            None if self.focus == Focus::Editor => Some(&mut self.editor),
            None => None,
        }
    }
    pub fn paste(&mut self, value: &str) {
        self.completion = None;
        let multiline = !self.connecting && self.popup.is_none() && self.search.is_none();
        if let Some(text) = self.active_text() {
            if multiline {
                text.insert_str(value);
            } else {
                text.insert_str(value.replace(['\r', '\n'], ""));
            }
        }
        self.text_changed();
    }
    /// Updates lists that depend on a text field.
    fn text_changed(&mut self) {
        self.update_search();
        if let Some(
            Popup::Actions(picker, _) | Popup::PastQueries(picker, _) | Popup::Copy(picker, _),
        ) = &mut self.popup
        {
            picker.search();
        }
        if !self.connecting {
            self.save_soon();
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
            (Some(Popup::Value(viewer) | Popup::Row(viewer)), _) => Some(viewer.text.clone()),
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
            Some(document) if self.results.error.is_none() => Some(document.clone()),
            _ => self.results.selected_text(),
        }
    }

    // --- Input ---

    pub fn key(&mut self, key: KeyEvent) {
        if !self.completion_key(key) {
            self.route_key(key);
            self.suggest(key);
        }
        self.text_changed();
    }
    /// Handles a key for the open suggestion list. Other keys close or update it.
    fn completion_key(&mut self, key: KeyEvent) -> bool {
        let Some(completion) = &mut self.completion else {
            return false;
        };
        match key.code {
            _ if !key.modifiers.is_empty() => return false,
            KeyCode::Tab => self.accept_suggestion(),
            KeyCode::Esc => self.completion = None,
            code => return completion.key(code),
        }
        true
    }
    /// Opens, updates, or closes the suggestion list after a key.
    fn suggest(&mut self, key: KeyEvent) {
        let open = self.completion.take();
        let typing = self.focus == Focus::Editor
            && self.redis.is_none()
            && self.popup.is_none()
            && self.search.is_none()
            && self.help.is_none()
            && !self.connecting;
        let command = key.modifiers.intersects(M::CONTROL | M::ALT);
        let forced = open.as_ref().is_some_and(|c| c.forced);
        let forced = match key.code {
            KeyCode::Char(' ') if key.modifiers == M::CONTROL => true,
            KeyCode::Char(_) if !command => forced,
            KeyCode::Backspace if open.is_some() => forced,
            _ => return,
        };
        if !typing {
            return;
        }
        let schema = Schema {
            dialect: self.dialect,
            tables: &self.tables.tables,
            columns: &self.columns,
        };
        let text = self.editor.lines().join("\n");
        let found = complete::suggest(&text, self.cursor_byte(), schema, forced);
        if found.is_none() && forced && open.is_none() {
            self.status = "No suggestions here.".into();
        }
        self.completion = found.map(|found| Completion::new(found, forced));
    }
    /// Replaces the word at the cursor with the selected suggestion.
    fn accept_suggestion(&mut self) {
        self.save_soon();
        let Some(completion) = self.completion.take() else {
            return;
        };
        let Some(suggestion) = completion.selected() else {
            return;
        };
        let text = self.editor.lines().join("\n");
        let range = &completion.found.range;
        let before = text[range.start..self.cursor_byte()].chars().count();
        self.editor.cancel_selection();
        for _ in 0..before {
            self.editor.move_cursor(CursorMove::Back);
        }
        self.editor.delete_str(text[range.clone()].chars().count());
        self.editor.insert_str(&suggestion.text);
    }
    fn route_key(&mut self, key: KeyEvent) {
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
            if self.busy() {
                if key.code == KeyCode::Esc {
                    self.cancel();
                }
            } else {
                let action = self.form.key(key, &self.history, self.session.is_some());
                self.form_action(action);
            }
        } else if self.popup.is_some() {
            self.popup_key(key);
        } else if !self.search_key(key) {
            self.workspace_key(key);
        }
    }
    /// Handles Ctrl+letter shortcuts that work on every screen.
    fn control_key(&mut self, c: char) -> bool {
        match c {
            'q' => self.quit = true,
            'p' | 'f' | 'r' if self.connecting || self.help.is_some() || self.popup.is_some() => {
                return false;
            }
            'p' => {
                self.close_search(true);
                let (picker, actions) = actions::list(self.redis.is_some());
                self.popup = Some(Popup::Actions(Box::new(picker), actions));
            }
            'r' => {
                self.close_search(true);
                self.past_queries();
            }
            'f' => {
                self.close_search(true);
                self.act(Action::FindInEditor);
            }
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
            FormAction::Invalid(why) => self.status = why,
            FormAction::Save(index, saved) => {
                let old = &self.history.entries[index];
                let old_url = old.url.clone();
                if !saved.options.save_password || saved.url != old.url {
                    self.forget_password(index);
                }
                let moved = match &self.data_folder {
                    Some(folder) => Storage::rename(folder, &old_url, &saved.url),
                    None => Ok(()),
                };
                if let Err(e) = moved {
                    self.status = format!("Could not keep its history: {e}");
                    return;
                }
                // The open connection keeps using its own files after they moved.
                if self.connection.url == old_url
                    && self.storage.is_enabled()
                    && let Some(folder) = &self.data_folder
                {
                    self.storage = Storage::new(folder, &saved.url);
                }
                self.status = match self.history.replace(index, saved) {
                    Ok(()) => "Saved. Changes apply the next time you connect.".into(),
                    Err(e) => format!("Could not save the connection: {e}"),
                };
                self.form = ConnectionForm::with_saved(index);
            }
            FormAction::Delete(index) => {
                self.forget_password(index);
                self.status = match self.history.remove(index) {
                    Ok(()) => "Connection deleted. Its saved SQL was kept.".into(),
                    Err(e) => format!("Could not save the connections: {e}"),
                };
                self.form = ConnectionForm::with_saved(index.saturating_sub(1));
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
            Some(Popup::Row(_)) if matches!(key.code, KeyCode::Left | KeyCode::Right) => {
                self.results.step_row(key.code == KeyCode::Right);
                self.show_row();
            }
            Some(Popup::Row(viewer)) => {
                if key.code == KeyCode::Char(' ') || viewer.key(key) {
                    self.popup = None;
                }
            }
            Some(Popup::Filters(form)) => {
                let action = form.key(key);
                self.filter_action(action);
            }
            Some(Popup::AllowWrites(confirm)) => {
                let answer = confirm.key(key);
                if answer.is_some() {
                    self.popup = None;
                }
                if answer == Some(Answer::Yes) {
                    self.start(Task::Access, Work::SetReadOnly(false), "Allowing writes…");
                }
            }
            Some(Popup::PastQueries(..)) if matches!(key.code, KeyCode::Tab | KeyCode::Delete) => {
                self.change_past_query(key.code == KeyCode::Delete);
            }
            Some(Popup::Export(form)) => match key.code {
                KeyCode::Enter => self.submit_export(),
                KeyCode::Esc => self.popup = None,
                _ => {
                    form.text.input(key);
                }
            },
            Some(Popup::Replace(confirm, whole_table, to)) => {
                let (whole_table, mut to) = (*whole_table, to.clone());
                match confirm.key(key) {
                    Some(Answer::Yes) => {
                        // Return to the form when it does not work out.
                        self.export_form(whole_table, Some(&to.path));
                        to.replace = true;
                        self.export(whole_table, to);
                    }
                    Some(Answer::No) => self.export_form(whole_table, Some(&to.path)),
                    None => {}
                }
            }
            Some(
                Popup::Actions(picker, _) | Popup::PastQueries(picker, _) | Popup::Copy(picker, _),
            ) => {
                let picked = picker.key(key);
                self.picked(picked);
            }
            None => {}
        }
    }
    fn picked(&mut self, picked: Picked) {
        if picked == Picked::Nothing {
            return;
        }
        let popup = self.popup.take();
        let Picked::Item(i) = picked else {
            return;
        };
        match popup {
            Some(Popup::Actions(_, actions)) => self.act(actions[i]),
            Some(Popup::Copy(_, mut choices)) => self.copy_choice(choices.swap_remove(i)),
            Some(Popup::PastQueries(_, entries)) => {
                self.append_to_editor(&entries[i].text);
                self.status = "Query added to the editor. Ctrl+Z removes it.".into();
            }
            _ => {}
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
        if self.busy() {
            return;
        }
        self.popup = None;
        if let Some(redis) = &mut self.redis {
            redis.set_filter(filter);
            self.refresh(true);
        }
    }
    fn redis_control(&mut self, control: Control) {
        let busy = self.busy();
        let Some(redis) = &mut self.redis else {
            return;
        };
        match control {
            Control::Filter(focus) if !busy => {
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
                self.focus = Focus::Results;
                self.start_search(Focus::Results);
            }
        }
    }
    fn workspace_key(&mut self, key: KeyEvent) {
        if let Some(action) = self.shortcut(key) {
            return self.act(action);
        }
        let shift = key.modifiers.contains(M::SHIFT);
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                let back = key.code == KeyCode::BackTab || shift;
                self.focus = self.focus.after(if back { 2 } else { 1 });
            }
            KeyCode::Esc if self.busy() => self.cancel(),
            KeyCode::Esc if self.focus == Focus::Results && !self.results.filter().is_empty() => {
                self.results.set_filter("");
            }
            KeyCode::Esc if self.focus == Focus::Results && self.has_condition() => {
                self.set_condition("");
            }
            KeyCode::Esc => {
                self.focus = Focus::Browser;
                self.status.clear();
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
                Focus::Results => self.results.key(key),
            },
        }
    }
    fn browser_key(&mut self, key: KeyEvent) {
        let moved = match &mut self.redis {
            Some(redis) => redis.list.key(key.code, redis.entries().len()),
            None => self.tables.list.key(key.code, self.tables.len()),
        };
        if moved {
            return;
        }
        match (key.code, &mut self.redis) {
            (KeyCode::Enter, _) => {
                self.preview();
                if self.busy() {
                    self.focus = Focus::Results;
                }
            }
            (KeyCode::Backspace, Some(redis)) if redis.tree => redis.namespace_up(),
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
            (Focus::Results, _) => self.results.scroll(dy, dx),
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
            } else if !self.busy() {
                let action = self.form.mouse(mouse, &self.history);
                self.form_action(action);
            }
        } else if let Some(popup) = &mut self.popup {
            match popup {
                Popup::Value(viewer) | Popup::Row(viewer) => {
                    if viewer.mouse(mouse) {
                        self.popup = None;
                    }
                }
                Popup::Filters(form) if click => {
                    let action = form.click(point);
                    self.filter_action(action);
                }
                Popup::Export(form) if click => form.click(point),
                Popup::Actions(picker, _)
                | Popup::PastQueries(picker, _)
                | Popup::Copy(picker, _) => {
                    let picked = picker.mouse(mouse);
                    self.picked(picked);
                }
                Popup::Filters(_)
                | Popup::AllowWrites(_)
                | Popup::Export(_)
                | Popup::Replace(..) => {}
            }
        } else {
            self.workspace_mouse(mouse, point);
        }
    }
    fn workspace_mouse(&mut self, mouse: MouseEvent, point: Position) {
        if let Some(completion) = &mut self.completion {
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) && completion.click(point) {
                return self.accept_suggestion();
            }
            self.completion = None;
        }
        let pane = self.panes.iter().position(|r| r.contains(point));
        let pane = pane.map(|i| Focus::ALL[i]);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.click(point, pane),
            MouseEventKind::Drag(MouseButton::Left) => {
                if !self.results.drag_scrollbar(point) && pane == Some(Focus::Editor) {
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
        self.close_search(true);
        if let Some(control) = self.redis.as_ref().and_then(|r| r.control_at(point)) {
            return self.redis_control(control);
        }
        if self.redis.is_none()
            && let Some(view) = self.tables.view_at(point)
        {
            return self.show_view(view);
        }
        if self.results.click_tab(point) {
            self.focus = Focus::Results;
            return;
        }
        if self.results.drag_scrollbar(point) {
            return;
        }
        if let Some(i) = self.buttons.iter().position(|r| r.contains(point)) {
            if i == 0 && self.busy() {
                return self.cancel();
            }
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
                    None => self.tables.list.click(point.y, self.tables.len()),
                }
                self.preview();
            }
            Focus::Editor => {
                self.editor.cancel_selection();
                click_text(&mut self.editor, self.panes[1], point);
                self.editor.start_selection();
            }
            Focus::Results => {
                if self.results.click(point) {
                    self.sort_column();
                }
            }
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
        let has_status = self.busy() || !self.status.is_empty();
        let [main, status, footer] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(if has_status { 2 } else { 0 }),
            Constraint::Length(3),
        ])
        .areas(area);
        if self.connecting {
            self.form.draw(frame, main, &self.history, self.busy());
        } else {
            self.draw_workspace(frame, main);
        }
        if has_status {
            let (mark, style) = if self.busy() {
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
            Some(Popup::Value(viewer) | Popup::Row(viewer)) => viewer.draw(frame, area),
            Some(Popup::Filters(form)) => form.draw(frame, area),
            Some(Popup::AllowWrites(confirm) | Popup::Replace(confirm, ..)) => {
                confirm.draw(frame, area);
            }
            Some(Popup::Export(form)) => form.draw(frame, area),
            Some(
                Popup::Actions(picker, _) | Popup::PastQueries(picker, _) | Popup::Copy(picker, _),
            ) => {
                picker.draw(frame, area);
            }
            None => {}
        }
        if let Some(help) = &mut self.help {
            help.draw(frame, area);
        }
    }
    fn draw_footer(&mut self, frame: &mut Frame, area: Rect) {
        let run = if self.busy() { "Esc Stop" } else { "F5 Run" };
        let labels = [run, "F2 Connections", "F3 Refresh", "F1 Help"];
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
                "Ctrl+Enter run · Ctrl+P actions · Ctrl+Q quit",
                "Tab focus · / search · Ctrl+C copy · Ctrl+V paste",
            ]
        } else if shortcuts.width >= 26 {
            ["Ctrl+Enter run · Ctrl+Q", "Ctrl+P actions · / search"]
        } else if shortcuts.width >= 10 {
            ["Ctrl+P all", "Ctrl+Q"]
        } else {
            ["Ctrl+Q", ""]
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
        let inner = editor.inner(Margin::new(1, 1));
        if !is_redis {
            self.highlighter
                .paint(frame, inner, &self.editor, self.dialect);
        }
        self.draw_results(frame, results);
        if self.connection.options.production {
            for pane in self.panes {
                ui::mark_dangerous(frame, pane);
            }
        }
        self.draw_badges(frame, editor);
        self.draw_search(frame);
        if let Some(completion) = &mut self.completion {
            let (top, left) = self.editor.scroll_offset();
            let cursor = self.editor.screen_cursor();
            let x = cursor.col.saturating_sub(left as usize) as u16;
            let y = cursor.row.saturating_sub(top as usize) as u16;
            let cursor = Position::new(inner.x + x, inner.y + y);
            completion.draw(frame, cursor, area);
        }
    }
    /// Draws the search bar over the title of the searched panel.
    fn draw_search(&mut self, frame: &mut Frame) {
        let Some(search) = &mut self.search else {
            return;
        };
        let pane = self.panes[search.pane as usize];
        let area = Rect::new(pane.x + 1, pane.y, pane.width.saturating_sub(2), 1);
        let prompt = match search.pane {
            Focus::Browser => "/",
            Focus::Editor => " Find: ",
            Focus::Results if self.open_table.is_some() => " WHERE ",
            Focus::Results => " Filter loaded rows: ",
        };
        let [label, text] = Layout::horizontal([
            Constraint::Length(prompt.chars().count() as u16),
            Constraint::Min(0),
        ])
        .areas(area);
        frame.render_widget(Clear, area);
        frame.render_widget(Paragraph::new(prompt).style(ui::selected()), label);
        search.text.set_cursor_style(Style::default().reversed());
        frame.render_widget(&search.text, text);
    }
    /// Draws connection states that must never go unnoticed on the editor's bottom border.
    fn draw_badges(&self, frame: &mut Frame, editor: Rect) {
        // Each has a short form for narrow terminals.
        let mut badges = vec![];
        match self.state.transaction {
            Transaction::None => {}
            Transaction::Open => badges.push((" TRANSACTION OPEN ", " TX OPEN ")),
            Transaction::Failed => {
                badges.push((" TRANSACTION FAILED · ROLLBACK ", " TX FAILED "));
            }
        }
        if self.connection.options.production {
            badges.push(if self.state.read_only {
                (" PRODUCTION · READ ONLY ", " READ ONLY ")
            } else {
                (" PRODUCTION · WRITES ALLOWED ", " WRITES ALLOWED ")
            });
        }
        if self.state.exposed {
            badges.push((" NOT ENCRYPTED ", " NO TLS "));
        }
        let line = |short: bool| {
            let mut spans = vec![];
            for (long_form, short_form) in &badges {
                let text = if short { *short_form } else { *long_form };
                spans.push(Span::styled(text, ui::warning()));
                spans.push(Span::raw(" "));
            }
            Line::from(spans)
        };
        let room = editor.width.saturating_sub(2);
        let mut shown = line(false);
        if shown.width() as u16 > room {
            shown = line(true);
        }
        let width = (shown.width() as u16).min(room);
        let area = Rect::new(editor.right() - 1 - width, editor.bottom() - 1, width, 1);
        frame.render_widget(shown, area);
    }
    fn draw_results(&mut self, frame: &mut Frame, area: Rect) {
        let shown = if self.active_object.is_empty() {
            self.connection.label()
        } else {
            &self.active_object
        };
        let kind = match self.redis {
            Some(_) => "Key / command results",
            None => self.tables.view.label(),
        };
        let title = match self.results.filter_note() {
            Some(note) => format!(" {note} · Esc clears "),
            None if self.has_condition() => {
                let condition = self.open_table.as_ref().map_or("", |t| &t.page.condition);
                format!(" {shown} · WHERE {condition} · Esc clears ")
            }
            None => format!(" {kind} · {shown} "),
        };
        let mut block = panel(&title, self.focus == Focus::Results);
        if let Some(title) = self.results.title() {
            block = block.title_bottom(title);
        }
        frame.render_widget(block, area);
        let inner = area.inner(Margin::new(1, 1));
        let (inner, hint) = match &self.redis {
            Some(redis) => (
                redis.draw_key_info(frame, inner),
                "Select a key to inspect its value, or run a command.",
            ),
            None if self.results.draw_tabs(frame, inner) => {
                self.tables.tabs.clear();
                let below = inner.y + 1;
                let rest = Rect::new(inner.x, below, inner.width, inner.height.saturating_sub(1));
                (rest, "")
            }
            None => (
                self.tables.draw_tabs(frame, inner),
                "Run a query to see results here.",
            ),
        };
        let sorted = self.open_table.as_ref().and_then(|t| t.page.sort.as_ref());
        self.results.draw(frame, inner, hint, sorted);
    }
}

async fn open(
    saved: &SavedConnection,
    url: Option<String>,
    keyring: &Keyring,
) -> Result<Connected, ConnectError> {
    let stored = url.is_none();
    let url = match url {
        Some(url) => url,
        None => match keyring.load(saved).await {
            Ok(Some(url)) => url,
            Ok(None) => {
                let why = "No password is saved yet. Enter it once to save it.";
                return Err(ConnectError::NeedsPassword(why.into()));
            }
            Err(e) => {
                let why = format!("Cannot read the saved password: {e:#}");
                return Err(ConnectError::NeedsPassword(why));
            }
        },
    };
    let connect = async {
        let mut session = Session::connect(&url, saved.options.production).await?;
        let (tables, snapshot) = session.tables().await?;
        let columns = session.columns(&tables).await;
        Ok(Connected {
            session,
            tables,
            columns,
            snapshot,
        })
    };
    connect.await.map_err(|e: anyhow::Error| {
        let text = session::error_text(&e);
        if stored && session::wrong_password(&e) {
            ConnectError::NeedsPassword(format!("The saved password was not accepted: {text}"))
        } else {
            ConnectError::Failed(text)
        }
    })
}
/// The non-blank lines of a Redis script. Each holds one command.
fn command_lines(text: &str) -> Vec<Range<usize>> {
    let mut at = 0;
    let mut out = vec![];
    for line in text.split('\n') {
        if !line.trim().is_empty() {
            out.push(at..at + line.len());
        }
        at += line.len() + 1;
    }
    out
}
/// A case-insensitive pattern that matches exactly this text.
fn literal_pattern(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let escaped = text.chars().flat_map(|c| {
        let escape = c.is_ascii_punctuation().then_some('\\');
        escape.into_iter().chain([c])
    });
    "(?i)".chars().chain(escaped).collect()
}
fn past_items(entries: &[Entry]) -> Vec<Item> {
    // The list shows one line, so the start of a long script is enough.
    let start = |text: &str| text.chars().take(300).collect::<String>();
    let item = |entry: &Entry| Item {
        label: format!(
            "{}{}",
            if entry.pinned { "★ " } else { "" },
            start(entry.text.trim_start())
        ),
        detail: format!(
            "{}{} ms · {}",
            if entry.ok { "" } else { "failed · " },
            entry.ms,
            entry.age()
        ),
        body: entry.text.clone(),
    };
    entries.iter().map(item).collect()
}
/// The SQL editor, with the cursor after the text.
fn editor(text: &str) -> TextArea<'static> {
    let mut area = TextArea::from(text.split('\n').map(ToOwned::to_owned));
    area.set_cursor_line_style(Style::default());
    area.move_cursor(CursorMove::Bottom);
    area.move_cursor(CursorMove::End);
    area
}
