//! SQL that is kept between sessions: the editor text and the run history of each connection.

use crate::sql::{self, Dialect};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Pinned entries do not count towards this limit.
const MAX_ENTRIES: usize = 1000;
/// Longer scripts are not added to the history.
pub const MAX_LENGTH: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Seconds since 1970.
    pub time: u64,
    pub text: String,
    pub ms: u64,
    pub ok: bool,
    #[serde(default)]
    pub pinned: bool,
}
impl Entry {
    pub fn new(text: String, ms: u128, ok: bool) -> Self {
        Self {
            time: now(),
            text,
            ms: ms.min(u128::from(u64::MAX)) as u64,
            ok,
            pinned: false,
        }
    }
    /// How long ago this ran, for example `5m` or `3d`.
    pub fn age(&self) -> String {
        match now().saturating_sub(self.time) {
            0..60 => "now".into(),
            s @ 60..3600 => format!("{}m", s / 60),
            s @ 3600..86_400 => format!("{}h", s / 3600),
            s => format!("{}d", s / 86_400),
        }
    }
}
fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

/// The files of one connection. Without a folder nothing is kept.
#[derive(Clone, Default)]
pub struct Storage {
    folder: Option<PathBuf>,
}
impl Storage {
    /// `root` holds one folder per connection, named after its URL without the password.
    pub fn new(root: &Path, url: &str) -> Self {
        Self {
            folder: Some(root.join(folder_name(url))),
        }
    }
    pub fn is_enabled(&self) -> bool {
        self.folder.is_some()
    }
    /// Keeps the files when a connection's URL changes, unless the new URL already has some.
    pub fn rename(root: &Path, old: &str, new: &str) -> Result<()> {
        let (old, new) = (root.join(folder_name(old)), root.join(folder_name(new)));
        if old != new && old.exists() && !new.exists() {
            fs::rename(old, new)?;
        }
        Ok(())
    }
    pub fn load_editor(&self) -> Result<Option<String>> {
        self.read("editor.sql")
    }
    pub fn save_editor(&self, text: &str) -> Result<()> {
        self.write("editor.sql", text)
    }
    /// Pinned entries first, then the most recent.
    pub fn history(&self) -> Result<Vec<Entry>> {
        let text = self.read("history.jsonl")?.unwrap_or_default();
        let mut entries: Vec<Entry> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        entries.sort_by_key(|e| (std::cmp::Reverse(e.pinned), std::cmp::Reverse(e.time)));
        Ok(entries)
    }
    /// Adds a run. The same text is kept once, with its latest run.
    pub fn record(&self, mut entry: Entry) -> Result<()> {
        self.change(|entries| {
            if let Some(i) = entries.iter().position(|e| e.text == entry.text) {
                entry.pinned = entries.remove(i).pinned;
            }
            entries.insert(0, entry);
            let mut unpinned = 0;
            entries.retain(|e| {
                unpinned += usize::from(!e.pinned);
                e.pinned || unpinned <= MAX_ENTRIES
            });
        })
    }
    pub fn toggle_pin(&self, text: &str) -> Result<()> {
        self.change(|entries| {
            for entry in entries.iter_mut().filter(|e| e.text == text) {
                entry.pinned = !entry.pinned;
            }
        })
    }
    pub fn forget(&self, text: &str) -> Result<()> {
        self.change(|entries| entries.retain(|e| e.text != text))
    }
    /// Reads the file again first, because another dbrust may have added to it.
    fn change(&self, change: impl FnOnce(&mut Vec<Entry>)) -> Result<()> {
        let mut entries = self.history()?;
        change(&mut entries);
        let mut text = String::new();
        for entry in entries {
            text += &serde_json::to_string(&entry)?;
            text.push('\n');
        }
        self.write("history.jsonl", &text)
    }
    fn read(&self, name: &str) -> Result<Option<String>> {
        let Some(folder) = &self.folder else {
            return Ok(None);
        };
        match fs::read_to_string(folder.join(name)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("Cannot read {name}")),
        }
    }
    fn write(&self, name: &str, text: &str) -> Result<()> {
        match &self.folder {
            Some(folder) => write_private(&folder.join(name), text),
            None => Ok(()),
        }
    }
}

/// Readable enough to recognize, and unique because of the hash of the whole URL.
fn folder_name(url: &str) -> String {
    let readable: String = url
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(60)
        .collect();
    // FNV-1a. The standard hasher may change between Rust versions.
    let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{readable}-{hash:016x}")
}

