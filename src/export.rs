//! Rows as CSV, JSON, Markdown, or `INSERT` statements, for the clipboard and for files.

use crate::{
    db::{Cell, ColumnInfo, Event},
    sql::{Dialect, quote_name},
};
use anyhow::{Context, Result, bail};
use serde::de::IgnoredAny;
use std::{
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

/// Servers limit the size of one statement.
const ROWS_PER_INSERT: u64 = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    /// An array with one object for each row.
    Json,
    Markdown,
    /// `table` is already quoted.
    Insert {
        table: String,
        dialect: Dialect,
    },
}
impl Format {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::Json => "JSON",
            Self::Markdown => "Markdown",
            Self::Insert { .. } => "INSERT",
        }
    }
    /// The file format that belongs to a file name.
    pub fn of_file(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "csv" => Some(Self::Csv),
            "json" => Some(Self::Json),
            _ => None,
        }
    }
}

/// Writes rows one at a time, so a table never has to fit in memory.
struct Writer<W: Write> {
    out: W,
    format: Format,
    /// Column names, written the way the format needs them.
    names: Vec<String>,
    rows: u64,
}
impl<W: Write> Writer<W> {
    fn new(mut out: W, format: Format, columns: &[ColumnInfo]) -> io::Result<Self> {
        let names = columns.iter().map(|c| c.name.as_str());
        let names: Vec<String> = match &format {
            Format::Csv => names.map(csv_text).collect(),
            Format::Json => unique(names).iter().map(|name| json_text(name)).collect(),
            Format::Markdown => names.map(markdown_text).collect(),
            Format::Insert { dialect, .. } => names.map(|n| quote_name(n, *dialect)).collect(),
        };
        match &format {
            Format::Csv => writeln!(out, "{}", names.join(","))?,
            Format::Json => out.write_all(b"[")?,
            Format::Markdown => {
                writeln!(out, "| {} |", names.join(" | "))?;
                writeln!(out, "|{}", " --- |".repeat(names.len()))?;
            }
            Format::Insert { .. } => {}
        }
        Ok(Self {
            out,
            format,
            names,
            rows: 0,
        })
    }
    fn row(&mut self, row: &[Cell]) -> io::Result<()> {
        let cells = row.iter();
        match &self.format {
            Format::Csv => {
                let cells: Vec<String> = cells
                    .map(|cell| match cell {
                        // Only NULL leaves a field empty; an empty text is quoted.
                        Cell::Null => String::new(),
                        cell => csv_text(cell.as_str()),
                    })
                    .collect();
                writeln!(self.out, "{}", cells.join(","))?;
            }
            Format::Json => {
                let fields = self.names.iter().zip(cells);
                let fields: Vec<String> = fields
                    .map(|(name, cell)| format!("{name}:{}", json_value(cell)))
                    .collect();
                let gap = if self.rows == 0 { "\n" } else { ",\n" };
                write!(self.out, "{gap}{{{}}}", fields.join(","))?;
            }
            Format::Markdown => {
                let cells: Vec<String> = cells.map(|c| markdown_text(c.as_str())).collect();
                writeln!(self.out, "| {} |", cells.join(" | "))?;
            }
            Format::Insert { table, dialect } => {
                if self.rows.is_multiple_of(ROWS_PER_INSERT) {
                    let end = if self.rows == 0 { "" } else { ";\n" };
                    let names = self.names.join(", ");
                    write!(self.out, "{end}INSERT INTO {table} ({names}) VALUES\n(")?;
                } else {
                    self.out.write_all(b",\n(")?;
                }
                let cells: Vec<String> = cells.map(|c| c.literal(*dialect)).collect();
                write!(self.out, "{})", cells.join(", "))?;
            }
        }
        self.rows += 1;
        Ok(())
    }
    fn finish(mut self) -> io::Result<W> {
        match &self.format {
            Format::Json => self.out.write_all(b"\n]\n")?,
            Format::Insert { .. } if self.rows > 0 => self.out.write_all(b";\n")?,
            _ => {}
        }
        self.out.flush()?;
        Ok(self.out)
    }
}
/// The rows as text for the clipboard. A single JSON row is an object instead of an array.
pub fn text<'a>(
    format: Format,
    columns: &[ColumnInfo],
    rows: impl Iterator<Item = &'a Vec<Cell>>,
    single: bool,
) -> Result<String> {
    let object = single && format == Format::Json;
    let mut writer = Writer::new(vec![], format, columns)?;
    for row in rows {
        writer.row(row)?;
    }
    let text = String::from_utf8(writer.finish()?)?;
    let inner = text
        .strip_prefix("[\n")
        .and_then(|t| t.strip_suffix("\n]\n"));
    match inner {
        Some(inner) if object => Ok(inner.into()),
        _ => Ok(text),
    }
}

