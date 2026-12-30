//! A small, forgiving SQL lexer. It never fails: an unfinished string or comment runs to
//! the end of the text, which is what an editor needs while a query is being typed.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Mysql,
    Sqlite,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Word,
    QuotedName,
    String,
    Number,
    Comment,
    Symbol,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub range: Range<usize>,
}

pub fn tokens(sql: &str, dialect: Dialect) -> Vec<Token> {
    let mysql = dialect == Dialect::Mysql;
    let postgres = dialect == Dialect::Postgres;
    let mut out = vec![];
    let mut at = 0;
    while let Some(c) = sql[at..].chars().next() {
        let rest = &sql[at..];
        let after = rest[c.len_utf8()..].chars().next();
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        // MySQL needs a space after `--`, so `5--1` stays arithmetic.
        let dashes = rest.starts_with("--")
            && (!mysql || rest[2..].chars().next().is_none_or(char::is_whitespace));
        let (kind, len) = if dashes || (mysql && c == '#') {
            (Kind::Comment, rest.find('\n').unwrap_or(rest.len()))
        } else if rest.starts_with("/*") {
            (Kind::Comment, block_comment(rest, postgres))
        } else if postgres && let Some(len) = dollar_quoted(rest) {
            (Kind::String, len)
        } else if postgres && matches!(c, 'e' | 'E') && after == Some('\'') {
            (Kind::String, 1 + quoted(&rest[1..], '\'', true))
        } else if c == '\'' || (mysql && c == '"') {
            (Kind::String, quoted(rest, c, mysql))
        } else if c == '"' || (!postgres && c == '`') {
            (Kind::QuotedName, quoted(rest, c, false))
        } else if dialect == Dialect::Sqlite && c == '[' {
            let len = rest.find(']').map_or(rest.len(), |end| end + 1);
            (Kind::QuotedName, len)
        } else if c.is_ascii_digit() || (c == '.' && after.is_some_and(|d| d.is_ascii_digit())) {
            (Kind::Number, number(rest))
        } else if c.is_alphabetic() || c == '_' {
            let len = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .unwrap_or(rest.len());
            (Kind::Word, len)
        } else {
            (Kind::Symbol, c.len_utf8())
        };
        out.push(Token {
            kind,
            range: at..at + len,
        });
        at += len;
    }
    out
}

/// Byte ranges of the statements in a script, without their semicolons or leading comments.
pub fn statements(sql: &str, dialect: Dialect) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = vec![];
    let mut current: Option<Statement> = None;
    for token in tokens(sql, dialect) {
        let text = &sql[token.range.clone()];
        // MySQL executes `/*! ... */`, so it is part of a statement.
        if token.kind == Kind::Comment && !text.starts_with("/*!") {
            continue;
        }
        if text == ";" && current.as_ref().is_none_or(|s| s.depth == 0) {
            out.extend(current.take().map(|s| s.range));
            continue;
        }
        let statement = current.get_or_insert_with(|| Statement::new(token.range.start));
        statement.range.end = token.range.end;
        if token.kind == Kind::Word {
            statement.word(&text.to_ascii_uppercase());
        } else {
            statement.after_end = false;
        }
    }
    out.extend(current.map(|s| s.range));
    out
}

/// The statement the cursor belongs to. After a statement's end it stays the current one, until
/// the comments that introduce the next statement.
pub fn statement_at(sql: &str, dialect: Dialect, cursor: usize) -> Option<Range<usize>> {
    let all = statements(sql, dialect);
    let next = all.iter().position(|s| s.start > cursor);
    let current = next.unwrap_or(all.len()).checked_sub(1);
    let (Some(current), Some(next)) = (current, next) else {
        return all.get(current.or(next)?).cloned();
    };
    let end = all[current].end;
    // A comment on the same line still describes the statement before it.
    let end_of_line = sql[end..].find('\n').map_or(sql.len(), |i| end + i);
    let gap = end_of_line.min(all[next].start)..all[next].start;
    let introduced = tokens(&sql[gap.clone()], dialect)
        .iter()
        .find(|t| t.kind == Kind::Comment)
        .is_some_and(|t| cursor >= gap.start + t.range.start);
    all.get(if introduced { next } else { current }).cloned()
}

