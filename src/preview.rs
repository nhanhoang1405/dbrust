//! One page of a table: sorting, filtering, and paging happen on the server.

use crate::{
    db::{Cell, Database, TableName},
    sql::{Dialect, Kind, Token, quote_name, quote_text, statements, tokens},
};
use anyhow::{Result, bail};

pub const PAGE_SIZE: usize = 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub table: TableName,
    /// The column name and whether the order is descending.
    pub sort: Option<(String, bool)>,
    /// SQL that follows `WHERE`, typed by the user.
    pub condition: String,
    /// Counts from zero.
    pub number: usize,
    /// Columns that identify a row, once they are known. Empty when the table has none.
    pub key: Option<Vec<String>>,
}
impl Page {
    pub fn new(table: TableName) -> Self {
        Self {
            table,
            sort: None,
            condition: String::new(),
            number: 0,
            key: None,
        }
    }
    /// Without a key, rows can move between pages.
    pub fn is_stable(&self) -> bool {
        self.key.as_ref().is_none_or(|key| !key.is_empty())
    }
    /// Goes to ascending, then descending, then back to the table's own order.
    pub fn cycle_sort(&mut self, column: &str) {
        self.sort = match &self.sort {
            Some((name, false)) if name == column => Some((column.into(), true)),
            Some((name, true)) if name == column => None,
            _ => Some((column.into(), false)),
        };
        self.number = 0;
    }
    pub fn set_condition(&mut self, condition: &str, dialect: Dialect) -> Result<()> {
        let condition = condition.trim().trim_end_matches(';');
        // A second statement or a comment would change the query around the condition.
        let comment = |t: &Token| t.kind == Kind::Comment;
        if statements(condition, dialect).len() > 1
            || tokens(condition, dialect).iter().any(comment)
        {
            bail!("Enter one condition, without semicolons or comments");
        }
        self.condition = condition.into();
        self.number = 0;
        Ok(())
    }
    /// Also requires `column` to have this value.
    pub fn require(&mut self, column: &str, value: &Cell, dialect: Dialect) {
        let name = quote_name(column, dialect);
        let test = match (value, dialect) {
            (Cell::Null, _) => format!("{name} IS NULL"),
            // PostgreSQL converts quoted text to the column's own type, so 0.1 finds a real 0.1.
            (_, Dialect::Postgres) => format!("{name} = {}", quote_text(value.as_str(), dialect)),
            (Cell::Json(text), Dialect::Mysql) => {
                format!("{name} = CAST({} AS JSON)", quote_text(text, dialect))
            }
            _ => format!("{name} = {}", value.literal(dialect)),
        };
        self.condition = if self.condition.is_empty() {
            test
        } else {
            format!("({}) AND {test}", self.condition)
        };
        self.number = 0;
    }
    fn select(&self, dialect: Dialect) -> String {
        let mut sql = format!("SELECT * FROM {}", self.table.quoted(dialect));
        if !self.condition.is_empty() {
            sql += &format!(" WHERE ({})", self.condition);
        }
        let mut order: Vec<String> = vec![];
        if let Some((column, descending)) = &self.sort {
            let direction = if *descending { " DESC" } else { "" };
            order.push(format!("{}{direction}", quote_name(column, dialect)));
        }
        for column in self.key.iter().flatten() {
            if self
                .sort
                .as_ref()
                .is_none_or(|(sorted, _)| sorted != column)
            {
                order.push(quote_name(column, dialect));
            }
        }
        if !order.is_empty() {
            sql += &format!(" ORDER BY {}", order.join(", "));
        }
        sql
    }
    /// Selects this page and one more row, which shows whether another page follows.
    pub fn sql(&self, dialect: Dialect) -> String {
        format!(
            "{} LIMIT {} OFFSET {}",
            self.select(dialect),
            PAGE_SIZE + 1,
            self.number * PAGE_SIZE
        )
    }
    /// Selects the rows of every page.
    pub fn all_sql(&self, dialect: Dialect) -> String {
        self.select(dialect)
    }
    /// The same rows as a query to continue working on.
    pub fn editable_sql(&self, dialect: Dialect) -> String {
        let offset = match self.number * PAGE_SIZE {
            0 => String::new(),
            n => format!(" OFFSET {n}"),
        };
        // The key only matters for paging, so leave it out of a query for the first page.
        let mut page = self.clone();
        if page.number == 0 {
            page.key = None;
        }
        format!("{} LIMIT {PAGE_SIZE}{offset};", page.select(dialect))
    }
}

