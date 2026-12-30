//! A live connection plus everything needed to cancel its work, notice an open
//! transaction, and reconnect after the server goes away.

use crate::{
    db::{Database, QueryResult, Sink, Summary, TableName},
    redis_browser::{BrowserSnapshot, KeyFilter},
    schema::{self, TableView},
    sql,
};
use anyhow::{Result, anyhow, bail};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;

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

/// A unit of database work requested by the interface.
pub enum Work {
    Script(String),
    Inspect(TableName, TableView),
    Tables { filter: KeyFilter, restart: bool },
}
pub enum Output {
    /// Rows were already sent as events.
    Done(Summary),
    /// A complete result, used for Redis replies.
    Whole(QueryResult),
    Tables {
        tables: Vec<TableName>,
        summary: String,
        snapshot: BrowserSnapshot,
    },
}
pub struct Report {
    pub outcome: Result<Output>,
    pub cancelled: bool,
    /// Something the user must know about the connection, such as lost session state.
    pub notice: Option<String>,
    pub transaction: Transaction,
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
    transaction: Transaction,
    /// The connection is known to be dead and is reopened before the next use.
    lost: bool,
}
impl Session {
    pub async fn connect(url: &str) -> Result<Self> {
        tokio::time::timeout(CONNECT_TIMEOUT, Self::open(url))
            .await
            .unwrap_or_else(|_| Err(anyhow!("Connection timed out")))
    }
    async fn open(url: &str) -> Result<Self> {
        let mut db = Database::connect(url).await?;
        let canceller = Canceller::new(&mut db, url).await?;
        Ok(Self {
            db,
            url: url.into(),
            canceller,
            transaction: Transaction::None,
            lost: false,
        })
    }
    pub fn is_redis(&self) -> bool {
        self.db.is_redis()
    }
    #[cfg(test)]
    pub async fn execute(&mut self, script: &str) -> Result<QueryResult> {
        self.db.execute(script).await
    }
    pub async fn tables(&mut self) -> Result<(Vec<TableName>, BrowserSnapshot)> {
        let tables = self.db.tables().await?;
        Ok((tables, self.db.redis_snapshot()))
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
            transaction: self.transaction,
        }
    }
    async fn work(&mut self, work: Work, sink: Sink<'_>) -> Result<Output> {
        match work {
            Work::Script(script) if self.db.is_redis() => {
                Ok(Output::Whole(self.db.execute(&script).await?))
            }
            Work::Script(script) => Ok(Output::Done(self.script(&script, sink).await?)),
            Work::Inspect(table, view) => {
                if let Database::Redis(store) = &mut self.db {
                    return Ok(Output::Whole(store.inspect(&table.name).await?));
                }
                let query = schema::metadata_sql(&self.db, &table, view);
                Ok(Output::Done(self.statement(&query, sink).await?))
            }
            Work::Tables { filter, restart } => {
                self.db.configure_redis(filter, restart)?;
                let tables = self.db.tables().await;
                if tables.is_err() {
                    self.track_transaction("", false).await;
                }
                Ok(Output::Tables {
                    tables: tables?,
                    summary: self.db.browser_summary(),
                    snapshot: self.db.redis_snapshot(),
                })
            }
        }
    }
    /// Runs statements one at a time and stops at the first error.
    async fn script(&mut self, script: &str, sink: Sink<'_>) -> Result<Summary> {
        let dialect = self.db.dialect();
        let statements = sql::statements(script, dialect);
        if statements.is_empty() {
            bail!("Write a query first");
        }
        let total = statements.len();
        let mut summary = Summary::default();
        for (i, range) in statements.into_iter().enumerate() {
            let done = self.statement(&script[range], &mut *sink).await;
            summary.add(done.map_err(|e| {
                if total == 1 {
                    return e;
                }
                e.context(format!(
                    "Statement {} of {total} failed; {}",
                    i + 1,
                    if i == 0 {
                        "the rest did not run"
                    } else {
                        "earlier statements ran, later ones did not"
                    }
                ))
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
        self.transaction = match &self.db {
            Database::Postgres(_) => after_postgres(self.transaction, &words, succeeded),
            Database::Mysql(_) => after_mysql(self.transaction, &words, succeeded),
            // SQLite ends transactions by itself after some errors, so ask it. It refuses to
            // nest transactions, and a new one takes no lock.
            Database::Sqlite(_)
                if self.transaction != Transaction::None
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
            self.lost = false;
        } else {
            *self = Self::connect(&self.url).await?;
        }
        Ok(())
    }
    /// Reopens a dead connection and explains what was lost. Never repeats a statement.
    async fn recover(&mut self, reason: &str) -> String {
        let had_transaction = self.transaction != Transaction::None;
        self.transaction = Transaction::None;
        self.lost = true;
        let lost = match (self.db.is_redis(), had_transaction) {
            (true, _) => "",
            (false, true) => {
                " Your open transaction was rolled back; temporary tables and session settings are gone."
            }
            (false, false) => " Temporary tables and session settings are gone.",
        };
        match self.reconnect().await {
            Ok(()) => format!("{reason}. Reconnected.{lost} The query was not run again."),
            Err(e) => format!(
                "{reason}.{lost} Could not reconnect: {}. The next query tries again.",
                error_text(&e)
            ),
        }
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

/// The readable text of an error, without the repetition in the driver's own error chain.
pub fn error_text(error: &anyhow::Error) -> String {
    let mut parts = vec![];
    for cause in error.chain() {
        parts.push(cause.to_string());
        if cause.is::<sqlx::Error>() || cause.is::<redis::RedisError>() {
            break;
        }
    }
    parts.join(": ")
}

fn connection_lost(error: &anyhow::Error) -> bool {
    if let Some(error) = error.downcast_ref::<redis::RedisError>() {
        return !error.is_timeout() && (error.is_connection_dropped() || error.is_io_error());
    }
    match error.downcast_ref::<sqlx::Error>() {
        Some(sqlx::Error::Io(_) | sqlx::Error::Protocol(_) | sqlx::Error::Tls(_)) => true,
        Some(sqlx::Error::Database(error)) => {
            // PostgreSQL shutdowns and MySQL idle timeouts arrive as ordinary errors.
            let code = error
                .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
                .map(|e| e.number().to_string())
                .or_else(|| error.code().map(Into::into))
                .unwrap_or_default();
            matches!(
                code.as_str(),
                "57P01" | "57P02" | "57P03" | "57P05" | "25P03" | "1927" | "4031"
            )
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Event;
    use std::time::Instant;
    use tokio::{
        io::copy_bidirectional,
        net::{TcpListener, TcpStream},
        sync::watch,
    };

    fn script(sql: &str) -> Work {
        Work::Script(sql.into())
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
                sql::Dialect::Mysql
            } else {
                sql::Dialect::Postgres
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
        let mut session = Session::connect("sqlite::memory:").await.unwrap();
        let (_cancel, signal) = cancellation();
        let mut events = vec![];
        let sql = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30000)
                   SELECT i FROM n";
        let report = session
            .perform(script(sql), signal, &mut |event| events.push(event))
            .await;
        assert!(report.outcome.is_ok());
        assert!(matches!(&events[0], Event::Columns(c) if c[0].name == "i"));
        assert!(matches!(&events[1], Event::Rows(rows) if rows.len() == 1));
        let rows: usize = events
            .iter()
            .map(|e| if let Event::Rows(r) = e { r.len() } else { 0 })
            .sum();
        assert_eq!(rows, 10_000);
        assert!(matches!(events.last(), Some(Event::Skipped(20_000))));
    }

    #[tokio::test]
    async fn sqlite_cancel_keeps_the_database_and_later_queries_work() {
        let mut session = Session::connect("sqlite::memory:").await.unwrap();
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
        let mut session = Session::connect("sqlite::memory:").await.unwrap();
        let (report, _) = run(&mut session, "BEGIN; CREATE TABLE t(a)").await;
        assert_eq!(report.transaction, Transaction::Open);
        let (report, _) = run(
            &mut session,
            "INSERT INTO t VALUES (1); SELECT nope; SELECT 1",
        )
        .await;
        assert_eq!(report.transaction, Transaction::Open);
        let message = failure(&report);
        assert!(
            message.starts_with(
                "Statement 2 of 3 failed; earlier statements ran, later ones did not: "
            ),
            "{message}"
        );
        assert_eq!(message.matches("nope").count(), 1, "{message}");
        let (report, _) = run(&mut session, "COMMIT").await;
        assert_eq!(report.transaction, Transaction::None);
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
        let mut session = Session::connect(url).await.unwrap();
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
        assert_eq!(report.transaction, Transaction::None);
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
        let mut session = Session::connect(proxied.as_str()).await.unwrap();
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
        let mut session = Session::connect(&url).await.unwrap();
        let (report, _) = run(
            &mut session,
            "BEGIN; SET TRANSACTION ISOLATION LEVEL SERIALIZABLE; SELECT 1",
        )
        .await;
        assert!(report.outcome.is_ok(), "{}", failure(&report));
        assert_eq!(report.transaction, Transaction::Open);
        let report = run_cancelled(&mut session, "SELECT pg_sleep(30)", &[100]).await;
        assert_eq!(report.transaction, Transaction::Failed);
        let (report, _) = run(&mut session, "ROLLBACK").await;
        assert_eq!(report.transaction, Transaction::None);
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
    #[tokio::test]
    #[ignore = "requires a running Redis server"]
    async fn redis_abandons_slow_commands_and_reconnects() {
        let url = std::env::var("DBRUST_TEST_REDIS_URL").expect("Set DBRUST_TEST_REDIS_URL");
        let mut session = Session::connect(&url).await.unwrap();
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
}
