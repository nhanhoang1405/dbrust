use crate::storage::write_private;
use anyhow::{Context, Result, bail};
use directories::ProjectDirs;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
use url::Url;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedConnection {
    /// Never contains the password.
    pub url: String,
    pub needs_password: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(flatten)]
    pub options: Options,
}
/// Choices the user makes for a saved connection.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Options {
    /// Connect read-only until writes are explicitly allowed.
    pub production: bool,
    /// Keep the password in the system keyring.
    pub save_password: bool,
    /// Keep the editor text and the run history on this computer.
    pub keep_history: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            production: false,
            save_password: false,
            keep_history: true,
        }
    }
}

impl SavedConnection {
    /// The name to show for this connection.
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            &self.url
        } else {
            &self.name
        }
    }
    pub fn from_url(raw: &str) -> Result<Self> {
        if raw.starts_with("sqlite:") {
            return Ok(Self {
                url: raw.into(),
                ..Default::default()
            });
        }
        let mut url = Url::parse(raw).context("Invalid connection URL")?;
        if !matches!(
            url.scheme(),
            "postgres" | "postgresql" | "mysql" | "redis" | "rediss" | "valkey" | "keydb"
        ) {
            bail!(
                "Use postgres://, mysql://, sqlite:, redis://, rediss://, valkey://, or keydb://"
            );
        }
        let mut secret = url.password().is_some();
        url.set_password(None)
            .map_err(|_| anyhow::anyhow!("Invalid URL"))?;
        let params: Vec<(String, String)> = url
            .query_pairs()
            .filter_map(|(k, v)| {
                if matches!(
                    k.to_ascii_lowercase().as_str(),
                    "password" | "pass" | "sslpassword"
                ) {
                    secret = true;
                    None
                } else {
                    Some((k.into_owned(), v.into_owned()))
                }
            })
            .collect();
        url.set_query(None);
        if !params.is_empty() {
            url.query_pairs_mut().extend_pairs(params);
        }
        Ok(Self {
            url: url.into(),
            needs_password: secret,
            ..Default::default()
        })
    }

    pub fn with_password(&self, password: &str) -> Result<String> {
        if !self.needs_password {
            return Ok(self.url.clone());
        }
        let mut url = Url::parse(&self.url)?;
        url.set_password(Some(&encode_component(password)))
            .map_err(|_| anyhow::anyhow!("Invalid URL"))?;
        Ok(url.into())
    }
}

/// Whether traffic to this server stays on this machine.
pub fn is_local(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return true;
    };
    // A socket path can replace the host as a query parameter.
    let socket = url
        .query_pairs()
        .any(|(k, v)| k == "socket" || (matches!(&*k, "host" | "hostaddr") && v.starts_with('/')));
    let host = url.host_str().unwrap_or_default();
    let host = host.trim_matches(['[', ']']);
    socket
        || raw.starts_with("sqlite:")
        || host.is_empty()
        || host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().starts_with("%2f")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub fn manual_url(
    driver: &str,
    host: &str,
    port: &str,
    db: &str,
    user: &str,
    password: &str,
) -> Result<String> {
    if !matches!(
        driver,
        "postgres" | "mysql" | "sqlite" | "redis" | "rediss" | "valkey" | "keydb"
    ) {
        bail!("Driver must be postgres, mysql, sqlite, redis, rediss, valkey, or keydb");
    }
    if driver == "sqlite" {
        if db.is_empty() {
            bail!("Enter a SQLite path or :memory:");
        }
        return Ok(if db == ":memory:" {
            "sqlite::memory:".into()
        } else {
            format!("sqlite://{db}?mode=rwc")
        });
    }
    let redis = matches!(driver, "redis" | "rediss" | "valkey" | "keydb");
    if host.is_empty() || (!redis && (db.is_empty() || user.is_empty())) {
        bail!("Host, database, and username are required");
    }
    let mut url = Url::parse(&format!("{driver}://localhost"))?;
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    url.set_host(Some(&host)).context("Invalid host")?;
    let port = if port.is_empty() {
        if driver == "mysql" {
            3306
        } else if redis {
            6379
        } else {
            5432
        }
    } else {
        port.parse::<u16>().context("Port must be 1–65535")?
    };
    if port == 0 {
        bail!("Port must be 1–65535");
    }
    url.set_port(Some(port))
        .map_err(|_| anyhow::anyhow!("Invalid port"))?;
    url.set_username(&encode_component(user))
        .map_err(|_| anyhow::anyhow!("Invalid username"))?;
    if !redis || !password.is_empty() {
        url.set_password(Some(&encode_component(password)))
            .map_err(|_| anyhow::anyhow!("Invalid password"))?;
    }
    if redis {
        let index = if db.is_empty() {
            0
        } else {
            db.parse::<u32>()
                .context("Redis database must be a nonnegative number")?
        };
        url.set_path(&index.to_string());
    } else {
        url.set_path(&encode_component(db));
    }
    Ok(url.into())
}

