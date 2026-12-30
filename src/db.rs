use crate::{
    complete::Columns,
    sql::{self, Dialect, quote_name, quote_text},
};
use anyhow::{Result, anyhow, bail};
use futures_util::TryStreamExt;
use sqlx::{Column, Connection, Either, Executor, Row, TypeInfo, ValueRef};
use std::{
    cmp::Ordering,
    time::{Duration, Instant},
};

pub const ROW_LIMIT: usize = 10_000;
pub enum Database {
    Postgres(sqlx::PgConnection),
    Mysql(sqlx::MySqlConnection),
    Sqlite(sqlx::SqliteConnection),
    Redis(Box<crate::redis_db::RedisStore>),
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TableName {
    pub schema: String,
    pub name: String,
}
impl TableName {
    pub fn label(&self) -> String {
        if self.schema.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.schema, self.name)
        }
    }
    pub fn quoted(&self, dialect: Dialect) -> String {
        let name = quote_name(&self.name, dialect);
        if self.schema.is_empty() {
            name
        } else {
            format!("{}.{name}", quote_name(&self.schema, dialect))
        }
    }
}
/// One value as the server wrote it. `Null` stays distinct from the text "NULL".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cell {
    Null,
    Text(String),
    Number(String),
    /// `true` or `false`.
    Bool(String),
    Json(String),
    /// Hexadecimal digits after the server's own prefix, `0x` or `\\x`.
    Binary(String),
}
impl Cell {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
    pub fn as_str(&self) -> &str {
        match self {
            Self::Null => "NULL",
            Self::Text(text)
            | Self::Number(text)
            | Self::Bool(text)
            | Self::Json(text)
            | Self::Binary(text) => text,
        }
    }
    /// The value as it can be written in a statement.
    pub fn literal(&self, dialect: Dialect) -> String {
        match self {
            Self::Null => "NULL".into(),
            Self::Bool(text) => text.clone(),
            // Not every number has a plain notation, for example NaN.
            Self::Number(text) if text.parse::<f64>().is_ok_and(f64::is_finite) => text.clone(),
            Self::Binary(hex) if dialect == Dialect::Postgres => {
                format!("{}::bytea", quote_text(hex, dialect))
            }
            Self::Binary(hex) => format!("x'{}'", &hex[2..]),
            Self::Text(text) | Self::Number(text) | Self::Json(text) => quote_text(text, dialect),
        }
    }
    /// Orders values for display: numbers by size, text without regard to case, NULL last.
    pub fn compare(&self, other: &Self) -> Ordering {
        let number = |text: &str| text.parse::<f64>().ok();
        match (self, other) {
            (Self::Null, _) | (_, Self::Null) => self.is_null().cmp(&other.is_null()),
            (Self::Number(a), Self::Number(b)) => match (number(a), number(b)) {
                (Some(x), Some(y)) => x.total_cmp(&y).then_with(|| compare_digits(a, b)),
                _ => a.cmp(b),
            },
            _ => {
                let (a, b) = (self.as_str(), other.as_str());
                a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b))
            }
        }
    }
    fn hex(bytes: &[u8]) -> Self {
        use std::fmt::Write;
        let mut text = String::with_capacity(2 + bytes.len() * 2);
        text.push_str("0x");
        for byte in bytes {
            let _ = write!(text, "{byte:02x}");
        }
        Self::Binary(text)
    }
}
/// Orders integers that are equal once rounded to a float.
fn compare_digits(a: &str, b: &str) -> Ordering {
    let digits = |text: &str| text.trim_start_matches('-').to_owned();
    let (x, y) = (digits(a), digits(b));
    let order = x.len().cmp(&y.len()).then(x.cmp(&y));
    if a.starts_with('-') {
        order.reverse()
    } else {
        order
    }
}
impl std::fmt::Display for Cell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}
impl From<&str> for Cell {
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}
/// Compares text only: a NULL never equals the string "NULL".
impl PartialEq<&str> for Cell {
    fn eq(&self, other: &&str) -> bool {
        !self.is_null() && self.as_str() == *other
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ColumnInfo {
    pub name: String,
    /// Type name reported by the driver; empty when it is unknown.
    pub type_name: String,
}
impl From<&str> for ColumnInfo {
    fn from(name: &str) -> Self {
        Self {
            name: name.into(),
            type_name: String::new(),
        }
    }
}
fn column_info<C: Column>(columns: &[C]) -> Vec<ColumnInfo> {
    columns
        .iter()
        .map(|column| ColumnInfo {
            name: column.name().into(),
            type_name: match column.type_info().name() {
                "NULL" => String::new(),
                name => name.into(),
            },
        })
        .collect()
}
/// Results of a running statement, sent as they arrive.
#[derive(Debug)]
pub enum Event {
    /// The next statement of a script starts.
    Statement(String),
    /// A new result set starts, replacing the previous one.
    Columns(Vec<ColumnInfo>),
    Rows(Vec<Vec<Cell>>),
    /// Rows received beyond the display limit so far.
    Skipped(u64),
    /// Rows written to a file so far.
    Exported(u64),
}
pub type Sink<'a> = &'a mut (dyn FnMut(Event) + Send);

/// What one statement did, apart from the rows it returned.
#[derive(Clone, Copy, Debug, Default)]
pub struct Summary {
    pub affected: u64,
    pub elapsed_ms: u128,
    pub statements: usize,
}
impl Summary {
    pub fn add(&mut self, other: Self) {
        self.affected += other.affected;
        self.elapsed_ms += other.elapsed_ms;
        self.statements += other.statements;
    }
}

#[derive(Default, Debug)]
pub struct QueryResult {
    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<Vec<Cell>>,
    pub truncated: bool,
    pub summary: Summary,
}
impl QueryResult {
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Columns(columns) => {
                self.columns = columns;
                self.rows.clear();
                self.truncated = false;
            }
            Event::Rows(rows) => self.rows.extend(rows),
            Event::Skipped(_) => self.truncated = true,
            Event::Statement(_) | Event::Exported(_) => {}
        }
    }
}