/// Where rows are exported to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub path: PathBuf,
    pub format: Format,
    /// The user agreed to replace an existing file.
    pub replace: bool,
}
/// Rows on their way to a file. The file gets its name when it is complete; until then, and
/// after an error, there is only a temporary file, which is removed again.
pub struct Export {
    to: Destination,
    temp: TempFile,
    out: Out,
}
enum Out {
    /// Waiting for the columns.
    New(BufWriter<File>),
    Rows(Writer<BufWriter<File>>),
    Failed,
}
struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        // It is already gone when the export succeeded.
        let _ = fs::remove_file(&self.0);
    }
}
impl Export {
    pub fn create(to: &Destination) -> Result<Self> {
        let cannot = || format!("Cannot write {}", to.path.display());
        let mut temp = to.path.as_os_str().to_owned();
        temp.push(format!(".{}.tmp", std::process::id()));
        let temp = PathBuf::from(temp);
        let file = File::create_new(&temp).with_context(cannot)?;
        Ok(Self {
            to: to.clone(),
            temp: TempFile(temp),
            out: Out::New(BufWriter::new(file)),
        })
    }
    pub fn rows(&self) -> u64 {
        match &self.out {
            Out::Rows(writer) => writer.rows,
            Out::New(_) | Out::Failed => 0,
        }
    }
    pub fn columns(&mut self, columns: &[ColumnInfo]) -> Result<()> {
        // An error leaves `Failed` behind, so nothing incomplete can be finished.
        if let Out::New(file) = std::mem::replace(&mut self.out, Out::Failed) {
            self.out = Out::Rows(Writer::new(file, self.to.format.clone(), columns)?);
        }
        Ok(())
    }
    pub fn row(&mut self, row: &[Cell]) -> Result<()> {
        if let Out::Rows(writer) = &mut self.out {
            writer.row(row)?;
        }
        Ok(())
    }
    pub fn apply(&mut self, event: &Event) -> Result<()> {
        match event {
            Event::Columns(columns) => self.columns(columns),
            Event::Rows(rows) => rows.iter().try_for_each(|row| self.row(row)),
            _ => Ok(()),
        }
    }
    /// Gives the file its name. Returns the number of rows in it.
    pub fn finish(self) -> Result<u64> {
        let Out::Rows(writer) = self.out else {
            bail!("There are no columns to export");
        };
        let rows = writer.rows;
        let file = writer.finish()?.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        drop(file);
        if !self.to.replace && self.to.path.exists() {
            bail!("{} already exists", self.to.path.display());
        }
        fs::rename(&self.temp.0, &self.to.path)?;
        Ok(rows)
    }
}