fn encode_component(value: &str) -> String {
    utf8_percent_encode(value, NON_ALPHANUMERIC).to_string()
}

/// Where the editor text and run history are kept.
pub fn data_folder() -> Option<PathBuf> {
    ProjectDirs::from("", "", "dbrust").map(|dirs| dirs.data_dir().join("connections"))
}

#[derive(Default)]
pub struct History {
    pub entries: Vec<SavedConnection>,
    pub path: PathBuf,
    /// Entries this version cannot read. They are written back unchanged.
    unreadable: Vec<serde_json::Value>,
    /// Set when the whole file is invalid, so it is set aside before the first save.
    invalid_file: bool,
}
impl History {
    pub fn load() -> Result<Self> {
        let path = ProjectDirs::from("", "", "dbrust")
            .context("Cannot locate config directory")?
            .config_dir()
            .join("connections.json");
        Self::load_from(path)
    }
    pub fn load_from(path: PathBuf) -> Result<Self> {
        let mut history = Self {
            path,
            ..Default::default()
        };
        let data = match fs::read_to_string(&history.path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(history),
            Err(e) => return Err(e.into()),
        };
        let Ok(values) = serde_json::from_str::<Vec<serde_json::Value>>(&data) else {
            history.invalid_file = true;
            return Ok(history);
        };
        for value in values {
            let entry = serde_json::from_value::<SavedConnection>(value.clone())
                .map_err(anyhow::Error::from)
                .and_then(|entry| {
                    let mut clean = SavedConnection::from_url(&entry.url)?;
                    clean.needs_password |= entry.needs_password;
                    Ok(SavedConnection {
                        name: entry.name,
                        options: entry.options,
                        ..clean
                    })
                });
            match entry {
                Ok(entry) => history.entries.push(entry),
                Err(_) => history.unreadable.push(value),
            }
        }
        Ok(history)
    }
    /// Explains saved connections that could not be loaded.
    pub fn warning(&self) -> Option<String> {
        if self.invalid_file {
            Some(format!(
                "{} is not valid JSON. It will be renamed to {} when you next connect.",
                self.path.display(),
                self.aside().display()
            ))
        } else if !self.unreadable.is_empty() {
            Some(format!(
                "Skipped {} saved connection(s) that could not be read in {}.",
                self.unreadable.len(),
                self.path.display()
            ))
        } else {
            None
        }
    }
    fn aside(&self) -> PathBuf {
        self.path.with_extension("json.invalid")
    }
    /// Finds a saved connection by its name or by its URL without the password.
    pub fn find(&self, target: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| !e.name.is_empty() && e.name == target)
            .or_else(|| self.entries.iter().position(|e| e.url == target))
    }
    /// Adds what is already known about this server. Undoing a choice needs an explicit edit, so
    /// typing the URL of a production server never makes it writable.
    pub fn merge(&self, mut entry: SavedConnection) -> SavedConnection {
        if let Some(known) = self.entries.iter().find(|e| e.url == entry.url) {
            if entry.name.is_empty() {
                entry.name.clone_from(&known.name);
            }
            entry.options.production |= known.options.production;
            entry.options.save_password |= known.options.save_password;
            entry.options.keep_history &= known.options.keep_history;
        }
        entry
    }
    /// Moves a used connection to the top. Only unnamed ones are ever dropped.
    pub fn remember(&mut self, entry: SavedConnection) -> Result<()> {
        self.entries.retain(|e| e.url != entry.url);
        self.entries.insert(0, entry);
        let mut unnamed = 0;
        self.entries.retain(|e| {
            unnamed += usize::from(e.name.is_empty());
            !e.name.is_empty() || unnamed <= 20
        });
        self.save()
    }
    pub fn replace(&mut self, index: usize, entry: SavedConnection) -> Result<()> {
        if let Some(old) = self.entries.get_mut(index) {
            *old = entry.clone();
        }
        let mut i = 0;
        self.entries.retain(|e| {
            i += 1;
            i - 1 == index || e.url != entry.url
        });
        self.save()
    }
    pub fn remove(&mut self, index: usize) -> Result<()> {
        if index < self.entries.len() {
            self.entries.remove(index);
        }
        self.save()
    }
    fn save(&mut self) -> Result<()> {
        if self.invalid_file {
            fs::rename(&self.path, self.aside())?;
            self.invalid_file = false;
        }
        let mut saved = self
            .entries
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        saved.extend(self.unreadable.iter().cloned());
        write_private(&self.path, &serde_json::to_string_pretty(&saved)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secrets_are_removed_and_reconnect_is_encoded() {
        let saved = SavedConnection::from_url(
            "postgres://alice:secret@localhost/db?password=other&sslmode=require",
        )
        .unwrap();
        assert!(!saved.url.contains("secret"));
        assert!(!saved.url.contains("other"));
        assert!(saved.needs_password);
        let restored = Url::parse(&saved.with_password("a@b:c/d").unwrap()).unwrap();
        assert_eq!(restored.password(), Some("a%40b%3Ac%2Fd"));
        assert!(saved.url.contains("sslmode=require"));
    }
    #[test]
    fn manual_fields_encode_credentials() {
        let url = manual_url("mysql", "localhost", "", "my db", "a@b", "p/q").unwrap();
        assert!(url.contains("a%40b:p%2Fq"));
        assert!(url.contains(":3306/my%20db"));
        assert!(manual_url("postgres", "localhost", "0", "db", "u", "p").is_err());
    }
    #[test]
    fn history_roundtrip_deduplicates() {
        let path = std::env::temp_dir().join(format!(
            "dbrust-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut history = History::load_from(path.clone()).unwrap();
        let saved = SavedConnection::from_url("mysql://u:p@localhost/db").unwrap();
        history.remember(saved.clone()).unwrap();
        history.remember(saved).unwrap();
        let loaded = History::load_from(path.clone()).unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert!(loaded.entries[0].needs_password);
        assert!(!fs::read_to_string(&path).unwrap().contains("u:p"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn unreadable_history_is_kept_and_does_not_block_startup() {
        let dir = std::env::temp_dir().join(format!("dbrust-history-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connections.json");
        fs::write(
            &path,
            r#"[{"url":"mssql://a@h/db","needs_password":true},{"url":"sqlite::memory:","needs_password":false}]"#,
        )
        .unwrap();
        let mut history = History::load_from(path.clone()).unwrap();
        assert_eq!(history.entries.len(), 1);
        assert!(history.warning().unwrap().contains("Skipped 1"));
        let saved = SavedConnection::from_url("mysql://u@localhost/db").unwrap();
        history.remember(saved.clone()).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("mssql://a@h/db")
        );

        fs::write(&path, "[{broken").unwrap();
        let mut history = History::load_from(path.clone()).unwrap();
        assert!(history.warning().unwrap().contains("not valid JSON"));
        history.remember(saved).unwrap();
        assert!(history.warning().is_none());
        assert_eq!(History::load_from(path).unwrap().entries.len(), 1);
        let aside = dir.join("connections.json.invalid");
        assert_eq!(fs::read_to_string(aside).unwrap(), "[{broken");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn names_and_options_survive_reconnecting_by_url() {
        let dir = std::env::temp_dir().join(format!("dbrust-names-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connections.json");
        // Files from before these options existed still load.
        fs::write(
            &path,
            r#"[{"url":"postgres://u@db.example.com/app","needs_password":true}]"#,
        )
        .unwrap();
        let mut history = History::load_from(path.clone()).unwrap();
        let mut live = history.entries[0].clone();
        assert_eq!(live.options, Options::default());
        live.name = "live".into();
        live.options.production = true;
        history.replace(0, live.clone()).unwrap();

        let typed = SavedConnection::from_url("postgres://u:p@db.example.com/app").unwrap();
        assert_eq!(history.merge(typed), live);
        for i in 0..30 {
            let entry = SavedConnection::from_url(&format!("sqlite:{i}.db")).unwrap();
            history.remember(entry).unwrap();
        }
        let mut history = History::load_from(path).unwrap();
        assert_eq!(history.entries.len(), 21);
        let index = history.find("live").unwrap();
        assert_eq!(history.entries[index], live);
        history.remove(index).unwrap();
        assert_eq!(history.find("live"), None);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn only_traffic_that_leaves_the_machine_is_remote() {
        for local in [
            "sqlite:x.db",
            "postgres://u@localhost/db",
            "postgres://u@127.0.0.1:55/db",
            "postgres://u@[::1]/db",
            "postgres://u@%2Fvar%2Frun%2Fpostgresql/db",
            "postgres:///db?host=/var/run/postgresql",
            "mysql://u@db/x?socket=/run/mysqld.sock",
        ] {
            assert!(is_local(local), "{local}");
        }
        for remote in [
            "postgres://u@db.example.com/db",
            "redis://10.0.0.5:6379/0",
            "mysql://u@localhost.example.com/db",
        ] {
            assert!(!is_local(remote), "{remote}");
        }
    }
    #[test]
    fn literal_percent_and_ipv6_are_preserved() {
        let raw = manual_url("postgres", "::1", "5432", "db/name", "user%20", "p%2Fword").unwrap();
        let url = Url::parse(&raw).unwrap();
        assert_eq!(url.host_str(), Some("[::1]"));
        assert_eq!(url.username(), "user%2520");
        assert_eq!(url.password(), Some("p%252Fword"));
        assert_eq!(url.path(), "/db%2Fname");
        let saved = SavedConnection::from_url(&raw).unwrap();
        assert_eq!(
            Url::parse(&saved.with_password("p%2Fword").unwrap())
                .unwrap()
                .password(),
            Some("p%252Fword")
        );
    }
    #[test]
    fn redis_manual_defaults_and_password_history() {
        for driver in ["redis", "rediss", "valkey", "keydb"] {
            let raw = manual_url(driver, "localhost", "", "", "", "").unwrap();
            let parsed = Url::parse(&raw).unwrap();
            assert_eq!(parsed.port(), Some(6379));
            assert_eq!(parsed.path(), "/0");
            assert!(parsed.password().is_none());
            let raw = manual_url(driver, "localhost", "", "2", "default", "p%word").unwrap();
            let saved = SavedConnection::from_url(&raw).unwrap();
            assert!(saved.needs_password);
            assert!(!saved.url.contains("p%25word"));
            assert_eq!(
                Url::parse(&saved.with_password("p%word").unwrap())
                    .unwrap()
                    .password(),
                Some("p%25word")
            );
        }
        assert!(manual_url("redis", "localhost", "", "abc", "", "").is_err());
    }
}