/// Sorted. Leaves out words such as NAME and TYPE, which are far more often column names.
#[rustfmt::skip]
pub const KEYWORDS: &[&str] = &[
    "ADD", "ALL", "ALTER", "ANALYZE", "AND", "ANY", "AS",
    "ASC", "BEGIN", "BETWEEN", "BY", "CASCADE", "CASE", "CAST",
    "CHECK", "COLLATE", "COLUMN", "COMMIT", "CONFLICT", "CONSTRAINT", "CREATE",
    "CROSS", "CURRENT_DATE", "CURRENT_TIMESTAMP", "DATABASE", "DEFAULT", "DELETE", "DESC",
    "DESCRIBE", "DISTINCT", "DO", "DROP", "ELSE", "END", "EXCEPT",
    "EXISTS", "EXPLAIN", "FALSE", "FETCH", "FOR", "FOREIGN", "FROM",
    "FULL", "FUNCTION", "GRANT", "GROUP", "HAVING", "IF", "ILIKE",
    "IN", "INDEX", "INNER", "INSERT", "INTERSECT", "INTERVAL", "INTO",
    "IS", "JOIN", "KEY", "LATERAL", "LEFT", "LIKE", "LIMIT",
    "MATERIALIZED", "NATURAL", "NOT", "NULL", "NULLS", "OFFSET", "ON",
    "OR", "ORDER", "OUTER", "OVER", "PARTITION", "PRAGMA", "PRIMARY",
    "PROCEDURE", "RECURSIVE", "REFERENCES", "REPLACE", "RETURNING", "REVOKE", "RIGHT",
    "ROLLBACK", "ROWS", "SAVEPOINT", "SCHEMA", "SELECT", "SET", "SHOW",
    "TABLE", "TEMPORARY", "THEN", "TO", "TRANSACTION", "TRIGGER", "TRUE",
    "TRUNCATE", "UNION", "UNIQUE", "UPDATE", "USE", "USING", "VACUUM",
    "VALUES", "VIEW", "WHEN", "WHERE", "WINDOW", "WITH",
];
pub fn is_keyword(word: &str) -> bool {
    KEYWORDS
        .binary_search(&word.to_ascii_uppercase().as_str())
        .is_ok()
}
/// Whether to suggest a keyword for this database.
pub fn has_keyword(dialect: Dialect, keyword: &str) -> bool {
    match keyword {
        "ILIKE" | "MATERIALIZED" => dialect == Dialect::Postgres,
        "PRAGMA" => dialect == Dialect::Sqlite,
        "DESCRIBE" | "USE" => dialect == Dialect::Mysql,
        "SHOW" | "TRUNCATE" | "GRANT" | "REVOKE" => dialect != Dialect::Sqlite,
        _ => true,
    }
}
pub fn quote_name(name: &str, dialect: Dialect) -> String {
    let quote = if dialect == Dialect::Mysql { "`" } else { "\"" };
    format!("{quote}{}{quote}", name.replace(quote, &quote.repeat(2)))
}
pub fn quote_text(text: &str, dialect: Dialect) -> String {
    let quoted = text.replace('\'', "''");
    match dialect {
        Dialect::Mysql => format!("'{}'", quoted.replace('\\', "\\\\")),
        // Correct for either value of standard_conforming_strings.
        Dialect::Postgres if text.contains('\\') => {
            format!("E'{}'", quoted.replace('\\', "\\\\"))
        }
        _ => format!("'{quoted}'"),
    }
}

/// Whether an unquoted word, given in upper case, occurs anywhere in the statement.
pub fn contains_word(sql: &str, dialect: Dialect, word: &str) -> bool {
    tokens(sql, dialect)
        .iter()
        .any(|t| t.kind == Kind::Word && sql[t.range.clone()].eq_ignore_ascii_case(word))
}
/// The first `count` words of a statement in upper case, skipping comments.
pub fn words(sql: &str, dialect: Dialect, count: usize) -> Vec<String> {
    tokens(sql, dialect)
        .iter()
        .filter(|t| t.kind == Kind::Word)
        .take(count)
        .map(|t| sql[t.range.clone()].to_ascii_uppercase())
        .collect()
}

/// Tracks `BEGIN ... END` bodies, whose semicolons do not end the statement.
struct Statement {
    range: Range<usize>,
    words: usize,
    create: bool,
    body: bool,
    depth: usize,
    after_end: bool,
}
impl Statement {
    fn new(start: usize) -> Self {
        Self {
            range: start..start,
            words: 0,
            create: false,
            body: false,
            depth: 0,
            after_end: false,
        }
    }
    fn word(&mut self, word: &str) {
        self.words += 1;
        let after_end = std::mem::take(&mut self.after_end);
        if self.words == 1 {
            self.create = word == "CREATE";
        }
        if self.create && matches!(word, "TRIGGER" | "PROCEDURE" | "FUNCTION" | "EVENT") {
            self.body = true;
        }
        if !self.body {
            return;
        }
        match word {
            // `END IF`, `END LOOP` and similar close blocks that were never counted.
            "IF" | "LOOP" | "WHILE" | "REPEAT" if after_end => self.depth += 1,
            "CASE" if after_end => {}
            "BEGIN" | "CASE" => self.depth += 1,
            "END" => {
                self.depth = self.depth.saturating_sub(1);
                self.after_end = true;
            }
            _ => {}
        }
    }
}

