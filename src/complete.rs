//! Suggestions for the word at the cursor: tables, columns of the tables that the statement
//! uses, and keywords.

use crate::{
    db::TableName,
    sql::{self, Dialect, KEYWORDS, Kind, Token, is_keyword, quote_name, statement_at, tokens},
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

pub type Columns = HashMap<TableName, Vec<String>>;

/// The names that can be suggested.
#[derive(Clone, Copy)]
pub struct Schema<'a> {
    pub dialect: Dialect,
    pub tables: &'a [TableName],
    pub columns: &'a Columns,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub text: String,
    pub detail: String,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Suggestions {
    /// The bytes that a suggestion replaces.
    pub range: Range<usize>,
    pub items: Vec<Suggestion>,
}

/// More than this is quicker to narrow down by typing.
const MAX_ITEMS: usize = 100;
/// A table name follows one of these words.
const BEFORE_TABLE: [&str; 6] = ["FROM", "JOIN", "UPDATE", "INTO", "TABLE", "ONLY"];

/// Finds suggestions once two letters or a `.` have been typed, or at any time when `forced`.
pub fn suggest(text: &str, cursor: usize, schema: Schema<'_>, forced: bool) -> Option<Suggestions> {
    let all = tokens(text, schema.dialect);
    let word = word_at(text, &all, cursor)?;
    let before = all.partition_point(|t| t.range.end <= word.range.start);
    let before: Vec<&Token> = all[..before]
        .iter()
        .filter(|t| t.kind != Kind::Comment)
        .collect();
    let name = |back: usize| {
        let token = before.get(before.len().checked_sub(back)?)?;
        name_of(text, token)
    };
    let follows = |symbol: &str| {
        before
            .last()
            .is_some_and(|t| text[t.range.clone()] == *symbol)
    };
    let owner = follows(".").then(|| name(2)).flatten();
    if follows(".") && owner.is_none() {
        return None;
    }
    if !forced && owner.is_none() && word.typed.chars().count() < 2 {
        return None;
    }

    let statement = statement_at(text, schema.dialect, cursor).unwrap_or(0..text.len());
    let used = schema.used_tables(text, &all, &statement);
    let mut found = Finder {
        dialect: schema.dialect,
        typed: word.typed.to_lowercase(),
        quoted: word.quoted,
        seen: HashSet::new(),
        items: vec![],
    };
    if let Some(owner) = owner {
        let mut owners: Vec<&TableName> = used
            .iter()
            .filter(|(alias, _)| same(alias, &owner))
            .map(|(_, table)| *table)
            .collect();
        // The part before FROM is often written first.
        if owners.is_empty() {
            owners.extend(schema.table(None, &owner));
        }
        for table in owners {
            found.columns(schema, table);
        }
        for table in schema.tables.iter().filter(|t| same(&t.schema, &owner)) {
            found.add(0, &table.name, "table");
        }
    } else {
        let after = before.last().filter(|t| t.kind == Kind::Word);
        let expects_table = after.is_some_and(|t| {
            let word = text[t.range.clone()].to_ascii_uppercase();
            BEFORE_TABLE.contains(&word.as_str())
        });
        if !expects_table {
            for (_, table) in &used {
                found.columns(schema, table);
            }
        }
        for table in schema.tables {
            found.table(table);
        }
        found.keywords(&word.typed);
    }
    let items = found.finish(&word.typed);
    (!items.is_empty()).then_some(Suggestions {
        range: word.range,
        items,
    })
}

struct WordAt {
    range: Range<usize>,
    typed: String,
    /// The name was started with a quote.
    quoted: bool,
}
/// The word that ends at the cursor, which may be empty. Nothing is suggested inside a word,
/// string, number, or comment.
fn word_at(text: &str, all: &[Token], cursor: usize) -> Option<WordAt> {
    let token = all.get(all.partition_point(|t| t.range.end < cursor));
    let Some(token) = token.filter(|t| t.range.start < cursor) else {
        return Some(WordAt {
            range: cursor..cursor,
            typed: String::new(),
            quoted: false,
        });
    };
    let start = token.range.start;
    match token.kind {
        Kind::Symbol => Some(WordAt {
            range: cursor..cursor,
            typed: String::new(),
            quoted: false,
        }),
        Kind::Word if token.range.end == cursor => Some(WordAt {
            range: start..cursor,
            typed: text[start..cursor].into(),
            quoted: false,
        }),
        Kind::QuotedName => {
            // An unfinished name runs on to the next quote, so look only at what is around.
            let typed = &text[start + 1..cursor];
            let next = text[cursor..].chars().next();
            let closed = typed.contains(['"', '`', ']', '\n']);
            if closed || next.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                return None;
            }
            let quote = next.is_some_and(|c| matches!(c, '"' | '`' | ']'));
            Some(WordAt {
                range: start..cursor + usize::from(quote),
                typed: typed.into(),
                quoted: true,
            })
        }
        _ => None,
    }
}
fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}
/// The name in a word or quoted name, without its quotes.
fn name_of(text: &str, token: &Token) -> Option<String> {
    let name = &text[token.range.clone()];
    match token.kind {
        Kind::Word => Some(name.into()),
        Kind::QuotedName => {
            let quote = name.chars().next()?;
            let inner = name[1..].trim_end_matches([quote, ']']);
            Some(inner.replace(&quote.to_string().repeat(2), &quote.to_string()))
        }
        _ => None,
    }
}
impl<'a> Schema<'a> {
    fn table(&self, schema: Option<&str>, name: &str) -> Option<&'a TableName> {
        let matching = self
            .tables
            .iter()
            .filter(|t| same(&t.name, name) && schema.is_none_or(|schema| same(&t.schema, schema)));
        // Postgres looks in `public` unless told otherwise.
        matching.min_by_key(|t| t.schema != "public")
    }
    /// The tables in a statement, each with the name that its columns go by.
    fn used_tables(
        &self,
        text: &str,
        all: &[Token],
        statement: &Range<usize>,
    ) -> Vec<(String, &'a TableName)> {
        let inside = |t: &&Token| {
            t.kind != Kind::Comment
                && t.range.start >= statement.start
                && t.range.end <= statement.end
        };
        let tokens: Vec<&Token> = all.iter().filter(inside).collect();
        let part = |i: usize| tokens.get(i).map_or("", |t| &text[t.range.clone()]);
        let name = |i: usize| tokens.get(i).and_then(|t| name_of(text, t));
        let mut used = vec![];
        for i in 1..tokens.len() {
            let before = part(i - 1);
            // The comma separates tables too. Other lists hold no table names.
            if before != "," && !BEFORE_TABLE.contains(&before.to_ascii_uppercase().as_str()) {
                continue;
            }
            let (table, next) = match (name(i), name(i + 2)) {
                (Some(schema), Some(table)) if part(i + 1) == "." => {
                    (self.table(Some(&schema), &table), i + 3)
                }
                (Some(table), _) => (self.table(None, &table), i + 1),
                (None, _) => (None, i + 1),
            };
            let Some(table) = table else {
                continue;
            };
            let next = next + usize::from(part(next).eq_ignore_ascii_case("AS"));
            let alias = name(next).filter(|_| !is_keyword(part(next)));
            used.push((alias.unwrap_or_else(|| table.name.clone()), table));
        }
        used
    }
}

