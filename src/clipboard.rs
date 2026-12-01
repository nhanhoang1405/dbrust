use anyhow::{Result, bail};
use crossterm::{clipboard::CopyToClipboard, execute};
use std::io;

#[derive(Default)]
pub struct TextClipboard {
    system: Option<arboard::Clipboard>,
    internal: Option<String>,
}
impl TextClipboard {
    fn terminal_enabled() -> bool {
        !cfg!(test) && std::env::var("DBRUST_CLIPBOARD").as_deref() != Ok("internal")
    }

    fn connect(&mut self) {
        if self.system.is_none() && Self::terminal_enabled() {
            self.system = arboard::Clipboard::new().ok();
        }
    }

    pub fn copy(&mut self, text: String) {
        if Self::terminal_enabled() {
            let _ = execute!(io::stdout(), CopyToClipboard::to_clipboard_from(&text));
        }
        self.connect();
        // Keep native Ctrl+V working when a desktop clipboard is available.
        if let Some(system) = &mut self.system
            && system.set_text(text.clone()).is_err()
        {
            self.system = None;
        }
        self.internal = Some(text);
    }

    pub fn paste(&mut self) -> Result<String> {
        if self.internal.is_none() {
            self.connect();
        }
        if let Some(system) = &mut self.system
            && let Ok(text) = system.get_text()
        {
            return Ok(text);
        }
        if let Some(text) = &self.internal {
            return Ok(text.clone());
        }
        bail!(
            "Clipboard unavailable or empty. Copy inside dbrust first, or use your terminal's paste shortcut"
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn headless_clipboard_preserves_multiline_unicode_and_empty_text() {
        let mut c = TextClipboard::default();
        assert!(c.paste().is_err());
        c.copy("hello 🌍\nline two".into());
        assert_eq!(c.paste().unwrap(), "hello 🌍\nline two");
        c.copy(String::new());
        assert_eq!(c.paste().unwrap(), "");
    }
}
