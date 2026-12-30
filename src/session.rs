//! A live connection plus everything needed to cancel its work, notice an open
//! transaction, and reconnect after the server goes away.

use crate::{
    complete::Columns,
    connection,
    db::{Database, Event, QueryResult, Sink, Summary, TableName},
    export::{Destination, Export},
    preview::{self, Page},
    redis_browser::{BrowserSnapshot, KeyFilter},
    schema::{self, TableView},
    sql::{self, Dialect},
};
use anyhow::{Context, Result, anyhow, bail};
use sqlx::postgres::{PgDatabaseError, PgErrorPosition};
use std::{
    ops::Range,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, watch};
use unicode_width::UnicodeWidthStr;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Asks running work to stop. The first request cancels it; the second gives up on the
/// connection when the server does not answer.
pub struct Cancel(watch::Sender<u8>);
pub struct Signal(watch::Receiver<u8>);
pub fn cancellation() -> (Cancel, Signal) {
    let (sender, receiver) = watch::channel(0);
    (Cancel(sender), Signal(receiver))
}
impl Cancel {
    /// Returns how many times cancellation has been requested, including this one.
    pub fn request(&self) -> u8 {
        self.0.send_modify(|n| *n = n.saturating_add(1));
        *self.0.borrow()
    }
}
impl Signal {
    /// Waits for the next request. Never returns when nobody can make one any more.
    pub async fn raised(&mut self) {
        if self.0.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transaction {
    #[default]
    None,
    Open,
    /// PostgreSQL refuses further statements until a rollback.
    Failed,
}

/// What the user must be able to see about the connection at all times.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub transaction: Transaction,
    pub read_only: bool,
    /// Data travels to another machine without encryption.
    pub exposed: bool,
}

/// A unit of database work requested by the interface.
pub enum Work {
    /// Runs these parts of the editor text, in order.
    Script {
        text: String,
        ranges: Vec<Range<usize>>,
    },
    Inspect(TableName, TableView),
    /// Loads one page of a table.
    Page(Box<Page>),
    /// Writes the rows of every page to a file.
    Export(Box<Page>, Destination),
    Tables {
        filter: KeyFilter,
        restart: bool,
    },
    /// Allows or forbids writes until the connection ends.
    SetReadOnly(bool),
}
pub enum Output {
    /// Rows were already sent as events.
    Done(Summary),
    /// A complete result, used for Redis replies.
    Whole(QueryResult),
    Tables {
        tables: Vec<TableName>,
        columns: Columns,
        summary: String,
        snapshot: BrowserSnapshot,
    },
    /// Like `Done`, with the key columns that were looked up for the page.
    Page(Summary, Vec<String>),
    /// The number of rows in the new file.
    Exported(u64, PathBuf),
    AccessChanged,
}
pub struct Report {
    pub outcome: Result<Output>,
    pub cancelled: bool,
    /// Something the user must know about the connection, such as lost session state.
    pub notice: Option<String>,
    pub state: State,
}

/// Stops the statement running on a connection from outside that connection.
#[derive(Clone)]
enum Canceller {
    /// Uses a second connection to run this statement.
    Remote {
        url: String,
        sql: String,
    },
    Sqlite(Arc<AtomicBool>),
    /// Redis commands cannot be interrupted, only abandoned.
    Abandon,
}
impl Canceller {
    async fn new(db: &mut Database, url: &str) -> Result<Self> {
        Ok(match db {
            Database::Postgres(_) => Self::Remote {
                url: url.into(),
                sql: format!(
                    "SELECT pg_cancel_backend({})",
                    scalar(db, "SELECT pg_backend_pid()").await?
                ),
            },
            Database::Mysql(_) => Self::Remote {
                url: url.into(),
                sql: format!("KILL QUERY {}", scalar(db, "SELECT CONNECTION_ID()").await?),
            },
            Database::Sqlite(connection) => {
                let stop = Arc::new(AtomicBool::new(false));
                let flag = stop.clone();
                connection
                    .lock_handle()
                    .await?
                    .set_progress_handler(1000, move || !flag.load(Ordering::Relaxed));
                Self::Sqlite(stop)
            }
            Database::Redis(_) => Self::Abandon,
        })
    }
    async fn cancel(self) -> Result<()> {
        match self {
            Self::Remote { url, sql } => {
                let request = async {
                    Database::connect(&url).await?.execute(&sql).await?;
                    Ok(())
                };
                tokio::time::timeout(CONNECT_TIMEOUT, request)
                    .await
                    .unwrap_or_else(|_| Err(anyhow!("no answer from the server")))
            }
            Self::Sqlite(stop) => {
                stop.store(true, Ordering::Relaxed);
                Ok(())
            }
            Self::Abandon => Ok(()),
        }
    }
    fn reset(&self) {
        if let Self::Sqlite(stop) = self {
            stop.store(false, Ordering::Relaxed);
        }
    }
}

pub struct Session {
    db: Database,
    /// Includes the password, which stays in memory only while connected.
    url: String,
    canceller: Canceller,
    /// Every new connection starts read-only.
    production: bool,
    state: State,
    /// The connection is known to be dead and is reopened before the next use.
    lost: bool,
}
impl Session {
    pub async fn connect(url: &str, production: bool) -> Result<Self> {
        tokio::time::timeout(CONNECT_TIMEOUT, Self::open(url, production))
            .await
            .unwrap_or_else(|_| Err(anyhow!("Connection timed out")))
    }
    async fn open(url: &str, production: bool) -> Result<Self> {
        let mut db = Database::connect(url).await?;
        let canceller = Canceller::new(&mut db, url).await?;
        if production {
            set_read_only(&mut db, true)
                .await
                .context("Cannot make the connection read-only")?;
        }
        let exposed = !connection::is_local(url) && !encrypted(&mut db, url).await;
        Ok(Self {
            db,
            url: url.into(),
            canceller,
            production,
            state: State {
                transaction: Transaction::None,
                read_only: production,
                exposed,
            },
            lost: false,
        })
    }
    pub fn is_redis(&self) -> bool {
        self.db.is_redis()
    }
    pub fn dialect(&self) -> Dialect {
        self.db.dialect()
    }
    pub fn state(&self) -> State {
        self.state
    }
    #[cfg(test)]
    pub async fn execute(&mut self, script: &str) -> Result<QueryResult> {
        self.db.execute(script).await
    }
    pub async fn tables(&mut self) -> Result<(Vec<TableName>, BrowserSnapshot)> {
        let tables = self.db.tables().await?;
        Ok((tables, self.db.redis_snapshot()))
    }
    /// The columns to suggest. Everything else works without them, so an error is not reported.
    pub async fn columns(&mut self, tables: &[TableName]) -> Columns {
        match self.db.columns(tables).await {
            Ok(columns) => columns,
            Err(_) => {
                self.track_transaction("", false).await;
                Columns::default()
            }
        }
    }