// `raw_sql` uses each server's text protocol, so PostgreSQL and MySQL already send
// every type as text. Showing that text avoids lossy conversions through Rust types.
fn postgres_cell(row: &sqlx::postgres::PgRow, i: usize) -> Result<Cell> {
    let value = row.try_get_raw(i)?;
    if value.is_null() {
        return Ok(Cell::Null);
    }
    let type_info = value.type_info();
    Ok(match value.as_str() {
        Ok(text) => match type_info.name() {
            "BOOL" => Cell::Bool(if text == "t" { "true" } else { "false" }.into()),
            "INT2" | "INT4" | "INT8" | "OID" | "FLOAT4" | "FLOAT8" | "NUMERIC" => {
                Cell::Number(text.into())
            }
            "JSON" | "JSONB" => Cell::Json(text.into()),
            "BYTEA" => Cell::Binary(text.into()),
            _ => text.into(),
        },
        // SQL_ASCII databases can return bytes that are not valid UTF-8.
        Err(_) => Cell::hex(value.as_bytes().map_err(|e| anyhow!(e))?),
    })
}
fn mysql_cell(row: &sqlx::mysql::MySqlRow, i: usize) -> Result<Cell> {
    if row.try_get_raw(i)?.is_null() {
        return Ok(Cell::Null);
    }
    let type_name = row.column(i).type_info().name();
    if type_name == "BIT" {
        let bits = row.try_get_unchecked::<u64, _>(i)?;
        return Ok(Cell::Number(bits.to_string()));
    }
    let bytes = row.try_get_unchecked::<&[u8], _>(i)?;
    // The driver reports text with a `_bin` collation (including MariaDB JSON) as a
    // binary type and hides the collation, so readable values are shown as text.
    let readable = |text: &str| {
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    };
    let binary = type_name.ends_with("BINARY") || type_name.ends_with("BLOB");
    let number = matches!(
        type_name.trim_end_matches(" UNSIGNED"),
        "BOOLEAN"
            | "TINYINT"
            | "SMALLINT"
            | "MEDIUMINT"
            | "INT"
            | "BIGINT"
            | "FLOAT"
            | "DOUBLE"
            | "DECIMAL"
            | "YEAR"
    );
    Ok(match std::str::from_utf8(bytes) {
        Ok(text) if number => Cell::Number(text.into()),
        Ok(text) if type_name == "JSON" => Cell::Json(text.into()),
        Ok(text) if type_name != "GEOMETRY" && (!binary || readable(text)) => text.into(),
        _ => Cell::hex(bytes),
    })
}
fn sqlite_cell(row: &sqlx::sqlite::SqliteRow, i: usize) -> Result<Cell> {
    let value = row.try_get_raw(i)?;
    if value.is_null() {
        return Ok(Cell::Null);
    }
    // SQLite types belong to values, not columns.
    Ok(match value.type_info().name() {
        "INTEGER" => Cell::Number(row.try_get_unchecked::<i64, _>(i)?.to_string()),
        // Debug keeps the decimal point, so 1.0 is not mistaken for an integer.
        "REAL" => Cell::Number(format!("{:?}", row.try_get_unchecked::<f64, _>(i)?)),
        "TEXT" => match row.try_get_unchecked::<&str, _>(i) {
            Ok(text) => text.into(),
            Err(_) => Cell::hex(row.try_get_unchecked::<&[u8], _>(i)?),
        },
        _ => Cell::hex(row.try_get_unchecked::<&[u8], _>(i)?),
    })
}
/// How long received rows may wait before they are shown.
const FLUSH_EVERY: Duration = Duration::from_millis(50);
const BATCH: usize = 500;