/// A query for the columns that identify a row, in key order.
pub fn key_sql(db: &Database, table: &TableName) -> String {
    let dialect = db.dialect();
    let name = quote_text(&table.name, dialect);
    let schema = quote_text(&table.schema, dialect);
    match dialect {
        Dialect::Postgres => format!(
            "SELECT a.attname FROM pg_index i JOIN pg_class t ON t.oid = i.indrelid JOIN pg_namespace n ON n.oid = t.relnamespace CROSS JOIN LATERAL unnest(i.indkey::int2[]) WITH ORDINALITY AS k(attnum, position) JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = k.attnum WHERE i.indisprimary AND n.nspname = {schema} AND t.relname = {name} ORDER BY k.position"
        ),
        Dialect::Mysql => format!(
            "SELECT column_name FROM information_schema.key_column_usage WHERE constraint_name = 'PRIMARY' AND table_schema = {schema} AND table_name = {name} ORDER BY ordinal_position"
        ),
        // Tables without a primary key still have row numbers. Views do not.
        Dialect::Sqlite => format!(
            "SELECT name FROM (SELECT name, pk FROM pragma_table_xinfo({name}) WHERE pk > 0 UNION ALL SELECT 'rowid', 1 FROM sqlite_master WHERE type = 'table' AND name = {name} AND NOT EXISTS (SELECT 1 FROM pragma_table_xinfo({name}) WHERE pk > 0)) ORDER BY pk"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::QueryResult,
        session::{self, Output, Session, Work, cancellation},
    };

    fn page() -> Page {
        Page::new(TableName {
            schema: "s".into(),
            name: "t\"x".into(),
        })
    }
    #[test]
    fn builds_queries_for_each_dialect() {
        let mut page = page();
        assert_eq!(
            page.sql(Dialect::Postgres),
            "SELECT * FROM \"s\".\"t\"\"x\" LIMIT 1001 OFFSET 0"
        );
        page.key = Some(vec!["a".into(), "b".into()]);
        page.cycle_sort("b");
        page.cycle_sort("b");
        page.number = 2;
        assert_eq!(
            page.sql(Dialect::Mysql),
            "SELECT * FROM `s`.`t\"x` ORDER BY `b` DESC, `a` LIMIT 1001 OFFSET 2000"
        );
        page.cycle_sort("b");
        assert_eq!((page.sort.clone(), page.number), (None, 0));
        assert!(
            page.set_condition("true; DROP TABLE x", Dialect::Postgres)
                .is_err()
        );
        assert!(page.set_condition("true -- x", Dialect::Postgres).is_err());
        page.set_condition(" a > 1; ", Dialect::Postgres).unwrap();
        page.require("b", &Cell::Text("it's".into()), Dialect::Postgres);
        page.require("c", &Cell::Null, Dialect::Postgres);
        assert_eq!(
            page.condition,
            "((a > 1) AND \"b\" = 'it''s') AND \"c\" IS NULL"
        );
    }

    async fn load(session: &mut Session, page: &Page) -> (QueryResult, Vec<String>) {
        let (_cancel, signal) = cancellation();
        let mut result = QueryResult::default();
        let work = Work::Page(Box::new(page.clone()));
        let report = session
            .perform(work, signal, &mut |event| result.apply(event))
            .await;
        match report.outcome {
            Ok(Output::Page(_, key)) => (result, key),
            Ok(_) => unreachable!(),
            Err(e) => panic!(
                "{}\n{}",
                session::error_text(&e),
                page.sql(session.dialect())
            ),
        }
    }
    /// Every value of the table's only row must find that row again.
    async fn finds_rows_by_each_value(url: &str, setup: &str) {
        let mut session = Session::connect(url, false).await.unwrap();
        session.execute(setup).await.unwrap();
        let mut page = page();
        page.table = TableName {
            schema: String::new(),
            name: "dbrust_values".into(),
        };
        let (result, key) = load(&mut session, &page).await;
        assert_eq!(result.rows.len(), 2);
        assert!(key.is_empty() || key == ["rowid"]);
        for row in &result.rows {
            for (column, cell) in result.columns.iter().zip(row) {
                let mut page = page.clone();
                page.require(&column.name, cell, session.dialect());
                let (found, _) = load(&mut session, &page).await;
                assert_eq!(found.rows.len(), 1, "{} = {cell:?}", column.name);
                assert_eq!(&found.rows[0], row);
            }
        }
        session.execute("DROP TABLE dbrust_values").await.unwrap();
    }
    /// 2,500 rows in 3 pages, in the order of the two key columns.
    async fn pages_through_a_table(url: &str, schema: &str, rows: &str) {
        let mut session = Session::connect(url, false).await.unwrap();
        let setup = format!(
            "DROP TABLE IF EXISTS dbrust_pages;
             CREATE TABLE dbrust_pages(note varchar(20), b int, a int, PRIMARY KEY (a, b));
             INSERT INTO dbrust_pages(a, b, note) {rows}"
        );
        session.execute(&setup).await.unwrap();
        let mut page = Page::new(TableName {
            schema: schema.into(),
            name: "dbrust_pages".into(),
        });
        let mut seen = vec![];
        for (number, count) in [(0, 1001), (1, 1001), (2, 500)] {
            page.number = number;
            let (result, key) = load(&mut session, &page).await;
            assert_eq!(key, ["a", "b"]);
            assert_eq!(result.rows.len(), count);
            seen.extend(result.rows.into_iter().take(PAGE_SIZE));
            page.key = Some(key);
        }
        let number = |row: &Vec<Cell>| -> i64 {
            let part = |i: usize| row[i].as_str().parse::<i64>().unwrap();
            part(2) * 100 + part(1)
        };
        assert!(seen.windows(2).all(|w| number(&w[0]) < number(&w[1])));
        assert_eq!(seen.len(), 2500);

        page.cycle_sort("b");
        page.cycle_sort("b");
        page.set_condition("a < 3", session.dialect()).unwrap();
        let (result, _) = load(&mut session, &page).await;
        let first: Vec<_> = result.rows[..4].iter().map(number).collect();
        assert_eq!(first, [99, 199, 299, 98]);
        session.execute("DROP TABLE dbrust_pages").await.unwrap();
    }
    #[tokio::test]
    async fn sqlite_pages_and_values() {
        pages_through_a_table(
            "sqlite::memory:",
            "",
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 2499)
             SELECT i / 100, i % 100, 'x' FROM n",
        )
        .await;
        finds_rows_by_each_value(
            "sqlite::memory:",
            r"CREATE TABLE dbrust_values(i INTEGER, r REAL, t TEXT, b BLOB, n);
              INSERT INTO dbrust_values VALUES (5, 0.1, 'it''s \ x', x'00ff', NULL), (6, 1e300, '6', x'', 7)",
        )
        .await;
    }
    #[tokio::test]
    #[ignore = "requires a running PostgreSQL server"]
    async fn postgres_pages_and_values() {
        let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
        let rows = "SELECT i / 100, i % 100, 'x' FROM generate_series(0, 2499) i";
        pages_through_a_table(&url, "public", rows).await;
        finds_rows_by_each_value(
            &url,
            r#"DROP TABLE IF EXISTS dbrust_values;
               CREATE TABLE dbrust_values(i bigint, n numeric, f float4, d float8, t text, j jsonb,
                   b bytea, o bool, a text[], z timestamptz, v interval);
               INSERT INTO dbrust_values VALUES
                   (5, 1.50, 0.1, 'NaN', E'it''s \\ x', '{"a": [1, "\""]}', '\x00ff', true,
                    '{a,"b c"}', '2024-02-03 04:05:06.7+00', '1 day 2 hours'),
                   (6, 'NaN', 'infinity', 0.1, NULL, NULL, '', false, '{}', 'infinity', NULL)"#,
        )
        .await;
    }
    #[tokio::test]
    #[ignore = "requires a running MySQL server"]
    async fn mysql_pages_and_values() {
        let url = std::env::var("DBRUST_TEST_MYSQL_URL").expect("Set DBRUST_TEST_MYSQL_URL");
        let database = url::Url::parse(&url).unwrap().path()[1..].to_owned();
        pages_through_a_table(
            &url,
            &database,
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 999)
             SELECT (x.i * 1000 + y.i) DIV 100, y.i % 100, 'x' FROM n x, n y WHERE x.i * 1000 + y.i < 2500",
        )
        .await;
        finds_rows_by_each_value(
            &url,
            r#"DROP TABLE IF EXISTS dbrust_values;
               CREATE TABLE dbrust_values(i bigint unsigned, n decimal(30, 10), d double, t text,
                   b varbinary(20), o bool, z datetime(3), bits bit(5));
               INSERT INTO dbrust_values VALUES
                   (18446744073709551615, 12345678901234567890.5, 0.1, 'it''s \\ x', x'00ff', true,
                    '2024-02-03 04:05:06.7', b'101'),
                   (6, 0, 1e300, NULL, '', false, NULL, b'0')"#,
        )
        .await;
    }
}