    /// Does one unit of work, honoring cancellation and reconnecting if the server is gone.
    pub async fn perform(&mut self, work: Work, mut signal: Signal, sink: Sink<'_>) -> Report {
        if self.lost
            && let Err(e) = self.reconnect().await
        {
            return self.report(Err(e.context("Still not connected")), false, None);
        }
        self.canceller.reset();
        let canceller = self.canceller.clone();
        let mut cancel_request = None;
        let mut cancelled = false;
        let outcome = {
            let work = self.work(work, sink);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    outcome = &mut work => break Some(outcome),
                    () = signal.raised() => match canceller {
                        // The interrupt always works, and dropping a `:memory:` database loses it.
                        Canceller::Sqlite(_) if cancelled => {}
                        Canceller::Remote { .. } | Canceller::Sqlite(_) if !cancelled => {
                            cancelled = true;
                            cancel_request = Some(tokio::spawn(canceller.clone().cancel()));
                        }
                        _ => {
                            cancelled = true;
                            break None;
                        }
                    }
                }
            }
        };
        let Some(outcome) = outcome else {
            let notice = self
                .recover("Stopped waiting; the server may still finish the query")
                .await;
            return self.report(Err(anyhow!("Cancelled")), true, Some(notice));
        };
        let mut notice = None;
        if let Some(request) = cancel_request {
            // Wait for the request to finish so it cannot hit the next statement.
            if let Ok(Err(e)) = request.await {
                notice = Some(format!("The cancel request failed: {e}."));
            }
        }
        if let Err(e) = &outcome
            && connection_lost(e)
        {
            notice = Some(self.recover("Connection lost").await);
        }
        let cancelled = cancelled && outcome.is_err();
        self.report(outcome, cancelled, notice)
    }
    fn report(&self, outcome: Result<Output>, cancelled: bool, notice: Option<String>) -> Report {
        Report {
            outcome,
            cancelled,
            notice,
            state: self.state,
        }
    }
    async fn work(&mut self, work: Work, sink: Sink<'_>) -> Result<Output> {
        match work {
            Work::Script { text, ranges } if self.db.is_redis() => {
                let commands: Vec<&str> = ranges.into_iter().map(|r| &text[r]).collect();
                Ok(Output::Whole(self.db.execute(&commands.join("\n")).await?))
            }
            Work::Script { text, ranges } => {
                Ok(Output::Done(self.script(&text, ranges, sink).await?))
            }
            Work::Inspect(table, view) => {
                if let Database::Redis(store) = &mut self.db {
                    return Ok(Output::Whole(store.inspect(&table.name).await?));
                }
                let query = schema::metadata_sql(&self.db, &table, view);
                Ok(Output::Done(self.statement(&query, sink).await?))
            }
            Work::Page(mut page) => {
                let key = match page.key.take() {
                    Some(key) => key,
                    None => self.key_columns(&page.table).await?,
                };
                page.key = Some(key.clone());
                let sql = page.sql(self.db.dialect());
                Ok(Output::Page(self.statement(&sql, sink).await?, key))
            }
            Work::Export(page, to) => {
                let export = Export::create(&to)?;
                let sql = page.all_sql(self.db.dialect());
                let rows = self.export_to(export, &sql, sink).await?;
                Ok(Output::Exported(rows, to.path))
            }
            Work::Tables { filter, restart } => {
                self.db.configure_redis(filter, restart)?;
                let tables = self.db.tables().await;
                if tables.is_err() {
                    self.track_transaction("", false).await;
                }
                let tables = tables?;
                Ok(Output::Tables {
                    columns: self.columns(&tables).await,
                    tables,
                    summary: self.db.browser_summary(),
                    snapshot: self.db.redis_snapshot(),
                })
            }
            Work::SetReadOnly(read_only) => self.change_access(read_only).await,
        }
    }
    async fn key_columns(&mut self, table: &TableName) -> Result<Vec<String>> {
        let sql = preview::key_sql(&self.db, table);
        let mut found = QueryResult::default();
        self.statement(&sql, &mut |event| found.apply(event))
            .await?;
        let names = found.rows.iter().filter_map(|row| row.first());
        Ok(names.map(ToString::to_string).collect())
    }
    /// Writes the rows of a query to a file as they arrive.
    pub async fn export_to(
        &mut self,
        mut export: Export,
        sql: &str,
        sink: Sink<'_>,
    ) -> Result<u64> {
        let failed = Notify::new();
        let mut failure = None;
        let mut reported = Instant::now();
        let mut write = |event: Event| {
            if failure.is_some() {
                return;
            }
            if let Err(e) = export.apply(&event) {
                failure = Some(e);
                failed.notify_one();
            } else if reported.elapsed() >= Duration::from_millis(200) {
                reported = Instant::now();
                sink(Event::Exported(export.rows()));
            }
        };
        let canceller = self.canceller.clone();
        let outcome = {
            let work = self.db.run_all(sql, &mut write);
            tokio::pin!(work);
            tokio::select! {
                outcome = &mut work => outcome,
                // Nothing more can be written, so do not wait for the remaining rows.
                () = failed.notified() => {
                    let _ = canceller.cancel().await;
                    work.await
                }
            }
        };
        self.track_transaction(sql, outcome.is_ok()).await;
        if let Some(e) = failure {
            return Err(e.context("The export stopped"));
        }
        outcome?;
        export.finish()
    }
    async fn change_access(&mut self, read_only: bool) -> Result<Output> {
        if self.state.transaction != Transaction::None {
            bail!("Finish the open transaction first; it keeps the access it started with");
        }
        set_read_only(&mut self.db, read_only).await?;
        self.state.read_only = read_only;
        Ok(Output::AccessChanged)
    }
    /// Runs statements one at a time and stops at the first error.
    async fn script(
        &mut self,
        text: &str,
        ranges: Vec<Range<usize>>,
        sink: Sink<'_>,
    ) -> Result<Summary> {
        if ranges.is_empty() {
            bail!("Write a query first");
        }
        let total = ranges.len();
        let mut summary = Summary::default();
        for (i, range) in ranges.into_iter().enumerate() {
            let statement = &text[range.clone()];
            sink(Event::Statement(statement.into()));
            let done = self.statement(statement, &mut *sink).await;
            summary.add(done.map_err(|e| {
                let mut explained = explain(&e, text, range);
                if total > 1 {
                    explained += &format!("\n\nStatement {} of {total} failed. ", i + 1);
                    explained += if i == 0 {
                        "The rest did not run."
                    } else {
                        "Earlier statements ran, later ones did not."
                    };
                }
                e.context(Explained(explained))
            })?);
        }
        Ok(summary)
    }
    async fn statement(&mut self, statement: &str, sink: Sink<'_>) -> Result<Summary> {
        let outcome = self.db.run(statement, sink).await;
        self.track_transaction(statement, outcome.is_ok()).await;
        outcome
    }
    async fn track_transaction(&mut self, statement: &str, succeeded: bool) {
        let words = sql::words(statement, self.db.dialect(), 5);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        self.state.transaction = match &self.db {
            Database::Postgres(_) => after_postgres(self.state.transaction, &words, succeeded),
            Database::Mysql(_) => after_mysql(self.state.transaction, &words, succeeded),
            // SQLite ends transactions by itself after some errors, so ask it. It refuses to
            // nest transactions, and a new one takes no lock.
            Database::Sqlite(_)
                if self.state.transaction != Transaction::None
                    || matches!(words.first(), Some(&("BEGIN" | "SAVEPOINT"))) =>
            {
                if self.db.execute("BEGIN").await.is_ok()
                    && self.db.execute("ROLLBACK").await.is_ok()
                {
                    Transaction::None
                } else {
                    Transaction::Open
                }
            }
            Database::Sqlite(_) | Database::Redis(_) => return,
        };
    }

    async fn reconnect(&mut self) -> Result<()> {
        if let Database::Redis(store) = &mut self.db {
            store.reconnect(&self.url).await?;
            store.read_only = self.production;
            self.state.read_only = self.production;
            self.lost = false;
        } else {
            *self = Self::connect(&self.url, self.production).await?;
        }
        Ok(())
    }
    /// Reopens a dead connection and explains what was lost. Never repeats a statement.
    async fn recover(&mut self, reason: &str) -> String {
        let had_transaction = self.state.transaction != Transaction::None;
        let could_write = self.production && !self.state.read_only;
        self.state.transaction = Transaction::None;
        self.lost = true;
        let lost = match (self.db.is_redis(), had_transaction) {
            (true, _) => "",
            (false, true) => {
                " Your open transaction was rolled back; temporary tables and session settings are gone."
            }
            (false, false) => " Temporary tables and session settings are gone.",
        };
        match self.reconnect().await {
            Ok(()) => {
                let access = if could_write {
                    " Writes are blocked again."
                } else {
                    ""
                };
                format!("{reason}. Reconnected.{lost}{access} The query was not run again.")
            }
            Err(e) => format!(
                "{reason}.{lost} Could not reconnect: {}. The next query tries again.",
                error_text(&e)
            ),
        }
    }
}

