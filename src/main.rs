mod app;
mod clipboard;
mod connection;
mod db;
mod redis_browser;
mod redis_db;
mod schema;
mod session;
mod sql;

use anyhow::Result;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind, MouseEventKind,
    },
    execute,
};
use std::{io, time::Duration};

struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste);
        ratatui::restore();
    }
}
#[tokio::main]
async fn main() -> Result<()> {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!(
            "dbrust — terminal database workbench\n\nUsage: cargo run --release\n\nConnect to PostgreSQL, MySQL, SQLite, Redis, Valkey, or KeyDB using the startup form.\nF1 help · F5 execute · F2 connections · Ctrl+Q quit"
        );
        return Ok(());
    }
    let history = connection::History::load()?;
    let mut terminal = ratatui::init();
    let _guard = TerminalGuard;
    execute!(io::stdout(), EnableMouseCapture, EnableBracketedPaste)?;
    let mut app = app::App::new(history);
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
    Ok(())
}
