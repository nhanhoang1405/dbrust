mod app;
mod clipboard;
mod complete;
mod connection;
mod db;
mod export;
mod json;
mod preview;
mod redis_browser;
mod redis_db;
mod schema;
mod secrets;
mod session;
mod sql;
mod storage;

use anyhow::Result;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind, KeyboardEnhancementFlags, MouseEventKind, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
};
use std::{io, time::Duration};

const HELP: &str = "\
dbrust: terminal workbench for PostgreSQL, MySQL, SQLite, Redis, Valkey, and KeyDB

Usage: dbrust [URL | NAME]

  URL    Connect directly, for example postgres://alice@localhost/app.
         Leave the password out to keep it out of your shell history.
  NAME   Connect to a saved connection by its name.

  -h, --help      Show this help
  -V, --version   Show the version

Inside dbrust, F1 shows every shortcut and Ctrl+Q quits.";

struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
        let _ = execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste);
        ratatui::restore();
    }
}
#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let target = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => None,
        ["--help" | "-h"] => {
            println!("{HELP}");
            return Ok(());
        }
        ["--version" | "-V"] => {
            println!("dbrust {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        [target] if !target.starts_with('-') => Some(target.to_owned()),
        _ => anyhow::bail!("Unexpected arguments. Run `dbrust --help` for usage."),
    };
    let history = connection::History::load()?;
    let mut terminal = ratatui::init();
    let _guard = TerminalGuard;
    execute!(io::stdout(), EnableMouseCapture, EnableBracketedPaste)?;
    // Terminals that support this can tell Ctrl+Enter from Enter. Others ignore it.
    let _ = execute!(
        io::stdout(),
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
    let mut app = app::App::new(history, connection::data_folder());
    if let Some(target) = target {
        app.open(&target);
    }
    let mut redraw = true;
    while !app.should_quit() {
        redraw |= app.poll();
        if std::mem::take(&mut redraw) {
            terminal.draw(|frame| app.draw(frame))?;
        }
        // Background results are only expected while busy, so an idle app can sleep longer.
        let mut wait = Duration::from_millis(if app.busy() { 30 } else { 250 });
        for _ in 0..64 {
            if app.should_quit() || !event::poll(wait)? {
                break;
            }
            wait = Duration::ZERO;
            match event::read()? {
                // Pointer movement changes nothing on screen.
                Event::Mouse(mouse) if mouse.kind == MouseEventKind::Moved => continue,
                Event::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
                Event::Mouse(mouse) => app.mouse(mouse),
                Event::Paste(value) => app.paste(&value),
                _ => {}
            }
            redraw = true;
        }
    }
    if !app.save_editor() {
        anyhow::bail!("{}", app.status);
    }
    Ok(())
}