/// Guards against accidental writes. SQL and scripts can still lift it on purpose.
async fn set_read_only(db: &mut Database, read_only: bool) -> Result<()> {
    let mode = if read_only { "ONLY" } else { "WRITE" };
    let statement = match db {
        Database::Postgres(_) => {
            format!("SET SESSION CHARACTERISTICS AS TRANSACTION READ {mode}")
        }
        Database::Mysql(_) => format!("SET SESSION TRANSACTION READ {mode}"),
        Database::Sqlite(_) => format!("PRAGMA query_only = {}", u8::from(read_only)),
        Database::Redis(store) => {
            store.read_only = read_only;
            return Ok(());
        }
    };
    db.execute(&statement).await?;
    Ok(())
}
/// Unknown counts as encrypted, so that a warning is always justified.
async fn encrypted(db: &mut Database, url: &str) -> bool {
    match db {
        Database::Postgres(_) => {
            let query = "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
            scalar(db, query)
                .await
                .map_or(true, |ssl| ssl.starts_with('t'))
        }
        Database::Mysql(_) => match db.execute("SHOW SESSION STATUS LIKE 'Ssl_cipher'").await {
            Ok(status) => status
                .rows
                .first()
                .and_then(|row| row.get(1))
                .is_none_or(|cipher| !cipher.as_str().is_empty()),
            Err(_) => true,
        },
        Database::Sqlite(_) => true,
        Database::Redis(_) => url.starts_with("rediss:"),
    }
}
async fn scalar(db: &mut Database, query: &str) -> Result<String> {
    let result = db.execute(query).await?;
    let cell = result.rows.first().and_then(|row| row.first());
    Ok(cell
        .ok_or_else(|| anyhow!("No value returned"))?
        .to_string())
}