fn csv_text(text: &str) -> String {
    let plain = !text.is_empty()
        && !text.contains([',', '"', '\n', '\r'])
        && !text.starts_with(char::is_whitespace)
        && !text.ends_with(char::is_whitespace);
    if plain {
        text.into()
    } else {
        format!("\"{}\"", text.replace('"', "\"\""))
    }
}
fn markdown_text(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('|', "\\|");
    escaped
        .replace("\r\n", "<br>")
        .replace(['\n', '\r'], "<br>")
}
fn json_text(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}
/// Keeps numbers digit for digit, and JSON values as they are.
fn json_value(cell: &Cell) -> String {
    let valid = |text: &str| serde_json::from_str::<IgnoredAny>(text).is_ok();
    match cell {
        Cell::Null => "null".into(),
        Cell::Bool(text) => text.clone(),
        Cell::Json(text) if valid(text) => text.clone(),
        // Not every number is one in JSON, for example NaN.
        Cell::Number(text)
            if text.starts_with(|c: char| c == '-' || c.is_ascii_digit()) && valid(text) =>
        {
            text.clone()
        }
        cell => json_text(cell.as_str()),
    }
}
/// Numbers repeated names, because an object holds each name only once.
fn unique<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let names: Vec<&str> = names.collect();
    let mut out: Vec<String> = vec![];
    for name in &names {
        let mut candidate = (*name).to_owned();
        let mut n = 2;
        while out.contains(&candidate) || (n > 2 && names.contains(&candidate.as_str())) {
            candidate = format!("{name}_{n}");
            n += 1;
        }
        out.push(candidate);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::{QueryResult, TableName},
        preview::Page,
        session::{Output, Session, Work, cancellation, error_text},
    };

    fn rows() -> Vec<Vec<Cell>> {
        vec![
            vec![
                Cell::Number("9007199254740993".into()),
                "a,\"b\"\n|c".into(),
                Cell::Json("{\"k\": [1]}".into()),
                Cell::Bool("true".into()),
            ],
            vec![
                Cell::Number("NaN".into()),
                "".into(),
                Cell::Null,
                Cell::Binary("\\x00".into()),
            ],
        ]
    }
    fn as_text(format: Format, count: usize) -> String {
        let columns: Vec<ColumnInfo> = ["id", "x", "x", "x_2"].map(ColumnInfo::from).to_vec();
        text(format, &columns, rows()[..count].iter(), count == 1).unwrap()
    }
    #[test]
    fn formats_keep_values_exact() {
        assert_eq!(
            as_text(Format::Csv, 2),
            "id,x,x,x_2\n9007199254740993,\"a,\"\"b\"\"\n|c\",\"{\"\"k\"\": [1]}\",true\nNaN,\"\",,\\x00\n"
        );
        assert_eq!(
            as_text(Format::Json, 2),
            "[\n{\"id\":9007199254740993,\"x\":\"a,\\\"b\\\"\\n|c\",\"x_3\":{\"k\": [1]},\"x_2\":true},\n{\"id\":\"NaN\",\"x\":\"\",\"x_3\":null,\"x_2\":\"\\\\x00\"}\n]\n"
        );
        let one = as_text(Format::Json, 1);
        assert!(one.starts_with("{\"id\"") && one.ends_with("true}"));
        assert_eq!(as_text(Format::Json, 0), "[\n]\n");
        assert_eq!(
            as_text(Format::Markdown, 1),
            "| id | x | x | x_2 |\n| --- | --- | --- | --- |\n| 9007199254740993 | a,\"b\"<br>\\|c | {\"k\": [1]} | true |\n"
        );
        let insert = Format::Insert {
            table: "\"t\"".into(),
            dialect: Dialect::Postgres,
        };
        assert_eq!(
            as_text(insert, 2),
            "INSERT INTO \"t\" (\"id\", \"x\", \"x\", \"x_2\") VALUES\n(9007199254740993, 'a,\"b\"\n|c', '{\"k\": [1]}', true),\n('NaN', '', NULL, E'\\\\x00'::bytea);\n"
        );
    }
    #[test]
    fn long_inserts_are_split() {
        let format = Format::Insert {
            table: "t".into(),
            dialect: Dialect::Sqlite,
        };
        let rows = vec![vec![Cell::Number("1".into())]; 1001];
        let text = text(format, &["a".into()], rows.iter(), false).unwrap();
        assert_eq!(text.matches("INSERT").count(), 3);
        assert_eq!(text.matches(");\n").count(), 3);
    }
    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("dbrust-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder
    }
    #[test]
    fn files_appear_only_when_complete() {
        let folder = folder("export-file");
        let mut to = Destination {
            path: folder.join("rows.csv"),
            format: Format::Csv,
            replace: false,
        };
        let export = |to: &Destination, value: &str| {
            let mut export = Export::create(to).unwrap();
            export.columns(&["a".into()]).unwrap();
            export.row(&[value.into()]).unwrap();
            export
        };
        let count = || fs::read_dir(&folder).unwrap().count();
        let unfinished = export(&to, "x");
        assert!(!to.path.exists() && count() == 1);
        drop(unfinished);
        assert_eq!(count(), 0);

        assert_eq!(export(&to, "one").finish().unwrap(), 1);
        assert!(export(&to, "two").finish().is_err());
        assert_eq!(fs::read_to_string(&to.path).unwrap(), "a\none\n");
        to.replace = true;
        export(&to, "two").finish().unwrap();
        assert_eq!(fs::read_to_string(&to.path).unwrap(), "a\ntwo\n");
        assert_eq!(count(), 1);
        assert!(Export::create(&to).unwrap().finish().is_err());
        to.path = folder.join("missing/rows.csv");
        assert!(Export::create(&to).is_err());
        fs::remove_dir_all(folder).unwrap();
    }
    #[test]
    fn the_file_name_decides_the_format() {
        let of = |name: &str| Format::of_file(Path::new(name));
        assert_eq!(of("a.b.CSV"), Some(Format::Csv));
        assert_eq!(of("/x/a.json"), Some(Format::Json));
        assert_eq!((of("a.txt"), of("csv"), of(".csv")), (None, None, None));
    }

    /// More rows than a result can hold, exported from a table with a condition.
    async fn exports_a_whole_table(url: &str, driver: &str, fill: &str) {
        let folder = folder(&format!("export-{driver}"));
        let mut session = Session::connect(url, false).await.unwrap();
        let setup = "DROP TABLE IF EXISTS dbrust_export; CREATE TABLE dbrust_export(id int primary key, note varchar(20));";
        session.execute(&format!("{setup} {fill}")).await.unwrap();
        let mut page = Page::new(TableName {
            schema: String::new(),
            name: "dbrust_export".into(),
        });
        page.key = Some(vec!["id".into()]);
        page.number = 3;
        page.set_condition("id > 1000", session.dialect()).unwrap();
        let mut to = Destination {
            path: folder.join("all.csv"),
            format: Format::Csv,
            replace: false,
        };
        let mut export = async |page: &Page, to: &Destination| {
            let (_cancel, signal) = cancellation();
            let work = Work::Export(Box::new(page.clone()), to.clone());
            let report = session.perform(work, signal, &mut |_| {}).await;
            match report.outcome {
                Ok(Output::Exported(rows, _)) => Ok(rows),
                Ok(_) => unreachable!(),
                Err(e) => Err(error_text(&e)),
            }
        };
        assert_eq!(export(&page, &to).await, Ok(24_000));
        let text = fs::read_to_string(&to.path).unwrap();
        assert_eq!(text.lines().count(), 24_001);
        assert!(text.starts_with("id,note\n1001,x\n") && text.ends_with("\n25000,x\n"));

        // A table without rows still has a header, and a failed query leaves no file.
        page.condition = "id < 0".into();
        to.path = folder.join("none.csv");
        assert_eq!(export(&page, &to).await, Ok(0));
        assert_eq!(fs::read_to_string(&to.path).unwrap(), "id,note\n");
        page.condition = "nope = 1".into();
        to.path = folder.join("failed.csv");
        assert!(export(&page, &to).await.unwrap_err().contains("nope"));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);

        // The disk filling up stops the query, and the connection stays usable.
        #[cfg(target_os = "linux")]
        {
            page.condition.clear();
            let mut full = Export::create(&to).unwrap();
            let device = File::options().write(true).open("/dev/full").unwrap();
            full.out = Out::New(BufWriter::new(device));
            let sql = page.all_sql(session.dialect());
            let failed = session.export_to(full, &sql, &mut |_| {}).await;
            assert!(error_text(&failed.unwrap_err()).contains("No space left"));
            let result = session.execute("SELECT 7").await.unwrap();
            assert_eq!(result.rows[0][0], "7");
        }
        session.execute("DROP TABLE dbrust_export").await.unwrap();
        fs::remove_dir_all(folder).unwrap();
    }
    /// Copied `INSERT` statements must recreate the same rows.
    async fn inserts_recreate_rows(url: &str, columns: &str, values: &str) {
        let mut session = Session::connect(url, false).await.unwrap();
        let setup = format!(
            "DROP TABLE IF EXISTS dbrust_from; DROP TABLE IF EXISTS dbrust_to;
             CREATE TABLE dbrust_from({columns}); CREATE TABLE dbrust_to({columns});
             INSERT INTO dbrust_from VALUES {values}; SELECT * FROM dbrust_from"
        );
        let from: QueryResult = session.execute(&setup).await.unwrap();
        assert_eq!(from.rows.len(), 2);
        let format = Format::Insert {
            table: "dbrust_to".into(),
            dialect: session.dialect(),
        };
        let insert = text(format, &from.columns, from.rows.iter(), false).unwrap();
        let script = format!("{insert} SELECT * FROM dbrust_to");
        let to = session.execute(&script).await.expect(&insert);
        assert_eq!(to.rows, from.rows, "{insert}");
        let drop = "DROP TABLE dbrust_from; DROP TABLE dbrust_to";
        session.execute(drop).await.unwrap();
    }
    #[tokio::test]
    async fn sqlite_exports() {
        let fill = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 25000) INSERT INTO dbrust_export SELECT i, 'x' FROM n";
        exports_a_whole_table("sqlite::memory:", "sqlite", fill).await;
        inserts_recreate_rows(
            "sqlite::memory:",
            "i INTEGER, r REAL, t TEXT, b BLOB, \"order\"",
            r"(5, 0.1, 'it''s \ x', x'00ff', NULL), (-6, 1e300, '6', x'', 7)",
        )
        .await;
    }
    #[tokio::test]
    #[ignore = "requires a running PostgreSQL server"]
    async fn postgres_exports() {
        let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
        let fill = "INSERT INTO dbrust_export SELECT i, 'x' FROM generate_series(1, 25000) i";
        exports_a_whole_table(&url, "postgres", fill).await;
        inserts_recreate_rows(
            &url,
            "i bigint, n numeric, f float4, d float8, t text, j jsonb, b bytea, o bool, a text[], z timestamptz",
            r#"(5, 1.50, 0.1, 'NaN', E'it''s \\ x', '{"a": [1, "\""]}', '\x00ff', true, '{a,"b c"}', '2024-02-03 04:05:06.7+00'),
               (-6, 'NaN', 'infinity', 0.1, NULL, 'null', '', false, '{}', 'infinity')"#,
        )
        .await;
    }
    #[tokio::test]
    #[ignore = "requires a running MySQL server"]
    async fn mysql_exports() {
        let url = std::env::var("DBRUST_TEST_MYSQL_URL").expect("Set DBRUST_TEST_MYSQL_URL");
        let fill = "INSERT INTO dbrust_export WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 499) SELECT x.i * 500 + y.i + 1, 'x' FROM n x, n y WHERE x.i < 50";
        exports_a_whole_table(&url, "mysql", fill).await;
        inserts_recreate_rows(
            &url,
            "i bigint unsigned, n decimal(30, 10), d double, t text, b varbinary(20), o bool, z datetime(3), bits bit(5), j json",
            r#"(18446744073709551615, 12345678901234567890.5, 0.1, 'it''s \\ x', x'00ff', true, '2024-02-03 04:05:06.7', b'101', '{"a": "\\""}'),
               (6, 0, 1e300, NULL, '', false, NULL, b'0', NULL)"#,
        )
        .await;
    }
}