/// Whether running `text` would put a password into the history.
pub fn has_password(text: &str, dialect: Option<Dialect>) -> bool {
    let Some(dialect) = dialect else {
        return text.lines().any(|line| {
            let line = line.trim_start().to_ascii_uppercase();
            let mut words = line.split_whitespace();
            match words.next() {
                Some("ACL" | "AUTH" | "HELLO" | "MIGRATE") => true,
                Some("CONFIG") => words.next() == Some("SET"),
                _ => false,
            }
        });
    };
    sql::statements(text, dialect).into_iter().any(|range| {
        let statement = &text[range];
        let first = sql::words(statement, dialect, 1);
        matches!(
            first.first().map(String::as_str),
            Some("CREATE" | "ALTER" | "SET" | "GRANT" | "CHANGE")
        ) && [
            "PASSWORD",
            "IDENTIFIED",
            "MASTER_PASSWORD",
            "SOURCE_PASSWORD",
        ]
        .iter()
        .any(|word| sql::contains_word(statement, dialect, word))
    })
}

/// Replaces a file completely or not at all. Only the current user can read it.
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    let folder = path.parent().context("Invalid path")?;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    // Each process has its own temporary file, so two of them cannot mix their contents.
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(temp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("dbrust-storage-{name}-{}", std::process::id()))
    }
    fn entry(time: u64, text: &str) -> Entry {
        Entry {
            time,
            ..Entry::new(text.into(), 5, true)
        }
    }
    #[test]
    fn history_keeps_pins_and_the_latest_runs() {
        let root = folder("history");
        let storage = Storage::new(&root, "postgres://u@h/db");
        assert_eq!(storage.history().unwrap(), []);
        storage.record(entry(1, "keep\nme")).unwrap();
        storage.toggle_pin("keep\nme").unwrap();
        // Write the bulk directly; recording one by one would sync a thousand files.
        let many = (2..1100).map(|i| serde_json::to_string(&entry(i, &format!("q{i}"))).unwrap());
        let mut text = storage.read("history.jsonl").unwrap().unwrap();
        text += &many.collect::<Vec<_>>().join("\n");
        text += "\n{broken";
        storage.write("history.jsonl", &text).unwrap();
        storage.record(entry(2000, "q50")).unwrap();
        let entries = storage.history().unwrap();
        assert_eq!(entries.len(), 1001);
        assert!(entries[0].pinned && entries[0].text == "keep\nme");
        assert_eq!((entries[1].text.as_str(), entries[1].time), ("q50", 2000));
        assert_eq!(entries.iter().filter(|e| e.text == "q50").count(), 1);
        assert!(!entries.iter().any(|e| e.text == "q2"));
        storage.forget("q50").unwrap();
        assert!(!storage.history().unwrap().iter().any(|e| e.text == "q50"));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn files_are_private_and_separate_for_each_connection() {
        let root = folder("private");
        let a = Storage::new(&root, "postgres://u@h/a?x=1");
        let b = Storage::new(&root, "postgres://u@h/a?x/1");
        a.save_editor("SELECT 'é'").unwrap();
        assert_eq!(b.load_editor().unwrap(), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            let folder = a.folder.clone().unwrap();
            assert_eq!(mode(&folder), 0o700);
            assert_eq!(mode(&folder.join("editor.sql")), 0o600);
        }
        Storage::rename(&root, "postgres://u@h/a?x=1", "mysql://new").unwrap();
        let moved = Storage::new(&root, "mysql://new").load_editor().unwrap();
        assert_eq!(moved.unwrap(), "SELECT 'é'");
        assert_eq!(a.load_editor().unwrap(), None);
        Storage::default().save_editor("nowhere").unwrap();
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn passwords_are_recognized() {
        let sql = Some(Dialect::Postgres);
        for secret in [
            "SELECT 1; alter role x WITH PASSWORD 'y'",
            "CREATE USER a IDENTIFIED BY 'b'",
            "SET password = 'x'",
        ] {
            assert!(has_password(secret, sql), "{secret}");
        }
        for plain in [
            "SELECT password FROM users",
            "CREATE TABLE t(a text DEFAULT 'password')",
            "UPDATE users SET password = NULL",
        ] {
            assert!(!has_password(plain, sql), "{plain}");
        }
        assert!(has_password("GET a\n config set requirepass x", None));
        assert!(!has_password("CONFIG GET maxmemory", None));
    }
}