/// The server does not say whether a transaction is open, but its rules are strict enough to
/// follow. Asking with a query would break a later `SET TRANSACTION ISOLATION LEVEL`.
fn after_postgres(before: Transaction, words: &[&str], succeeded: bool) -> Transaction {
    use Transaction::{Failed, None, Open};
    match (words, succeeded) {
        (["BEGIN", ..] | ["START", "TRANSACTION", ..], true) => Open,
        (["ROLLBACK" | "ABORT", rest @ ..], true) if rest.contains(&"TO") => Open,
        (["COMMIT" | "END" | "ROLLBACK" | "ABORT", rest @ ..], true) if chains(rest) => Open,
        // A failing COMMIT, for example on a deferred constraint, ends the transaction too.
        (["COMMIT" | "END", ..], _) => None,
        (["ROLLBACK" | "ABORT", ..] | ["PREPARE", "TRANSACTION", ..], true) => None,
        (_, true) => before,
        (_, false) if before == None => None,
        (_, false) => Failed,
    }
}
fn after_mysql(before: Transaction, words: &[&str], succeeded: bool) -> Transaction {
    use Transaction::{None, Open};
    match words {
        _ if !succeeded => before,
        ["BEGIN", ..] | ["START", "TRANSACTION", ..] => Open,
        ["ROLLBACK", rest @ ..] if rest.contains(&"TO") => before,
        ["COMMIT" | "ROLLBACK", rest @ ..] if chains(rest) => Open,
        ["COMMIT" | "ROLLBACK", ..] => None,
        ["CREATE" | "DROP", "TEMPORARY", ..] => before,
        // These commit implicitly.
        [
            "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "RENAME" | "GRANT" | "REVOKE" | "LOCK"
            | "ANALYZE" | "OPTIMIZE" | "REPAIR" | "FLUSH",
            ..,
        ] => None,
        _ => before,
    }
}
/// `COMMIT AND CHAIN` starts a new transaction, `COMMIT AND NO CHAIN` does not.
fn chains(words: &[&str]) -> bool {
    words.contains(&"CHAIN") && !words.contains(&"NO")
}

/// A complete explanation of an error for the user.
#[derive(Debug)]
struct Explained(String);
impl std::fmt::Display for Explained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The readable text of an error, without the repetition in the driver's own error chain.
pub fn error_text(error: &anyhow::Error) -> String {
    if let Some(explained) = error.downcast_ref::<Explained>() {
        return explained.0.clone();
    }
    let mut parts = vec![];
    for cause in error.chain() {
        if let Some(sqlx::Error::Database(e)) = cause.downcast_ref::<sqlx::Error>() {
            parts.push(e.to_string());
            break;
        }
        parts.push(cause.to_string());
        if cause.is::<sqlx::Error>() || cause.is::<redis::RedisError>() {
            break;
        }
    }
    parts.join(": ")
}
/// Adds what the server knows about an error in `text[statement]`: where it is and how to fix it.
fn explain(error: &anyhow::Error, text: &str, statement: Range<usize>) -> String {
    let mut out = error_text(error);
    let server = match error.downcast_ref::<sqlx::Error>() {
        Some(sqlx::Error::Database(e)) => e.try_downcast_ref::<PgDatabaseError>(),
        _ => None,
    };
    let mut located = false;
    if let Some(e) = server {
        out = format!("{} ({})", e.message(), e.code());
        match e.position() {
            Some(PgErrorPosition::Original(position)) => {
                let before = text[statement.clone()].chars().take(position.max(1) - 1);
                let offset = before.map(char::len_utf8).sum::<usize>();
                out += &format!("\n\n{}", excerpt(text, statement.start + offset));
                located = true;
            }
            Some(PgErrorPosition::Internal { position, query }) => {
                let before = query.chars().take(position.max(1) - 1);
                let offset = before.map(char::len_utf8).sum::<usize>();
                out += &format!("\n\nInside a function:\n{}", excerpt(query, offset));
            }
            None => {}
        }
        for (label, value) in [
            ("Detail", e.detail()),
            ("Hint", e.hint()),
            ("Where", e.r#where()),
        ] {
            if let Some(value) = value {
                out += &format!("\n\n{label}: {value}");
            }
        }
    }
    let line = text[..statement.start].matches('\n').count() + 1;
    if !located && line > 1 {
        out += &format!("\n\nThe statement starts on line {line}.");
    }
    out
}
/// Shows the line around `offset` with a marker below it.
fn excerpt(text: &str, offset: usize) -> String {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].lines().next().unwrap_or_default();
    let column = text[start..offset].chars().count();
    // Keep the marker in view on long lines.
    let skip = column.saturating_sub(30);
    let shown: String = line
        .chars()
        .skip(skip)
        .take(60)
        .map(|c| if c == '\t' { ' ' } else { c })
        .collect();
    let before: String = shown.chars().take(column - skip).collect();
    format!(
        "Line {}, column {}:\n  {shown}\n  {}^",
        text[..offset].matches('\n').count() + 1,
        column + 1,
        " ".repeat(before.width())
    )
}