fn quoted(text: &str, quote: char, backslash: bool) -> usize {
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        if backslash && c == '\\' {
            chars.next();
        } else if c == quote {
            if chars.peek().is_some_and(|(_, next)| *next == quote) {
                chars.next();
            } else {
                return i + c.len_utf8();
            }
        }
    }
    text.len()
}
fn block_comment(text: &str, nested: bool) -> usize {
    let mut depth = 0usize;
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with("/*") && (nested || depth == 0) {
            depth += 1;
            at += 2;
        } else if text[at..].starts_with("*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += text[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    text.len()
}
fn dollar_quoted(text: &str) -> Option<usize> {
    let tag_end = text.strip_prefix('$')?.find('$')? + 2;
    let tag = &text[..tag_end];
    let name = &tag[1..tag_end - 1];
    if name.starts_with(|c: char| c.is_ascii_digit())
        || name.contains(|c: char| !(c.is_alphanumeric() || c == '_'))
    {
        return None;
    }
    Some(
        text[tag_end..]
            .find(tag)
            .map_or(text.len(), |end| tag_end + end + tag.len()),
    )
}
fn number(text: &str) -> usize {
    let mut previous = ' ';
    text.find(|c: char| {
        let exponent_sign = matches!(c, '+' | '-') && matches!(previous, 'e' | 'E');
        previous = c;
        !(c.is_ascii_alphanumeric() || c == '.' || c == '_' || exponent_sign)
    })
    .unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Dialect::{Mysql, Postgres, Sqlite};
    fn split(sql: &str, dialect: Dialect) -> Vec<&str> {
        statements(sql, dialect)
            .into_iter()
            .map(|range| &sql[range])
            .collect()
    }
    #[test]
    fn semicolons_inside_quotes_and_comments_do_not_split() {
        assert_eq!(
            split(
                "SELECT ';', \"a;b\" -- not; here\n; /* nor /* ; */ ; */ SELECT $f$ ; $f$, $1;;",
                Postgres
            ),
            ["SELECT ';', \"a;b\"", "SELECT $f$ ; $f$, $1"]
        );
        assert_eq!(
            split("SELECT 'it\\'s;', `a;b` # c;\n; SELECT 5--1", Mysql),
            ["SELECT 'it\\'s;', `a;b`", "SELECT 5--1"]
        );
        assert_eq!(
            split("SELECT 'C:\\'; SELECT E'\\';'", Postgres),
            ["SELECT 'C:\\'", "SELECT E'\\';'"]
        );
        assert_eq!(split("-- only a comment", Postgres), [""; 0]);
        assert_eq!(
            split("/*!40101 SET NAMES utf8 */;", Mysql),
            ["/*!40101 SET NAMES utf8 */"]
        );
    }
    #[test]
    fn bodies_with_semicolons_stay_together() {
        let trigger = "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE a SET x = CASE WHEN 1 THEN 2 END; DELETE FROM b; END";
        assert_eq!(
            split(&format!("{trigger}; SELECT 1"), Sqlite),
            [trigger, "SELECT 1"]
        );
        let procedure = "CREATE PROCEDURE p() BEGIN IF 1 THEN SELECT 1; END IF; WHILE 0 DO SELECT 2; END WHILE; END";
        assert_eq!(
            split(&format!("{procedure}; SELECT 3"), Mysql),
            [procedure, "SELECT 3"]
        );
        assert_eq!(split("BEGIN; SELECT 1; END;", Postgres).len(), 3);
    }
    #[test]
    fn unfinished_and_unicode_text_never_panics() {
        let sql = "SELECT 'é; 世界', $tag$ x /* \"🌍\" 1.5e-3 [a] `b` -- end";
        for dialect in [Postgres, Mysql, Sqlite] {
            for (end, _) in sql.char_indices() {
                let text = &sql[..end];
                let mut last = 0;
                for token in tokens(text, dialect) {
                    assert!(token.range.start >= last && token.range.end > token.range.start);
                    last = token.range.end;
                }
                statements(text, dialect);
            }
        }
    }
    #[test]
    fn the_cursor_selects_one_statement() {
        let sql = "SELECT 1; SELECT 2;\n\n-- about three\nSELECT\n  3;\n\n";
        let at = |needle: &str| {
            let cursor = sql.find(needle).unwrap();
            &sql[statement_at(sql, Postgres, cursor).unwrap()]
        };
        assert_eq!(at("SELECT 1"), "SELECT 1");
        assert_eq!(at("; SELECT 2"), "SELECT 1");
        assert_eq!(at("SELECT 2"), "SELECT 2");
        assert_eq!(at("\n\n--"), "SELECT 2");
        assert_eq!(at("about"), "SELECT\n  3");
        assert_eq!(at("  3"), "SELECT\n  3");
        let last = statement_at(sql, Postgres, sql.len()).unwrap();
        assert_eq!(&sql[last], "SELECT\n  3");
        assert_eq!(statement_at("  -- x\n SELECT 1", Postgres, 0), Some(8..16));
        assert_eq!(statement_at("-- nothing", Postgres, 3), None);
    }
    #[test]
    fn words_skip_comments() {
        assert_eq!(
            words("/* x */ -- y\n (select a", Postgres, 5),
            ["SELECT", "A"]
        );
        assert_eq!(words("commit and chain", Mysql, 2), ["COMMIT", "AND"]);
    }
}