/// Collects matching names, best matches first.
struct Finder {
    dialect: Dialect,
    typed: String,
    quoted: bool,
    seen: HashSet<String>,
    items: Vec<(usize, Suggestion)>,
}
impl Finder {
    /// A name that starts with the typed text ranks above one that only contains it.
    fn rank(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        if name.starts_with(&self.typed) {
            Some(0)
        } else {
            (self.typed.chars().count() >= 2 && name.contains(&self.typed)).then_some(1)
        }
    }
    fn push(&mut self, rank: usize, text: String, detail: String) {
        if self.seen.insert(text.clone()) {
            self.items.push((rank, Suggestion { text, detail }));
        }
    }
    fn add(&mut self, extra_rank: usize, name: &str, detail: &str) {
        if let Some(rank) = self.rank(name) {
            let text = self.identifier(name);
            self.push(rank + extra_rank, text, detail.into());
        }
    }
    fn columns(&mut self, schema: Schema<'_>, table: &TableName) {
        for column in schema.columns.get(table).into_iter().flatten() {
            self.add(0, column, &table.name);
        }
    }
    fn table(&mut self, table: &TableName) {
        let Some(rank) = self.rank(&table.name).or_else(|| self.rank(&table.label())) else {
            return;
        };
        let mut text = self.identifier(&table.name);
        // Tables outside the default schema need its name.
        if self.dialect == Dialect::Postgres && !matches!(table.schema.as_str(), "" | "public") {
            text = format!("{}.{text}", self.identifier(&table.schema));
        }
        self.push(rank, text, "table".into());
    }
    fn keywords(&mut self, typed: &str) {
        if typed.is_empty() || self.quoted {
            return;
        }
        let lower = typed.starts_with(|c: char| c.is_lowercase());
        for keyword in KEYWORDS {
            if self.rank(keyword) == Some(0) && sql::has_keyword(self.dialect, keyword) {
                let text = if lower {
                    keyword.to_lowercase()
                } else {
                    (*keyword).to_owned()
                };
                self.push(0, text, "keyword".into());
            }
        }
    }
    /// Quotes a name only where the server would misread it.
    fn identifier(&self, name: &str) -> String {
        let folds = self.dialect == Dialect::Postgres;
        let plain = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !(folds && name.contains(|c: char| c.is_ascii_uppercase()))
            && !is_keyword(name);
        if plain && !self.quoted {
            name.into()
        } else {
            quote_name(name, self.dialect)
        }
    }
    fn finish(mut self, typed: &str) -> Vec<Suggestion> {
        self.items.sort_by_key(|(rank, _)| *rank);
        let items = self.items.into_iter().map(|(_, item)| item);
        // What is already complete needs no suggestion.
        items
            .filter(|item| !item.text.eq_ignore_ascii_case(typed))
            .take(MAX_ITEMS)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(schema: &str, name: &str) -> TableName {
        TableName {
            schema: schema.into(),
            name: name.into(),
        }
    }
    /// Suggests at the `|` in `text`.
    fn at(dialect: Dialect, text: &str, forced: bool) -> Vec<String> {
        let tables = [
            table("public", "users"),
            table("public", "orders"),
            table("sales", "orders"),
            table("public", "Mixed Case"),
        ];
        let names = |names: &[&str]| names.iter().map(ToString::to_string).collect();
        let columns = Columns::from([
            (tables[0].clone(), names(&["id", "email", "order"])),
            (tables[1].clone(), names(&["id", "user_id", "total"])),
            (tables[2].clone(), names(&["region"])),
        ]);
        let schema = Schema {
            dialect,
            tables: &tables,
            columns: &columns,
        };
        let cursor = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let found = suggest(&text, cursor, schema, forced);
        let items = found.map(|f| f.items).unwrap_or_default();
        items.into_iter().map(|item| item.text).collect()
    }
    fn postgres(text: &str) -> Vec<String> {
        at(Dialect::Postgres, text, false)
    }
    #[test]
    fn columns_come_from_the_tables_in_the_statement() {
        assert_eq!(postgres("SELECT em| FROM users"), ["email"]);
        assert_eq!(
            postgres("SELECT o.| FROM orders o"),
            ["id", "user_id", "total"]
        );
        assert_eq!(
            postgres("SELECT o.| FROM users, sales.orders AS o"),
            ["region"]
        );
        assert_eq!(
            postgres("SELECT * FROM users u JOIN \"orders\" ON orders.to|"),
            ["total"]
        );
        // Before FROM is written, a table's own name is enough.
        assert_eq!(postgres("SELECT users.or|"), ["\"order\""]);
        // Other statements do not count.
        assert_eq!(postgres("SELECT 1 FROM users; SELECT ema|"), [""; 0]);
        assert_eq!(postgres("SELECT ema| ; SELECT 1 FROM users"), [""; 0]);
    }
    #[test]
    fn tables_are_quoted_and_qualified_when_needed() {
        assert_eq!(
            postgres("SELECT * FROM or|"),
            ["orders", "sales.orders", "order"]
        );
        assert_eq!(postgres("SELECT * FROM sales.|"), ["orders"]);
        assert_eq!(postgres("SELECT * FROM mi|"), ["\"Mixed Case\""]);
        assert_eq!(postgres("SELECT * FROM \"Mi|"), ["\"Mixed Case\""]);
        assert_eq!(postgres("SELECT * FROM \"us|\" WHERE"), ["\"users\""]);
        assert_eq!(
            at(Dialect::Mysql, "SELECT * FROM mi|", false),
            ["`Mixed Case`"]
        );
    }
    #[test]
    fn keywords_follow_the_typed_case() {
        assert_eq!(postgres("SEL|"), ["SELECT"]);
        assert_eq!(postgres("sel|"), ["select"]);
        assert_eq!(postgres("SELECT|"), [""; 0]);
        assert_eq!(postgres("ILI|"), ["ILIKE"]);
        assert_eq!(at(Dialect::Mysql, "ILI|", false), [""; 0]);
    }
    #[test]
    fn nothing_opens_too_early_or_inside_text() {
        for text in [
            "S|",
            "SELECT |",
            "SELECT 'us|'",
            "SELECT 'us|",
            "-- us|",
            "SELECT 1.|",
            "us|ers",
            "SELECT a.b.c.|",
            "|",
            "SELECT nope.|",
        ] {
            assert_eq!(postgres(text), [""; 0], "{text}");
        }
        assert_eq!(
            at(Dialect::Postgres, "SELECT | FROM users", true)[..2],
            ["id", "email"]
        );
        // Every cursor position in odd text is safe.
        let odd = "é\"ü`[ß.'x\n--\"é;$a$ .\"";
        for (i, _) in odd.char_indices().chain([(odd.len(), ' ')]) {
            for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
                at(dialect, &format!("{}|{}", &odd[..i], &odd[i..]), true);
            }
        }
    }
}