pub fn wrong_password(error: &anyhow::Error) -> bool {
    if let Some(error) = error.downcast_ref::<redis::RedisError>() {
        return error.kind() == redis::ErrorKind::AuthenticationFailed
            || matches!(error.code(), Some("WRONGPASS" | "NOAUTH"));
    }
    error_code(error).is_some_and(|code| matches!(code.as_str(), "28P01" | "28000" | "1045"))
}
/// The PostgreSQL SQLSTATE or MySQL error number.
fn error_code(error: &anyhow::Error) -> Option<String> {
    let Some(sqlx::Error::Database(error)) = error.downcast_ref::<sqlx::Error>() else {
        return None;
    };
    error
        .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
        .map(|e| e.number().to_string())
        .or_else(|| error.code().map(Into::into))
}

fn connection_lost(error: &anyhow::Error) -> bool {
    if let Some(error) = error.downcast_ref::<redis::RedisError>() {
        return !error.is_timeout() && (error.is_connection_dropped() || error.is_io_error());
    }
    match error.downcast_ref::<sqlx::Error>() {
        Some(sqlx::Error::Io(_) | sqlx::Error::Protocol(_) | sqlx::Error::Tls(_)) => true,
        // PostgreSQL shutdowns and MySQL idle timeouts arrive as ordinary errors.
        Some(sqlx::Error::Database(_)) => error_code(error).is_some_and(|code| {
            matches!(
                code.as_str(),
                "57P01" | "57P02" | "57P03" | "57P05" | "25P03" | "1927" | "4031"
            )
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tokio::{
        io::copy_bidirectional,
        net::{TcpListener, TcpStream},
        sync::watch,
    };

    /// The statement ranges are the same for the simple scripts used here.
    fn script(sql: &str) -> Work {
        let ranges = sql::statements(sql, Dialect::Postgres);
        Work::Script {
            text: sql.into(),
            ranges,
        }
    }
    /// Runs `sql` to the end and returns the report with the collected rows.
    async fn run(session: &mut Session, sql: &str) -> (Report, QueryResult) {
        let (_cancel, signal) = cancellation();
        let mut result = QueryResult::default();
        let report = session
            .perform(script(sql), signal, &mut |event| result.apply(event))
            .await;
        (report, result)
    }
    /// Runs `sql` and requests cancellation at each delay.
    async fn run_cancelled(session: &mut Session, sql: &str, delays: &[u64]) -> Report {
        let (cancel, signal) = cancellation();
        let requests = async {
            for delay in delays {
                tokio::time::sleep(Duration::from_millis(*delay)).await;
                cancel.request();
            }
            std::future::pending::<()>().await;
        };
        let mut ignore = |_| {};
        tokio::select! {
            report = session.perform(script(sql), signal, &mut ignore) => report,
            () = requests => unreachable!(),
        }
    }
    fn failure(report: &Report) -> String {
        match &report.outcome {
            Ok(_) => panic!("expected an error"),
            Err(e) => error_text(e),
        }
    }

    #[test]
    fn transactions_are_followed_statement_by_statement() {
        use Transaction::{Failed, None, Open};
        let step = |mysql: bool, before, sql: &str, ok| {
            let dialect = if mysql {
                Dialect::Mysql
            } else {
                Dialect::Postgres
            };
            let words = sql::words(sql, dialect, 5);
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            if mysql {
                after_mysql(before, &words, ok)
            } else {
                after_postgres(before, &words, ok)
            }
        };
        for (before, sql, ok, after) in [
            (None, "begin", true, Open),
            (None, "START TRANSACTION READ ONLY", true, Open),
            (None, "SELECT 1/0", false, None),
            (Open, "SELECT 1", true, Open),
            (Open, "SELECT 1/0", false, Failed),
            (Failed, "ROLLBACK TO SAVEPOINT a", true, Open),
            (Failed, "ROLLBACK", true, None),
            (Open, "COMMIT AND CHAIN", true, Open),
            (Open, "COMMIT AND NO CHAIN", true, None),
            (Open, "COMMIT", false, None),
            (Open, "PREPARE TRANSACTION 'x'", true, None),
            (Open, "PREPARE q AS SELECT 1", true, Open),
        ] {
            assert_eq!(step(false, before, sql, ok), after, "postgres: {sql}");
        }
        for (before, sql, ok, after) in [
            (None, "START TRANSACTION", true, Open),
            (Open, "SELECT nope", false, Open),
            (Open, "CREATE TEMPORARY TABLE t (a INT)", true, Open),
            (Open, "CREATE TABLE t (a INT)", true, None),
            (Open, "ROLLBACK TO a", true, Open),
            (Open, "COMMIT WORK AND CHAIN", true, Open),
            (Open, "ROLLBACK", true, None),
        ] {
            assert_eq!(step(true, before, sql, ok), after, "mysql: {sql}");
        }
    }

    #[tokio::test]
    async fn sqlite_rows_arrive_before_the_query_ends() {
        let mut session = Session::connect("sqlite::memory:", false).await.unwrap();
        let (_cancel, signal) = cancellation();
        let mut events = vec![];
        let sql = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30000)
                   SELECT i FROM n";
        let report = session
            .perform(script(sql), signal, &mut |event| events.push(event))
            .await;
        assert!(report.outcome.is_ok());
        assert!(matches!(&events[0], Event::Statement(_)));
        assert!(matches!(&events[1], Event::Columns(c) if c[0].name == "i"));
        assert!(matches!(&events[2], Event::Rows(rows) if rows.len() == 1));
        let rows: usize = events
            .iter()
            .map(|e| if let Event::Rows(r) = e { r.len() } else { 0 })
            .sum();
        assert_eq!(rows, 10_000);
        assert!(matches!(events.last(), Some(Event::Skipped(20_000))));
    }

    #[tokio::test]
    async fn sqlite_cancel_keeps_the_database_and_later_queries_work() {
        let mut session = Session::connect("sqlite::memory:", false).await.unwrap();
        run(
            &mut session,
            "CREATE TABLE kept(a); INSERT INTO kept VALUES (7)",
        )
        .await;
        let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n)
                       SELECT max(i) FROM n";
        let start = Instant::now();
        let report = run_cancelled(&mut session, endless, &[50, 0]).await;
        assert!(report.cancelled);
        assert!(start.elapsed() < Duration::from_secs(5));
        let (report, result) = run(&mut session, "SELECT a FROM kept").await;
        assert!(report.outcome.is_ok());
        assert_eq!(result.rows[0][0], "7");
    }

    #[tokio::test]
    async fn sqlite_transactions_and_partial_scripts_are_reported() {
        let mut session = Session::connect("sqlite::memory:", false).await.unwrap();
        let (report, _) = run(&mut session, "BEGIN; CREATE TABLE t(a)").await;
        assert_eq!(report.state.transaction, Transaction::Open);
        let (report, _) = run(
            &mut session,
            "INSERT INTO t VALUES (1); SELECT nope; SELECT 1",
        )
        .await;
        assert_eq!(report.state.transaction, Transaction::Open);
        let message = failure(&report);
        assert!(
            message.contains("Statement 2 of 3 failed. Earlier"),
            "{message}"
        );
        assert_eq!(message.matches("nope").count(), 1, "{message}");
        let (report, _) = run(&mut session, "COMMIT").await;
        assert_eq!(report.state.transaction, Transaction::None);
        let (_, result) = run(&mut session, "SELECT count(*) FROM t").await;
        assert_eq!(result.rows[0][0], "1");
    }

    /// Forwards connections to `target`. Connections opened while `stall` is false stop
    /// forwarding for good once it becomes true, like a dropped NAT entry.
    async fn proxy(target: String) -> (u16, watch::Sender<bool>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stall, stalled) = watch::channel(false);
        tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                let mut server = TcpStream::connect(&target).await.unwrap();
                let mut stalled = stalled.clone();
                tokio::spawn(async move {
                    let opened_stalled = *stalled.borrow();
                    let stop = async {
                        if opened_stalled || stalled.wait_for(|s| *s).await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    };
                    tokio::select! {
                        _ = copy_bidirectional(&mut client, &mut server) => {}
                        // Keep both sockets open without answering.
                        () = stop => std::future::pending::<()>().await,
                    }
                });
            }
        });
        (port, stall)
    }
    /// Checks cancelling, dropping, and reconnecting on a real server.
    async fn cancel_and_reconnect(url: &str, sleep: &str, id: &str, kill: &str) {
        let mut session = Session::connect(url, false).await.unwrap();
        let start = Instant::now();
        let report = run_cancelled(&mut session, sleep, &[200]).await;
        assert!(report.cancelled, "{:?}", report.notice);
        assert_eq!(report.notice, None);
        assert!(start.elapsed() < Duration::from_secs(5));

        // The same connection is still usable, and a late cancel does not hit it.
        let (report, before) = run(&mut session, id).await;
        assert!(report.outcome.is_ok());

        // The server closes the connection.
        run(&mut session, "BEGIN").await;
        let mut other = Database::connect(url).await.unwrap();
        other
            .execute(&kill.replace("{}", before.rows[0][0].as_str()))
            .await
            .unwrap();
        let (report, _) = run(&mut session, id).await;
        assert!(report.outcome.is_err());
        assert!(!report.cancelled);
        assert_eq!(report.state.transaction, Transaction::None);
        let notice = report.notice.unwrap();
        assert!(notice.contains("Connection lost. Reconnected."), "{notice}");
        assert!(notice.contains("transaction was rolled back"), "{notice}");
        let (report, after) = run(&mut session, id).await;
        assert!(report.outcome.is_ok());
        assert_ne!(after.rows[0][0].as_str(), before.rows[0][0].as_str());

        // The network stops answering: the second request gives up on the connection.
        let mut proxied = url::Url::parse(url).unwrap();
        let target = format!(
            "{}:{}",
            proxied.host_str().unwrap(),
            proxied.port().unwrap()
        );
        let (port, stall) = proxy(target).await;
        proxied.set_port(Some(port)).unwrap();
        let mut session = Session::connect(proxied.as_str(), false).await.unwrap();
        stall.send(true).unwrap();
        let start = Instant::now();
        let report = run_cancelled(&mut session, sleep, &[200, 300]).await;
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(report.cancelled);
        let notice = report.notice.unwrap();
        assert!(notice.contains("Reconnected."), "{notice}");
        assert!(run(&mut session, id).await.0.outcome.is_ok());
    }
    #[tokio::test]
    #[ignore = "requires a running PostgreSQL server"]
    async fn postgres_cancel_and_reconnect() {
        let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
        cancel_and_reconnect(
            &url,
            "SELECT pg_sleep(30)",
            "SELECT pg_backend_pid()",
            "SELECT pg_terminate_backend({})",
        )
        .await;
        let mut session = Session::connect(&url, false).await.unwrap();
        let sql = "SELECT 1;\n\nSELECT 'é',\n  nme FROM (SELECT 1 AS name) t";
        let (report, _) = run(&mut session, sql).await;
        let message = failure(&report);
        assert!(
            message.contains("\"nme\" does not exist (42703)"),
            "{message}"
        );
        assert!(message.contains("Line 4, column 3:\n    nme FROM (SELECT 1 AS name) t\n    ^"));
        assert!(message.contains("Hint: Perhaps you meant"), "{message}");
        let (report, _) = run(
            &mut session,
            "BEGIN; SET TRANSACTION ISOLATION LEVEL SERIALIZABLE; SELECT 1",
        )
        .await;
        assert!(report.outcome.is_ok(), "{}", failure(&report));
        assert_eq!(report.state.transaction, Transaction::Open);
        let report = run_cancelled(&mut session, "SELECT pg_sleep(30)", &[100]).await;
        assert_eq!(report.state.transaction, Transaction::Failed);
        let (report, _) = run(&mut session, "ROLLBACK").await;
        assert_eq!(report.state.transaction, Transaction::None);
    }
    #[tokio::test]
    #[ignore = "requires a running MySQL server"]
    async fn mysql_cancel_and_reconnect() {
        let url = std::env::var("DBRUST_TEST_MYSQL_URL").expect("Set DBRUST_TEST_MYSQL_URL");
        // An interrupted SLEEP() succeeds on MySQL, so cancel a query that must fail.
        cancel_and_reconnect(
            &url,
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 900)
             SELECT count(*) FROM n a, n b, n c, n d",
            "SELECT CONNECTION_ID()",
            "KILL {}",
        )
        .await;
    }
    /// Uses its own logical database, because other tests count the keys in theirs.
    fn redis_url() -> String {
        let url = std::env::var("DBRUST_TEST_REDIS_URL").expect("Set DBRUST_TEST_REDIS_URL");
        let mut url = url::Url::parse(&url).unwrap();
        url.set_path("/9");
        url.into()
    }
    #[tokio::test]
    #[ignore = "requires a running Redis server"]
    async fn redis_abandons_slow_commands_and_reconnects() {
        let url = redis_url();
        let mut session = Session::connect(&url, false).await.unwrap();
        let start = Instant::now();
        let report = run_cancelled(&mut session, "BLPOP dbrust:never 10", &[100]).await;
        assert!(report.cancelled);
        assert!(report.notice.unwrap().contains("may still finish"));
        let (report, _) = run(&mut session, "PING").await;
        assert!(report.outcome.is_ok());
        assert!(start.elapsed() < Duration::from_secs(5));

        let id = session.execute("CLIENT ID").await.unwrap().rows[0]
            .last()
            .unwrap()
            .to_string();
        let mut other = Database::connect(&url).await.unwrap();
        other
            .execute(&format!("CLIENT KILL ID {id}"))
            .await
            .unwrap();
        let (report, _) = run(&mut session, "PING").await;
        assert!(
            report
                .notice
                .unwrap()
                .contains("Connection lost. Reconnected.")
        );
        assert!(run(&mut session, "PING").await.0.outcome.is_ok());
    }

    /// Checks that a production connection only writes after it is allowed to.
    async fn guards_writes(url: &str, setup: &str, write: &str) {
        let mut other = Database::connect(url).await.unwrap();
        other.execute(setup).await.unwrap();
        let mut session = Session::connect(url, true).await.unwrap();
        assert!(session.state().read_only);
        let (report, _) = run(&mut session, write).await;
        assert!(report.outcome.is_err(), "{write} was not blocked");
        let (_cancel, signal) = cancellation();
        let work = Work::SetReadOnly(false);
        let report = session.perform(work, signal, &mut |_| {}).await;
        assert!(report.outcome.is_ok(), "{}", failure(&report));
        assert!(!report.state.read_only);
        let (report, _) = run(&mut session, write).await;
        assert!(report.outcome.is_ok(), "{}", failure(&report));

        let notice = session.recover("Connection lost").await;
        assert!(notice.contains("Writes are blocked again."), "{notice}");
        assert!(session.state().read_only);
        let (report, _) = run(&mut session, write).await;
        assert!(report.outcome.is_err());
    }
    #[tokio::test]
    async fn sqlite_production_connections_guard_writes() {
        let path = std::env::temp_dir().join(format!("dbrust-guard-{}.db", std::process::id()));
        let url = format!("sqlite://{}?mode=rwc", path.display());
        guards_writes(&url, "CREATE TABLE t(a)", "INSERT INTO t VALUES (1)").await;
        std::fs::remove_file(path).unwrap();
    }
    #[tokio::test]
    #[ignore = "requires a running PostgreSQL server"]
    async fn postgres_production_connections_guard_writes() {
        let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
        let setup = "DROP TABLE IF EXISTS dbrust_guard; CREATE TABLE dbrust_guard(a int)";
        guards_writes(&url, setup, "INSERT INTO dbrust_guard VALUES (1)").await;
        let ddl = "ALTER TABLE dbrust_guard ADD COLUMN IF NOT EXISTS b int";
        guards_writes(&url, setup, ddl).await;
        let mut db = Database::connect(&url).await.unwrap();
        db.execute("DROP TABLE dbrust_guard").await.unwrap();
        let encrypted = encrypted(&mut db, &url).await;
        assert!(!encrypted, "the test server is expected to run without TLS");
    }
    #[tokio::test]
    #[ignore = "requires a running MySQL server"]
    async fn mysql_production_connections_guard_writes() {
        let url = std::env::var("DBRUST_TEST_MYSQL_URL").expect("Set DBRUST_TEST_MYSQL_URL");
        let setup = "DROP TABLE IF EXISTS dbrust_guard; CREATE TABLE dbrust_guard(a int)";
        guards_writes(&url, setup, "INSERT INTO dbrust_guard VALUES (1)").await;
        let mut plain = url::Url::parse(&url).unwrap();
        plain.query_pairs_mut().append_pair("ssl-mode", "DISABLED");
        let mut db = Database::connect(plain.as_str()).await.unwrap();
        db.execute("DROP TABLE dbrust_guard").await.unwrap();
        assert!(!encrypted(&mut db, &url).await);
    }
    #[tokio::test]
    #[ignore = "requires a running Redis server"]
    async fn redis_production_connections_guard_writes() {
        let url = redis_url();
        guards_writes(&url, "DEL dbrust:guard", "SET dbrust:guard 1").await;
        let mut session = Session::connect(&url, true).await.unwrap();
        for allowed in [
            "GET dbrust:guard",
            "OBJECT ENCODING dbrust:guard",
            "PING",
            "CONFIG GET maxmemory",
            "EVAL_RO 'return 1' 0",
        ] {
            let (report, _) = run(&mut session, allowed).await;
            assert!(report.outcome.is_ok(), "{allowed}: {}", failure(&report));
        }
        for blocked in [
            "GET dbrust:guard\nDEL dbrust:guard",
            "del dbrust:guard",
            "EVAL 'return 1' 0",
            "CONFIG SET maxmemory 0",
            "FLUSHALL",
            "CLIENT KILL ID 1",
            "PUBLISH a b",
            "SORT dbrust:guard STORE x",
        ] {
            let (report, _) = run(&mut session, blocked).await;
            assert!(failure(&report).contains("read-only"), "{blocked}");
        }
        let mut db = Database::connect(&url).await.unwrap();
        let value = db.execute("GET dbrust:guard").await.unwrap();
        assert_eq!(value.rows[0][1], "1");
        db.execute("DEL dbrust:guard").await.unwrap();
    }
    /// Rows that arrive faster than they are read must not hold back a cancel request.
    async fn cancels_a_fast_stream(url: &str, query: &str) {
        let mut session = Session::connect(url, false).await.unwrap();
        let (cancel, signal) = cancellation();
        let work = Work::Script {
            text: query.into(),
            ranges: sql::statements(query, session.dialect()),
        };
        let mut asked = false;
        let mut received = 0;
        let report = session
            .perform(work, signal, &mut |event| match event {
                Event::Rows(rows) => {
                    received = rows.len() as u64;
                    if !asked {
                        asked = true;
                        cancel.request();
                    }
                }
                Event::Skipped(rows) => received = rows,
                _ => {}
            })
            .await;
        assert!(report.cancelled, "read {received} rows to the end");
        assert_eq!(session.execute("SELECT 7").await.unwrap().rows[0][0], "7");
    }
    #[tokio::test]
    async fn sqlite_cancels_a_fast_stream() {
        let query = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000000) SELECT i FROM n";
        cancels_a_fast_stream("sqlite::memory:", query).await;
    }
    #[tokio::test]
    #[ignore = "requires a running PostgreSQL server"]
    async fn postgres_cancels_a_fast_stream() {
        let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
        let query = "SELECT i FROM generate_series(1, 3000000) i";
        cancels_a_fast_stream(&url, query).await;
    }
    #[tokio::test]
    #[ignore = "requires a running MySQL server"]
    async fn mysql_cancels_a_fast_stream() {
        let url = std::env::var("DBRUST_TEST_MYSQL_URL").expect("Set DBRUST_TEST_MYSQL_URL");
        let query = "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 999) SELECT x.i FROM n x, n y, n z WHERE z.i < 5";
        cancels_a_fast_stream(&url, query).await;
    }
}