macro_rules! run {
    ($conn:expr, $sql:expr, $dialect:expr, $cell:path, $limit:expr, $sink:expr) => {{
        let sink: Sink<'_> = $sink;
        let mut affected = 0;
        let mut batch = vec![];
        let (mut kept, mut skipped) = (0, 0);
        let (mut new_set, mut any_columns) = (true, false);
        let mut flush_at = tokio::time::Instant::now();
        let mut stream = sqlx::raw_sql($sql).fetch_many(&mut *$conn);
        loop {
            let waiting = !batch.is_empty() || (skipped > 0 && !new_set);
            let item = if waiting {
                match tokio::time::timeout_at(flush_at, stream.try_next()).await {
                    Ok(item) => item?,
                    Err(_) => {
                        flush(sink, &mut batch, skipped);
                        flush_at = tokio::time::Instant::now() + FLUSH_EVERY;
                        continue;
                    }
                }
            } else {
                stream.try_next().await?
            };
            match item {
                None => break,
                Some(Either::Left(done)) => {
                    affected += done.rows_affected();
                    flush(sink, &mut batch, skipped);
                    new_set = true;
                }
                Some(Either::Right(row)) => {
                    if new_set {
                        sink(Event::Columns(column_info(row.columns())));
                        (new_set, any_columns) = (false, true);
                        (kept, skipped) = (0, 0);
                        // Show the first rows of a set without delay.
                        flush_at = tokio::time::Instant::now();
                    }
                    if kept < $limit {
                        kept += 1;
                        let mut values = Vec::with_capacity(row.len());
                        for i in 0..row.len() {
                            values.push($cell(&row, i)?);
                        }
                        batch.push(values);
                    } else {
                        skipped += 1;
                    }
                    // Checked here too, because a fast stream never lets the timeout fire.
                    let now = tokio::time::Instant::now();
                    if batch.len() >= BATCH || now >= flush_at {
                        flush(sink, &mut batch, skipped);
                        flush_at = now + FLUSH_EVERY;
                        // A fast stream never waits, which would keep a cancel request or
                        // quitting from being noticed.
                        tokio::task::yield_now().await;
                    }
                }
            }
        }
        flush(sink, &mut batch, skipped);
        drop(stream);
        // A query without rows arrives like an UPDATE, so ask for its columns.
        if !any_columns
            && returns_rows($sql, $dialect)
            && let Ok(description) = (&mut *$conn).describe($sql).await
            && !description.columns().is_empty()
        {
            sink(Event::Columns(column_info(description.columns())));
        }
        // PostgreSQL counts selected rows here, and SQLite repeats an earlier count.
        if any_columns && !sql::contains_word($sql, $dialect, "RETURNING") {
            0
        } else {
            affected
        }
    }};
}
async fn sqlite_changes(connection: &mut sqlx::SqliteConnection) -> Result<i64> {
    Ok(sqlx::query_scalar("SELECT total_changes()")
        .fetch_one(connection)
        .await?)
}
fn flush(sink: Sink<'_>, batch: &mut Vec<Vec<Cell>>, skipped: u64) {
    if !batch.is_empty() {
        sink(Event::Rows(std::mem::take(batch)));
    }
    if skipped > 0 {
        sink(Event::Skipped(skipped));
    }
}
/// Statements that are safe to describe after they ran. Describing never executes them.
fn returns_rows(statement: &str, dialect: Dialect) -> bool {
    matches!(
        sql::words(statement, dialect, 1).first().map_or("", |w| w),
        "SELECT" | "WITH" | "VALUES" | "TABLE" | "SHOW" | "PRAGMA"
    )
}
impl Database {
    pub fn dialect(&self) -> Dialect {
        match self {
            Self::Mysql(_) => Dialect::Mysql,
            Self::Sqlite(_) => Dialect::Sqlite,
            Self::Postgres(_) | Self::Redis(_) => Dialect::Postgres,
        }
    }
    pub async fn connect(url: &str) -> Result<Self> {
        Ok(
            if url.starts_with("postgres:") || url.starts_with("postgresql:") {
                Self::Postgres(sqlx::PgConnection::connect(url).await?)
            } else if url.starts_with("mysql:") {
                Self::Mysql(sqlx::MySqlConnection::connect(url).await?)
            } else if url.starts_with("sqlite:") {
                Self::Sqlite(sqlx::SqliteConnection::connect(url).await?)
            } else if ["redis:", "rediss:", "valkey:", "keydb:"]
                .iter()
                .any(|prefix| url.starts_with(prefix))
            {
                Self::Redis(Box::new(crate::redis_db::RedisStore::connect(url).await?))
            } else {
                bail!("Unsupported URL scheme")
            },
        )
    }
    /// Runs one SQL statement and sends its rows to `sink` as they arrive, up to `ROW_LIMIT`.
    pub async fn run(&mut self, statement: &str, sink: Sink<'_>) -> Result<Summary> {
        self.run_up_to(ROW_LIMIT, statement, sink).await
    }
    /// Like `run`, but without a limit, for a `sink` that does not keep the rows.
    pub async fn run_all(&mut self, statement: &str, sink: Sink<'_>) -> Result<Summary> {
        self.run_up_to(usize::MAX, statement, sink).await
    }
    async fn run_up_to(
        &mut self,
        limit: usize,
        statement: &str,
        sink: Sink<'_>,
    ) -> Result<Summary> {
        let start = Instant::now();
        let dialect = self.dialect();
        let affected = match self {
            Self::Postgres(c) => run!(c, statement, dialect, postgres_cell, limit, sink),
            Self::Mysql(c) => run!(c, statement, dialect, mysql_cell, limit, sink),
            Self::Sqlite(c) => {
                let before = sqlite_changes(c).await?;
                let affected = run!(c, statement, dialect, sqlite_cell, limit, sink);
                if sqlite_changes(c).await? == before {
                    0
                } else {
                    affected
                }
            }
            Self::Redis(_) => bail!("Redis runs commands, not SQL statements"),
        };
        Ok(Summary {
            affected,
            elapsed_ms: start.elapsed().as_millis(),
            statements: 1,
        })
    }
    /// Runs a whole script and collects its last result set.
    pub async fn execute(&mut self, script: &str) -> Result<QueryResult> {
        if let Self::Redis(store) = self {
            return store.execute(script).await;
        }
        let mut result = QueryResult::default();
        for range in sql::statements(script, self.dialect()) {
            let summary = self
                .run(&script[range], &mut |event| result.apply(event))
                .await?;
            result.summary.add(summary);
        }
        Ok(result)
    }
    pub fn redis_snapshot(&self) -> crate::redis_browser::BrowserSnapshot {
        if let Self::Redis(store) = self {
            store.snapshot()
        } else {
            Default::default()
        }
    }
    pub fn configure_redis(
        &mut self,
        filter: crate::redis_browser::KeyFilter,
        restart: bool,
    ) -> Result<()> {
        if let Self::Redis(store) = self {
            store.set_filter(filter)?;
            if restart {
                store.restart();
            }
        }
        Ok(())
    }
    pub fn browser_summary(&self) -> String {
        if let Self::Redis(store) = self {
            store.summary()
        } else {
            String::new()
        }
    }
    pub fn is_redis(&self) -> bool {
        matches!(self, Self::Redis(_))
    }
    #[cfg(test)]
    pub async fn inspect(
        &mut self,
        table: &TableName,
        view: crate::schema::TableView,
    ) -> Result<QueryResult> {
        let sql = crate::schema::metadata_sql(self, table, view);
        self.execute(&sql).await
    }
    pub async fn tables(&mut self) -> Result<Vec<TableName>> {
        if let Self::Redis(store) = self {
            return store.keys().await;
        }
        let sql = match self {
            Self::Redis(_) => unreachable!(),
            Self::Postgres(_) => {
                "SELECT table_schema::text, table_name::text FROM information_schema.tables WHERE table_schema NOT IN ('pg_catalog', 'information_schema') UNION ALL SELECT schemaname::text, matviewname::text FROM pg_matviews ORDER BY 1, 2"
            }
            Self::Mysql(_) => {
                "SELECT table_schema, table_name FROM information_schema.tables WHERE table_schema = DATABASE() ORDER BY table_name"
            }
            Self::Sqlite(_) => {
                "SELECT '' AS table_schema, name AS table_name FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name"
            }
        };
        let result = self.execute(sql).await?;
        Ok(result
            .rows
            .into_iter()
            .map(|r| TableName {
                schema: r[0].to_string(),
                name: r[1].to_string(),
            })
            .collect())
    }
    /// The columns of every listed table, in table order.
    pub async fn columns(&mut self, tables: &[TableName]) -> Result<Columns> {
        // Read without `run`, because there can be more columns than ROW_LIMIT.
        macro_rules! read {
            ($conn:expr, $sql:expr, $cell:path) => {{
                let mut columns = Columns::new();
                let mut rows = sqlx::raw_sql($sql).fetch(&mut *$conn);
                while let Some(row) = rows.try_next().await? {
                    let table = TableName {
                        schema: $cell(&row, 0)?.to_string(),
                        name: $cell(&row, 1)?.to_string(),
                    };
                    let column = $cell(&row, 2)?.to_string();
                    columns.entry(table).or_insert_with(Vec::new).push(column);
                }
                columns
            }};
        }
        Ok(match self {
            Self::Redis(_) => Columns::new(),
            Self::Postgres(c) => read!(
                c,
                "SELECT n.nspname::text, t.relname::text, a.attname::text FROM pg_attribute a JOIN pg_class t ON t.oid=a.attrelid JOIN pg_namespace n ON n.oid=t.relnamespace WHERE a.attnum>0 AND NOT a.attisdropped AND t.relkind IN ('r','p','v','m','f') AND n.nspname NOT IN ('pg_catalog','information_schema','pg_toast') ORDER BY t.oid, a.attnum",
                postgres_cell
            ),
            Self::Mysql(c) => read!(
                c,
                "SELECT table_schema, table_name, column_name FROM information_schema.columns WHERE table_schema = DATABASE() ORDER BY table_name, ordinal_position",
                mysql_cell
            ),
            Self::Sqlite(_) => {
                let mut columns = Columns::new();
                for table in tables {
                    let name = quote_text(&table.name, Dialect::Sqlite);
                    let sql =
                        format!("SELECT name FROM pragma_table_xinfo({name}) WHERE hidden<>1");
                    // A view can refer to a table that no longer exists.
                    if let Ok(found) = self.execute(&sql).await {
                        let names = found.rows.iter().map(|row| row[0].to_string());
                        columns.insert(table.clone(), names.collect());
                    }
                }
                columns
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn names(result: &QueryResult) -> Vec<&str> {
        result.columns.iter().map(|c| c.name.as_str()).collect()
    }
    #[tokio::test]
    async fn sqlite_values_keep_null_and_storage_class() {
        let mut db = Database::connect("sqlite::memory:").await.unwrap();
        let r = db
            .execute("CREATE TABLE v (a TEXT, b TEXT, r REAL, big INTEGER, flag BOOLEAN, day DATETIME, bad TEXT); INSERT INTO v VALUES (NULL, 'NULL', 1.0, 9223372036854775807, 1, '2026-01-02', CAST(X'ff41' AS TEXT)); SELECT * FROM v")
            .await
            .unwrap();
        assert!(r.rows[0][0].is_null());
        assert_ne!(r.rows[0][0], "NULL");
        assert_eq!(
            r.rows[0][1..],
            [
                "NULL",
                "1.0",
                "9223372036854775807",
                "1",
                "2026-01-02",
                "0xff41"
            ]
        );
        assert_eq!(r.columns[2].type_name, "REAL");
        assert_eq!(r.columns[3].type_name, "INTEGER");
    }
    #[tokio::test]
    async fn sqlite_full_session_and_multi_statement() {
        let mut db = Database::connect("sqlite::memory:").await.unwrap();
        let r = db.execute("CREATE TABLE \"a b\" (id INTEGER, title TEXT, data BLOB); INSERT INTO \"a b\" VALUES (42, 'hello 🌍', X'00FF'); SELECT *, NULL AS missing FROM \"a b\";").await.unwrap();
        assert_eq!(r.rows[0][..3], ["42", "hello 🌍", "0x00ff"]);
        assert!(r.rows[0][3].is_null());
        assert_eq!(names(&r), ["id", "title", "data", "missing"]);
        assert_eq!(r.summary.statements, 3);
        let tables = db.tables().await.unwrap();
        assert_eq!(tables[0].name, "a b");
        let page = crate::preview::Page::new(tables[0].clone());
        assert!(db.execute(&page.sql(Dialect::Sqlite)).await.is_ok());
        assert!(db.execute("SELECT invalid FROM missing").await.is_err());
        assert!(db.execute("SELECT 1").await.is_ok());
    }
    #[tokio::test]
    async fn a_last_query_without_rows_replaces_earlier_results() {
        let mut db = Database::connect("sqlite::memory:").await.unwrap();
        for (script, columns, rows) in [
            ("SELECT 1 AS a; SELECT 2 AS b WHERE 0", vec!["b"], 0),
            (
                "WITH x AS (SELECT 1 AS id) SELECT id FROM x WHERE 0",
                vec!["id"],
                0,
            ),
            (
                "SELECT 1 AS a; CREATE TABLE t(id INTEGER); -- done",
                vec!["a"],
                1,
            ),
            ("SELECT 1 AS a; INSERT INTO t VALUES (1)", vec!["a"], 1),
        ] {
            let r = db.execute(script).await.unwrap();
            assert_eq!((names(&r), r.rows.len()), (columns, rows), "{script}");
        }
    }
    #[tokio::test]
    async fn result_memory_is_bounded() {
        let mut db = Database::connect("sqlite::memory:").await.unwrap();
        let r = db.execute("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<10005) SELECT x FROM n").await.unwrap();
        assert_eq!(r.rows.len(), ROW_LIMIT);
        assert!(r.truncated);
    }
    #[test]
    fn identifiers_are_quoted() {
        let t = TableName {
            schema: "a\"b".into(),
            name: "x`y".into(),
        };
        assert_eq!(t.quoted(Dialect::Postgres), "\"a\"\"b\".\"x`y\"");
        assert_eq!(t.quoted(Dialect::Mysql), "`a\"b`.`x``y`");
    }
    #[tokio::test]
    async fn empty_select_preserves_column_headers() {
        let mut db = Database::connect("sqlite::memory:").await.unwrap();
        let r = db
            .execute("SELECT 1 AS id, 'value' AS name WHERE 0")
            .await
            .unwrap();
        assert!(r.rows.is_empty());
        assert_eq!(names(&r), ["id", "name"]);
    }
    #[tokio::test]
    #[ignore = "requires DBRUST_TEST_POSTGRES_URL"]
    async fn postgres_session_when_configured() {
        let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
        let mut db = Database::connect(&url).await.unwrap();
        let r=db.execute("SELECT 42::bigint AS id, true AS enabled, 1.25::numeric AS amount, '{\"a\":1}'::jsonb AS doc, '2026-11-10'::date AS day, NULL::text AS missing").await.unwrap();
        assert_eq!(
            r.rows[0][..5],
            ["42", "true", "1.25", "{\"a\": 1}", "2026-11-10"]
        );
        assert!(r.rows[0][5].is_null());
        let r=db.execute("CREATE TEMP TABLE dbrust_test (id integer); INSERT INTO dbrust_test VALUES (7); SELECT * FROM dbrust_test;").await.unwrap();
        assert_eq!(r.rows[0][0], "7");
        assert!(db.execute("SELECT broken FROM nowhere").await.is_err());
        assert_eq!(db.execute("SELECT 1 AS ok").await.unwrap().rows[0][0], "1");
        assert!(db.tables().await.is_ok());
        db.execute("CREATE UNIQUE INDEX dbrust_test_id ON dbrust_test(id); CREATE TEMP TABLE dbrust_child (parent integer REFERENCES dbrust_test(id), doubled integer GENERATED ALWAYS AS (parent*2) STORED)").await.unwrap();
        let schema = db
            .execute("SELECT nspname FROM pg_namespace WHERE oid=pg_my_temp_schema()")
            .await
            .unwrap()
            .rows[0][0]
            .to_string();
        let table = TableName {
            schema,
            name: "dbrust_child".into(),
        };
        for view in crate::schema::TableView::ALL {
            let r = db.inspect(&table, view).await.unwrap();
            if view == crate::schema::TableView::Columns {
                assert_eq!(r.rows.len(), 2);
            }
            if view == crate::schema::TableView::ForeignKeys {
                assert_eq!(r.rows.len(), 1);
            }
            if view == crate::schema::TableView::Definition {
                assert!(
                    r.rows
                        .iter()
                        .any(|r| r[2].as_str().contains("GENERATED ALWAYS AS"))
                );
            }
        }
        db.execute("BEGIN").await.unwrap();
        db.execute("INSERT INTO dbrust_test VALUES (8); INSERT INTO dbrust_test VALUES (9);")
            .await
            .unwrap();
        db.execute("COMMIT").await.unwrap();
        assert_eq!(
            db.execute("SELECT count(*) FROM dbrust_test")
                .await
                .unwrap()
                .rows[0][0],
            "3"
        );
    }
    #[tokio::test]
    #[ignore = "requires DBRUST_TEST_POSTGRES_URL"]
    async fn postgres_values_match_server_text_when_configured() {
        let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
        let mut db = Database::connect(&url).await.unwrap();
        db.execute("CREATE TYPE pg_temp.mood AS ENUM ('happy'); CREATE TYPE pg_temp.pair AS (a int, b text); CREATE DOMAIN pg_temp.positive AS int CHECK (VALUE > 0)")
            .await
            .unwrap();
        for (expression, expected) in [
            ("ARRAY['a','b c']", "{a,\"b c\"}"),
            ("ARRAY[[1,2],[3,NULL]]", "{{1,2},{3,NULL}}"),
            ("interval '1 day 2 hours'", "1 day 02:00:00"),
            ("'10.0.0.1'::inet", "10.0.0.1"),
            ("'infinity'::timestamptz", "infinity"),
            (
                "'2026-01-02 03:04:05.6+00'::timestamptz",
                "2026-01-02 03:04:05.6+00",
            ),
            ("'03:04:05+00'::timetz", "03:04:05+00"),
            ("'NaN'::numeric", "NaN"),
            (
                "0.12345678901234567890123456789012345678::numeric",
                "0.12345678901234567890123456789012345678",
            ),
            (
                "123456789012345678901234567890123::numeric",
                "123456789012345678901234567890123",
            ),
            ("0.1::float8", "0.1"),
            ("int4range(1,5)", "[1,5)"),
            ("1::oid", "1"),
            ("B'101'", "101"),
            ("false", "false"),
            ("'t'::text", "t"),
            ("'\\x00ff'::bytea", "\\x00ff"),
            ("'{\"b\":1,\"a\":1.10}'::json", "{\"b\":1,\"a\":1.10}"),
            ("'happy'::pg_temp.mood", "happy"),
            ("ROW(1,'x')::pg_temp.pair", "(1,x)"),
            ("5::pg_temp.positive", "5"),
            ("'NULL'::text", "NULL"),
        ] {
            let r = db.execute(&format!("SELECT {expression}")).await.unwrap();
            assert_eq!(r.rows[0][0], expected, "{expression}");
        }
        let r = db.execute("SELECT NULL::int[]").await.unwrap();
        assert!(r.rows[0][0].is_null());
        assert_eq!(r.columns[0].type_name, "INT4[]");
    }
    #[tokio::test]
    #[ignore = "requires DBRUST_TEST_POSTGRES_URL"]
    async fn postgres_lists_and_inspects_materialized_views_when_configured() {
        let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
        let mut db = Database::connect(&url).await.unwrap();
        db.execute("DROP SCHEMA IF EXISTS dbrust_views CASCADE; CREATE SCHEMA dbrust_views; CREATE MATERIALIZED VIEW dbrust_views.totals AS SELECT 1::numeric(6,2) AS amount")
            .await
            .unwrap();
        let tables = db.tables().await.unwrap();
        let view = tables.iter().find(|t| t.name == "totals").cloned();
        let view = view.expect("materialized view is listed");
        let columns = db
            .inspect(&view, crate::schema::TableView::Columns)
            .await
            .unwrap();
        assert_eq!(columns.rows[0][1..3], ["amount", "numeric(6,2)"]);
        let definition = db
            .inspect(&view, crate::schema::TableView::Definition)
            .await
            .unwrap();
        assert!(
            definition
                .rows
                .iter()
                .any(|r| r[0] == "view" && r[2].as_str().contains("SELECT"))
        );
        db.execute("DROP SCHEMA dbrust_views CASCADE")
            .await
            .unwrap();
    }
    #[tokio::test]
    #[ignore = "requires DBRUST_TEST_MYSQL_URL"]
    async fn mysql_session_when_configured() {
        let url = std::env::var("DBRUST_TEST_MYSQL_URL").expect("Set DBRUST_TEST_MYSQL_URL");
        let mut db = Database::connect(&url).await.unwrap();
        let r = db
            .execute("SELECT 42 AS id, CAST(1.25 AS DECIMAL(5,2)) AS amount, NULL AS missing")
            .await
            .unwrap();
        assert_eq!(r.rows[0][..2], ["42", "1.25"]);
        assert!(r.rows[0][2].is_null());
        assert!(db.tables().await.is_ok());
        db.execute("CREATE TABLE dbrust_parent(id INTEGER PRIMARY KEY); CREATE TABLE dbrust_child(id INTEGER PRIMARY KEY, parent_id INTEGER, name VARCHAR(50) DEFAULT 'hello', FOREIGN KEY (parent_id) REFERENCES dbrust_parent(id)); CREATE INDEX dbrust_child_name ON dbrust_child(name);").await.unwrap();
        let schema = db.execute("SELECT DATABASE()").await.unwrap().rows[0][0].to_string();
        let table = TableName {
            schema,
            name: "dbrust_child".into(),
        };
        for view in crate::schema::TableView::ALL {
            let r = db.inspect(&table, view).await.unwrap();
            if view == crate::schema::TableView::Columns {
                assert_eq!(r.rows.len(), 3);
            }
            if view == crate::schema::TableView::Indexes {
                assert!(r.rows.len() >= 2);
            }
            if view == crate::schema::TableView::ForeignKeys {
                assert_eq!(r.rows.len(), 1);
            }
            if view == crate::schema::TableView::Definition {
                assert!(r.rows[0][1].as_str().contains("CREATE TABLE"));
            }
        }
        db.execute("DROP TABLE dbrust_child; DROP TABLE dbrust_parent;")
            .await
            .unwrap();
    }
    #[tokio::test]
    #[ignore = "requires DBRUST_TEST_MYSQL_URL"]
    async fn mysql_values_match_server_text_when_configured() {
        let url = std::env::var("DBRUST_TEST_MYSQL_URL").expect("Set DBRUST_TEST_MYSQL_URL");
        let mut db = Database::connect(&url).await.unwrap();
        let r = db
            .execute(
                "CREATE TEMPORARY TABLE dbrust_values (
                    id BIGINT UNSIGNED, qty INT UNSIGNED, tiny TINYINT UNSIGNED, flag TINYINT(1),
                    ts TIMESTAMP NULL, long_time TIME, before_midnight TIME, amount DECIMAL(40,30),
                    bits BIT(3), doc JSON, code VARCHAR(10) COLLATE utf8mb4_bin, kind ENUM('a','b'),
                    raw_bytes VARBINARY(4), place POINT, word VARCHAR(10), missing INT UNSIGNED);
                INSERT INTO dbrust_values VALUES (18446744073709551615, 7, 255, 1,
                    '2026-01-02 03:04:05', '100:00:00', '-01:00:00', 1.123456789012345678901234567890,
                    b'101', '{\"a\": 1}', 'Straße', 'a', X'00FF', POINT(1,2), 'NULL', NULL);
                SELECT * FROM dbrust_values",
            )
            .await
            .unwrap();
        let row = &r.rows[0];
        assert_eq!(
            row[..13],
            [
                "18446744073709551615",
                "7",
                "255",
                "1",
                "2026-01-02 03:04:05",
                "100:00:00",
                "-01:00:00",
                "1.123456789012345678901234567890",
                "5",
                "{\"a\": 1}",
                "Straße",
                "a",
                "0x00ff"
            ]
        );
        assert!(row[13].as_str().starts_with("0x"));
        assert_eq!(row[14], "NULL");
        assert!(row[15].is_null());
        assert_eq!(r.columns[1].type_name, "INT UNSIGNED");
        let table = "dbrust_listed";
        db.execute(&format!("CREATE TABLE {table} (id INT)"))
            .await
            .unwrap();
        let listed = db.tables().await.unwrap();
        db.execute(&format!("DROP TABLE {table}")).await.unwrap();
        assert!(listed.iter().any(|t| t.name == table));
    }
    #[tokio::test]
    #[ignore = "requires a running PostgreSQL server"]
    async fn postgres_columns_are_complete_and_in_order() {
        let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
        let mut db = Database::connect(&url).await.unwrap();
        // More columns than a result can hold.
        db.execute(
            "DROP SCHEMA IF EXISTS dbrust_columns CASCADE; CREATE SCHEMA dbrust_columns;
             DO $$ DECLARE names text; BEGIN
               SELECT string_agg('c' || i || ' int', ',') INTO names FROM generate_series(1, 1500) i;
               FOR t IN 1..7 LOOP
                 EXECUTE 'CREATE TABLE dbrust_columns.t' || t || '(' || names || ')';
               END LOOP;
             END $$;
             CREATE TABLE dbrust_columns.\"Odd\"(z int, gone int, a int);
             ALTER TABLE dbrust_columns.\"Odd\" DROP COLUMN gone;
             CREATE MATERIALIZED VIEW dbrust_columns.m AS SELECT 1 AS one",
        )
        .await
        .unwrap();
        let columns = db.columns(&[]).await.unwrap();
        let of = |name: &str| {
            let schema = "dbrust_columns".into();
            let name = name.into();
            &columns[&TableName { schema, name }]
        };
        assert_eq!(of("Odd"), &["z", "a"]);
        assert_eq!(of("m"), &["one"]);
        assert_eq!((of("t7").len(), of("t7")[1499].as_str()), (1500, "c1500"));
        assert!(!columns.keys().any(|t| t.schema == "pg_catalog"));
        db.execute("DROP SCHEMA dbrust_columns CASCADE")
            .await
            .unwrap();
    }
    #[tokio::test]
    #[ignore = "requires a running MySQL server"]
    async fn mysql_columns_are_in_table_order() {
        let url = std::env::var("DBRUST_TEST_MYSQL_URL").expect("Set DBRUST_TEST_MYSQL_URL");
        let mut db = Database::connect(&url).await.unwrap();
        db.execute(
            "DROP TABLE IF EXISTS dbrust_columns; CREATE TABLE dbrust_columns(z int, `a b` int)",
        )
        .await
        .unwrap();
        let columns = db.columns(&[]).await.unwrap();
        let tables = db.tables().await.unwrap();
        let table = tables.iter().find(|t| t.name == "dbrust_columns").unwrap();
        assert_eq!(columns[table], ["z", "a b"]);
        db.execute("DROP TABLE dbrust_columns").await.unwrap();
    }
}
