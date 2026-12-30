//! Passwords in the system keyring, for connections that opt in.

use crate::connection::SavedConnection;
use anyhow::{Context, Result};

/// Stores the full connection URL under the URL without its password.
#[derive(Clone, Default)]
pub enum Keyring {
    #[default]
    System,
    #[cfg(test)]
    Memory(std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>),
}
impl Keyring {
    /// Returns the stored URL, including its password.
    pub async fn load(&self, saved: &SavedConnection) -> Result<Option<String>> {
        let url = match self {
            Self::System => {
                call(&saved.url, |entry| match entry.get_password() {
                    Err(keyring::Error::NoEntry) => Ok(None),
                    other => other.map(Some),
                })
                .await?
            }
            #[cfg(test)]
            Self::Memory(urls) => urls.lock().unwrap().get(&saved.url).cloned(),
        };
        // Never connect somewhere else because of what the keyring contains.
        Ok(url.filter(|url| SavedConnection::from_url(url).is_ok_and(|s| s.url == saved.url)))
    }
    pub async fn store(&self, saved: &SavedConnection, url: &str) -> Result<()> {
        match self {
            Self::System => {
                let url = url.to_owned();
                call(&saved.url, move |entry| entry.set_password(&url)).await
            }
            #[cfg(test)]
            Self::Memory(urls) => {
                urls.lock().unwrap().insert(saved.url.clone(), url.into());
                Ok(())
            }
        }
    }
    pub async fn delete(&self, saved: &SavedConnection) -> Result<()> {
        match self {
            Self::System => {
                call(&saved.url, |entry| match entry.delete_credential() {
                    Err(keyring::Error::NoEntry) => Ok(()),
                    other => other,
                })
                .await
            }
            #[cfg(test)]
            Self::Memory(urls) => {
                urls.lock().unwrap().remove(&saved.url);
                Ok(())
            }
        }
    }
}

/// Runs a keyring call on its own thread. It can wait for the user to unlock the keyring, and a
/// thread from the runtime would keep the program from quitting meanwhile.
async fn call<T: Send + 'static>(
    account: &str,
    work: impl FnOnce(keyring::Entry) -> keyring::Result<T> + Send + 'static,
) -> Result<T> {
    let account = account.to_owned();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = sender.send(keyring::Entry::new("dbrust", &account).and_then(work));
    });
    receiver
        .await
        .context("The keyring call stopped unexpectedly")?
        .context("System keyring")
}
