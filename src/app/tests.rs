//! Tests that drive whole screens through keys, mouse events, and rendering.

use super::{form::Mode, *};
use crate::db::{Cell, ColumnInfo};
use std::time::Duration;

fn redis(a: &mut App) -> &mut RedisPanel {
    a.redis.as_mut().expect("connected to Redis")
}
fn press(a: &mut App, code: KeyCode) {
    a.key(KeyEvent::new(code, M::NONE));
}
fn app() -> App {
    App::new(History::default(), None)
}
#[test]
fn keyboard_focus_and_scrolling_are_distinct() {
    let mut a = app();
    a.connecting = false;
    a.focus = Focus::Results;
    a.results.area = Rect::new(0, 0, 30, 6);
    a.results.result.columns = vec!["a".into(), "b".into(), "c".into()];
    a.results.result.rows = vec![vec!["a value with 25 characters".into(); 3]; 100];
    a.key(KeyEvent::new(KeyCode::Down, M::SHIFT));
    assert_eq!(a.results.y, 1);
    assert_eq!(a.results.row, 0);
    a.key(KeyEvent::new(KeyCode::Down, M::CONTROL));
    assert_eq!(a.results.y, 11);
    a.key(KeyEvent::new(KeyCode::Right, M::ALT));
    assert_eq!(a.results.x, 10);
    a.key(KeyEvent::new(KeyCode::Tab, M::NONE));
    assert_eq!(a.focus, Focus::Browser);
    a.key(KeyEvent::new(KeyCode::BackTab, M::SHIFT));
    assert_eq!(a.focus, Focus::Results);
}
#[test]
fn mouse_scrolls_under_pointer_and_selects_cells() {
    let mut a = app();
    a.connecting = false;
    a.panes[2] = Rect::new(10, 10, 30, 10);
    a.results.area = Rect::new(11, 11, 27, 7);
    a.results.result.columns = vec!["a".into(), "b".into()];
    a.results.result.rows = vec![vec!["a value with 25 characters".into(); 2]; 100];
    a.mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 15,
        row: 15,
        modifiers: M::NONE,
    });
    assert_eq!(a.results.y, 3);
    a.mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 15,
        row: 15,
        modifiers: M::SHIFT,
    });
    assert_eq!(a.results.x, 3);
    a.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 15,
        row: 13,
        modifiers: M::NONE,
    });
    assert_eq!(a.results.row, 4);
    assert_eq!(a.focus, Focus::Results);
}
#[test]
fn workbench_footer_and_panel_edges_follow_status() {
    for width in [55, 80, 100, 120] {
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(width, 40)).unwrap();
        let mut a = app();
        a.connecting = false;
        a.status.clear();
        terminal.draw(|f| a.draw(f)).unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(a.panes[0].y, 0);
        assert_eq!(a.panes[1].y, 0);
        assert_eq!(a.panes[0].bottom(), a.buttons[0].y);
        assert_eq!(a.panes[2].bottom(), a.buttons[0].y);
        assert_eq!(a.buttons[3].right(), width);
        assert_eq!(a.buttons[3].bottom(), 40);
        let footer = a.buttons[0].y;
        let hint_rows: Vec<_> = (footer..40)
            .filter(|&y| (0..a.buttons[0].x).any(|x| buffer[(x, y)].symbol() != " "))
            .collect();
        assert_eq!(hint_rows, [footer, footer + 1]);
        let captions = ["F5 Run", "F2 Connections", "F3 Refresh", "F1 Help"];
        for (button, caption) in a.buttons.iter().zip(captions) {
            let text: String = (button.x + 1..button.right() - 1)
                .map(|x| buffer[(x, button.y + 1)].symbol())
                .collect();
            assert_eq!(text.trim(), caption, "footer at width {width}");
            assert_eq!(text.trim_start().len(), text.trim_end().len());
        }
        a.status = "Working status".into();
        terminal.draw(|f| a.draw(f)).unwrap();
        assert_eq!(a.panes[0].bottom(), a.buttons[0].y - 2);
        assert_eq!(a.panes[2].bottom(), a.buttons[0].y - 2);

        a.key(KeyEvent::new(KeyCode::Esc, M::NONE));
        a.redis = Some(RedisPanel::default());
        terminal.draw(|f| a.draw(f)).unwrap();
        assert_eq!(a.panes[0].bottom(), a.buttons[0].y);
        assert_eq!(a.panes[2].bottom(), a.buttons[0].y);
    }
}
#[test]
fn all_screens_render_at_supported_sizes() {
    for (w, h) in [(100, 40), (55, 26), (20, 8)] {
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        let mut a = app();
        for mode in [Mode::Url, Mode::Manual, Mode::History, Mode::Password] {
            a.form.set_mode(mode);
            terminal.draw(|f| a.draw(f)).unwrap();
            assert_eq!(terminal.backend().buffer()[(0, 0)].bg, Color::Reset);
        }
        a.connecting = false;
        terminal.draw(|f| a.draw(f)).unwrap();
        a.help = Some(Help::default());
        terminal.draw(|f| a.draw(f)).unwrap();
    }
}
#[test]
fn null_is_distinguishable_from_the_text_null() {
    let mut a = app();
    a.connecting = false;
    a.focus = Focus::Results;
    a.results.result = QueryResult {
        columns: vec![ColumnInfo {
            name: "note".into(),
            type_name: "TEXT".into(),
        }],
        rows: vec![vec![Cell::Null], vec!["NULL".into()], vec!["x".into()]],
        ..Default::default()
    };
    a.results.row = 2;
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    let screen = |terminal: &Terminal<ratatui::backend::TestBackend>| {
        let buffer = terminal.backend().buffer();
        (0..40)
            .map(|y| {
                (0..100)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    terminal.draw(|f| a.draw(f)).unwrap();
    let buffer = terminal.backend().buffer();
    let first = &buffer[(a.results.area.x, a.results.area.y + 1)];
    let second = &buffer[(a.results.area.x, a.results.area.y + 2)];
    assert_eq!((first.symbol(), second.symbol()), ("N", "N"));
    assert!(first.modifier.contains(Modifier::ITALIC));
    assert!(!second.modifier.contains(Modifier::ITALIC));
    a.results.row = 0;
    terminal.draw(|f| a.draw(f)).unwrap();
    assert!(screen(&terminal).contains("Cell [1, 1] TEXT is NULL"));
    a.results.row = 1;
    terminal.draw(|f| a.draw(f)).unwrap();
    assert!(screen(&terminal).contains("Cell [2, 1] TEXT: NULL"));
}
#[test]
fn mouse_places_editor_cursor_after_unicode_and_scroll() {
    let mut a = app();
    a.connecting = false;
    a.editor = input("hello 世界", false);
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    terminal.draw(|f| a.draw(f)).unwrap();
    a.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: a.panes[1].x + 9,
        row: a.panes[1].y + 1,
        modifiers: M::NONE,
    });
    assert_eq!(a.editor.cursor().1, 7);
    assert_eq!(a.focus, Focus::Editor);
}
#[tokio::test]
async fn startup_query_preview_and_history_reconnect() {
    let path = std::env::temp_dir().join(format!(
        "dbrust-app-{}.json",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut a = App::new(History::load_from(path.clone()).unwrap(), None);
    a.paste("sqlite::memory:");
    a.key(KeyEvent::new(KeyCode::Enter, M::NONE));
    wait_for_work(&mut a).await;
    assert!(!a.connecting, "{}", a.status);
    assert!(a.status.is_empty(), "{}", a.status);
    a.editor = input(
        "CREATE TABLE demo (id INTEGER); INSERT INTO demo VALUES (123); SELECT * FROM demo;",
        false,
    );
    a.key(KeyEvent::new(KeyCode::F(5), M::SHIFT));
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][0], "123");
    a.refresh(false);
    wait_for_work(&mut a).await;
    assert_eq!(a.tables.tables[0].name, "demo");
    a.focus = Focus::Browser;
    a.key(KeyEvent::new(KeyCode::Enter, M::NONE));
    wait_for_work(&mut a).await;
    assert!(a.editor.lines()[0].contains("CREATE TABLE demo"));
    assert_eq!(a.focus, Focus::Results);
    assert_eq!(a.results.result.rows[0][0], "123");
    let mut b = App::new(History::load_from(path.clone()).unwrap(), None);
    assert!(b.form.mode == Mode::History);
    b.key(KeyEvent::new(KeyCode::Enter, M::NONE));
    wait_for_work(&mut b).await;
    assert!(!b.connecting, "{}", b.status);
    std::fs::remove_file(path).unwrap();
}
async fn memory() -> Session {
    Session::connect("sqlite::memory:", false).await.unwrap()
}
async fn sqlite_app(setup: &str) -> App {
    let mut session = memory().await;
    session.execute(setup).await.unwrap();
    let mut a = app();
    a.connecting = false;
    let tables = session.tables().await.unwrap().0;
    a.columns = session.columns(&tables).await;
    a.dialect = session.dialect();
    a.tables = TableBrowser::new(tables);
    a.session = Some(Arc::new(Mutex::new(session)));
    a
}
fn screen(a: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| a.draw(f)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
#[tokio::test]
async fn previews_leave_the_editor_alone() {
    let mut a = sqlite_app("CREATE TABLE t(id INTEGER); INSERT INTO t VALUES (7)").await;
    a.editor = input("SELECT unsaved", false);
    a.focus = Focus::Browser;
    a.key(KeyEvent::new(KeyCode::Enter, M::NONE));
    assert_eq!(a.focus, Focus::Results);
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][0], "7");
    assert_eq!(a.editor.lines(), ["SELECT unsaved"]);
    a.focus = Focus::Browser;
    a.key(KeyEvent::new(KeyCode::Char('e'), M::NONE));
    assert_eq!(a.focus, Focus::Editor);
    assert_eq!(
        a.editor.lines(),
        ["SELECT unsaved", "", "SELECT * FROM \"t\" LIMIT 1000;"]
    );
    a.key(KeyEvent::new(KeyCode::Char('z'), M::CONTROL));
    assert_eq!(a.editor.lines(), ["SELECT unsaved"]);
}
#[tokio::test]
async fn finishing_a_query_keeps_focus_in_the_editor() {
    let mut a = sqlite_app("CREATE TABLE t(id INTEGER)").await;
    a.focus = Focus::Editor;
    a.editor = input("SELECT 1", false);
    a.key(KeyEvent::new(KeyCode::F(5), M::NONE));
    wait_for_work(&mut a).await;
    a.editor.move_cursor(CursorMove::End);
    a.key(KeyEvent::new(KeyCode::Char('2'), M::NONE));
    assert_eq!(a.focus, Focus::Editor);
    assert_eq!(a.tables.view, TableView::Records);
    assert_eq!(a.editor.lines(), ["SELECT 12"]);
}
#[tokio::test]
async fn a_failed_query_replaces_old_results_with_its_error() {
    let mut a = sqlite_app("CREATE TABLE t(id INTEGER)").await;
    a.editor = input("SELECT 'old' AS stale", false);
    a.run(true);
    wait_for_work(&mut a).await;
    a.editor = input("SELECT * FROM nope", false);
    a.run(true);
    wait_for_work(&mut a).await;
    assert!(a.results.result.rows.is_empty() && a.results.result.columns.is_empty());
    let text = screen(&mut a, 100, 40);
    assert!(text.contains("no such table: nope") && !text.contains("stale"));
    a.focus = Focus::Results;
    a.key(KeyEvent::new(KeyCode::Char('c'), M::CONTROL));
    assert!(a.clipboard.paste().unwrap().contains("no such table"));
    a.editor = input("SELECT 5", false);
    a.run(true);
    wait_for_work(&mut a).await;
    assert!(a.results.error.is_none());
    assert_eq!(a.results.result.rows[0][0], "5");
}
#[test]
fn every_help_line_can_be_reached() {
    for (width, height) in [(55, 26), (80, 30), (120, 50)] {
        let mut a = app();
        a.key(KeyEvent::new(KeyCode::F(1), M::NONE));
        let first = screen(&mut a, width, height);
        assert!(first.contains("Everywhere"));
        a.key(KeyEvent::new(KeyCode::End, M::NONE));
        let last = screen(&mut a, width, height);
        assert!(last.contains("Only saved in the system keyring"));
    }
}
async fn wait_for_work(a: &mut App) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while a.busy() {
            tokio::time::sleep(Duration::from_millis(5)).await;
            a.poll();
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn schema_tabs_mouse_clicks_and_editor_do_not_conflict() {
    let mut a = app();
    a.session = Some(Arc::new(Mutex::new(memory().await)));
    a.session
        .as_ref()
        .unwrap()
        .lock()
        .await
        .execute("CREATE TABLE test (id INTEGER PRIMARY KEY, name TEXT DEFAULT 'x')")
        .await
        .unwrap();
    a.connecting = false;
    a.tables = TableBrowser::new(vec![TableName {
        schema: String::new(),
        name: "test".into(),
    }]);
    let editor = a.editor.lines().to_vec();
    a.key(KeyEvent::new(KeyCode::F(6), M::NONE));
    wait_for_work(&mut a).await;
    assert_eq!(a.tables.view, TableView::Columns);
    assert_eq!(a.results.result.rows.len(), 2);
    assert_eq!(a.editor.lines(), editor);
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    terminal.draw(|f| a.draw(f)).unwrap();
    let tab = a.tables.tabs[4];
    a.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: tab.x,
        row: tab.y,
        modifiers: M::NONE,
    });
    wait_for_work(&mut a).await;
    assert_eq!(a.tables.view, TableView::Definition);
    assert!(
        a.results.result.rows[0][2]
            .as_str()
            .contains("CREATE TABLE")
    );
    a.focus = Focus::Results;
    a.results.col = 2;
    a.key(KeyEvent::new(KeyCode::Enter, M::NONE));
    assert!(matches!(&a.popup, Some(Popup::Value(v)) if v.text.contains("CREATE TABLE")));
    a.key(KeyEvent::new(KeyCode::Esc, M::NONE));
    assert!(a.popup.is_none());
    a.focus = Focus::Editor;
    a.key(KeyEvent::new(KeyCode::Char('2'), M::NONE));
    assert_eq!(a.tables.view, TableView::Definition);
    for _ in 0..12 {
        a.key(KeyEvent::new(KeyCode::Tab, M::NONE));
    }
}
#[test]
fn cancelled_redis_filter_does_not_apply_and_wheel_keeps_y() {
    let mut a = app();
    a.connecting = false;
    a.redis = Some(RedisPanel::default());
    redis(&mut a).filter.pattern = "users:*".into();
    a.key(KeyEvent::new(KeyCode::F(4), M::NONE));
    a.paste("other:*");
    a.key(KeyEvent::new(KeyCode::Esc, M::NONE));
    assert_eq!(redis(&mut a).filter.pattern, "users:*");
    a.panes[2] = Rect::new(10, 10, 30, 10);
    a.results.area = Rect::new(11, 11, 27, 7);
    a.results.result.columns = vec!["x".into(); 4];
    a.results.result.rows = vec![vec!["a value with 25 characters".into(); 4]; 100];
    a.results.y = 5;
    a.mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 15,
        row: 15,
        modifiers: M::SHIFT,
    });
    assert_eq!(a.results.y, 5);
    assert_eq!(a.results.x, 3);
    a.mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 15,
        row: 15,
        modifiers: M::SHIFT,
    });
    assert_eq!(a.results.x, 0);
    assert_eq!(a.results.y, 5);
}
#[tokio::test]
#[ignore = "requires DBRUST_TEST_REDIS_URL"]
async fn redis_app_connect_filter_inspect_and_history() {
    let url = std::env::var("DBRUST_TEST_REDIS_URL").unwrap();
    let path = std::env::temp_dir().join(format!("dbrust-redis-app-{}.json", std::process::id()));
    let mut a = App::new(History::load_from(path.clone()).unwrap(), None);
    a.form.set_mode(Mode::Url);
    a.paste(&url);
    a.connect().unwrap();
    wait_for_work(&mut a).await;
    assert!(a.redis.is_some(), "{}", a.status);
    assert_eq!(a.editor.lines()[0], "PING");
    a.editor = input("SET app:test:json '{\"x\":42}'", false);
    a.run(true);
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][1], "OK");
    redis(&mut a).filter.pattern = "app:test:*".into();
    a.refresh(false);
    wait_for_work(&mut a).await;
    for _ in 0..40 {
        if redis(&mut a).snapshot().complete {
            break;
        }
        a.refresh(false);
        wait_for_work(&mut a).await;
    }
    assert_eq!(redis(&mut a).snapshot().keys.len(), 1);
    a.preview();
    wait_for_work(&mut a).await;
    assert!(screen(&mut a, 120, 40).contains("string · TTL"));
    assert!(
        a.results
            .result
            .rows
            .iter()
            .any(|r| r[0].as_str().contains("42"))
    );
    let history = History::load_from(path.clone()).unwrap();
    assert_eq!(history.entries.len(), 1);
    a.session
        .as_ref()
        .unwrap()
        .lock()
        .await
        .execute("DEL app:test:json")
        .await
        .unwrap();
    std::fs::remove_file(path).unwrap();
}
#[test]
fn redis_advanced_filter_form_and_value_search() {
    fn find(a: &mut App, query: &str) {
        press(a, KeyCode::F(9));
        a.key(KeyEvent::new(KeyCode::Char('a'), M::CONTROL));
        press(a, KeyCode::Backspace);
        a.paste(query);
        press(a, KeyCode::Enter);
    }
    let mut a = app();
    a.connecting = false;
    a.redis = Some(RedisPanel::default());
    press(&mut a, KeyCode::F(4));
    a.key(KeyEvent::new(KeyCode::Char('a'), M::CONTROL));
    a.paste("users:*");
    press(&mut a, KeyCode::Tab);
    press(&mut a, KeyCode::Right); // string
    press(&mut a, KeyCode::Tab);
    press(&mut a, KeyCode::Right); // no expiry
    press(&mut a, KeyCode::Tab);
    a.paste("10");
    press(&mut a, KeyCode::Enter);
    assert!(a.popup.is_some());
    assert!(a.status.contains("TTL bounds"));
    press(&mut a, KeyCode::Backspace);
    press(&mut a, KeyCode::Backspace);
    press(&mut a, KeyCode::Enter);
    assert!(a.popup.is_none());
    let filter = &redis(&mut a).filter;
    assert_eq!(filter.pattern, "users:*");
    assert_eq!(filter.kind, "string");
    assert_eq!(
        filter.expiry,
        crate::redis_browser::ExpiryFilter::Persistent
    );
    a.results.result = QueryResult {
        columns: vec!["field".into(), "value".into()],
        rows: vec![
            vec!["name".into(), "Alice".into()],
            vec!["city".into(), "Berlin".into()],
        ],
        ..Default::default()
    };
    find(&mut a, "alice");
    assert_eq!(a.results.len(), 1);
    assert_eq!(a.results.selected().unwrap(), &Cell::from("name"));
    find(&mut a, "Berlin");
    assert_eq!(a.results.selected().unwrap(), &Cell::from("city"));
    find(&mut a, "");
    assert_eq!(a.results.len(), 2);
}
#[test]
fn redis_screen_tree_mouse_and_empty_states_render() {
    let mut a = app();
    a.connecting = false;
    a.focus = Focus::Browser;
    a.redis = Some(RedisPanel::new(BrowserSnapshot {
        keys: vec![crate::redis_browser::KeyMeta {
            label: "\"users:alice\"".into(),
            name: "users:alice".into(),
            kind: "hash".into(),
            ttl_ms: -1,
        }],
        total: Some(1),
        complete: true,
        ..Default::default()
    }));
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    terminal.draw(|f| a.draw(f)).unwrap();
    // The "F4 Filters" control sits below the three filter boxes.
    a.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 1,
        row: 3,
        modifiers: M::NONE,
    });
    assert!(matches!(a.popup, Some(Popup::Filters(_))));
    terminal.draw(|f| a.draw(f)).unwrap();
    a.key(KeyEvent::new(KeyCode::Esc, M::NONE));
    a.key(KeyEvent::new(KeyCode::F(6), M::NONE));
    assert!(redis(&mut a).tree);
    a.preview();
    assert_eq!(redis(&mut a).namespace, "users:");
    a.key(KeyEvent::new(KeyCode::Backspace, M::NONE));
    assert!(redis(&mut a).namespace.is_empty());
    for (w, h) in [(120, 40), (55, 26)] {
        terminal = Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| a.draw(f)).unwrap();
        press(&mut a, KeyCode::F(4));
        terminal.draw(|f| a.draw(f)).unwrap();
        press(&mut a, KeyCode::Esc);
        redis(&mut a).set_snapshot(BrowserSnapshot::default());
        terminal.draw(|f| a.draw(f)).unwrap();
    }
}
#[test]
fn ctrl_copy_paste_roundtrips_results_editor_and_filter_fields() {
    let mut a = app();
    a.connecting = false;
    a.focus = Focus::Results;
    a.results.result = QueryResult {
        columns: vec!["value".into()],
        rows: vec![vec!["hello 🌍\nline2".into()]],
        ..Default::default()
    };
    a.status = "Query completed.".into();
    a.key(KeyEvent::new(KeyCode::Char('c'), M::CONTROL));
    assert_eq!(a.status, "Query completed.");
    a.focus = Focus::Editor;
    a.editor = input("", false);
    a.key(KeyEvent::new(KeyCode::Char('v'), M::CONTROL));
    assert_eq!(a.editor.lines(), ["hello 🌍", "line2"]);
    a.redis = Some(RedisPanel::default());
    press(&mut a, KeyCode::F(4));
    a.key(KeyEvent::new(KeyCode::Char('a'), M::CONTROL));
    a.key(KeyEvent::new(KeyCode::Char('v'), M::CONTROL));
    assert_eq!(a.active_text().unwrap().lines()[0], "hello 🌍line2");
    a.popup = None;
    a.focus = Focus::Results;
    a.popup = Some(Popup::Value(Viewer::new("full detail".into())));
    a.key(KeyEvent::new(KeyCode::Char('c'), M::CONTROL));
    a.popup = None;
    a.focus = Focus::Editor;
    a.editor = input("", false);
    a.key(KeyEvent::new(KeyCode::Char('v'), M::CONTROL));
    assert_eq!(a.editor.lines()[0], "full detail");
}
#[test]
fn editor_selection_is_copied_and_paste_is_undoable() {
    let mut a = app();
    a.connecting = false;
    a.focus = Focus::Editor;
    a.editor = input("hello world", false);
    a.editor.move_cursor(CursorMove::Head);
    a.editor.start_selection();
    a.editor.move_cursor(CursorMove::Jump(0, 5));
    a.key(KeyEvent::new(KeyCode::Char('c'), M::CONTROL));
    assert_eq!(a.clipboard.paste().unwrap(), "hello");
    a.editor = input("", false);
    a.key(KeyEvent::new(KeyCode::Char('v'), M::CONTROL));
    assert_eq!(a.editor.lines()[0], "hello");
    a.key(KeyEvent::new(KeyCode::Char('z'), M::CONTROL));
    assert_eq!(a.editor.lines()[0], "");
}
#[tokio::test]
async fn sql_clipboard_copies_real_results_and_executes_pasted_query() {
    let mut a = app();
    a.connecting = false;
    a.session = Some(Arc::new(Mutex::new(memory().await)));
    a.editor = input("SELECT 'SELECT 42 AS answer;' AS query_text;", false);
    a.run(true);
    wait_for_work(&mut a).await;
    a.focus = Focus::Results;
    a.key(KeyEvent::new(KeyCode::Char('c'), M::CONTROL));
    assert_eq!(a.clipboard.paste().unwrap(), "SELECT 42 AS answer;");
    a.focus = Focus::Editor;
    a.key(KeyEvent::new(KeyCode::Char('a'), M::CONTROL));
    a.key(KeyEvent::new(KeyCode::Char('v'), M::CONTROL));
    assert_eq!(a.editor.lines()[0], "SELECT 42 AS answer;");
    a.run(true);
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][0], "42");
    a.focus = Focus::Browser;
    a.tables = TableBrowser::new(vec![TableName {
        schema: "public".into(),
        name: "users".into(),
    }]);
    a.key(KeyEvent::new(KeyCode::Char('c'), M::CONTROL));
    assert_eq!(a.clipboard.paste().unwrap(), "public.users");
}
#[tokio::test]
async fn switching_from_redis_to_sql_clears_inspector_but_preserves_clipboard() {
    let mut a = app();
    a.redis = Some(RedisPanel::default());
    a.active_object = "\"key\"".into();
    a.show_result(QueryResult {
        rows: [
            ["Key", "key"],
            ["Type", "string"],
            ["TTL", "60 s"],
            ["Length", "3"],
            ["Value", "old"],
        ]
        .map(|row| row.map(Into::into).to_vec())
        .to_vec(),
        ..Default::default()
    });
    assert_eq!(a.result_text().unwrap(), "old");
    a.clipboard.copy("SELECT 7;".into());
    a.tx.send(Message::Connected(
        Ok(Connected {
            session: memory().await,
            tables: vec![],
            columns: Columns::default(),
            snapshot: BrowserSnapshot::default(),
        }),
        SavedConnection::from_url("sqlite::memory:").unwrap(),
    ))
    .unwrap();
    a.poll();
    assert!(a.redis.is_none());
    assert_eq!(a.result_text(), None);
    assert_eq!(a.clipboard.paste().unwrap(), "SELECT 7;");
}
#[tokio::test]
async fn escape_cancels_a_query_and_keeps_the_rows_already_shown() {
    let mut a = sqlite_app("CREATE TABLE t(a)").await;
    a.editor = input(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT i FROM n",
        false,
    );
    press(&mut a, KeyCode::F(5));
    tokio::time::timeout(Duration::from_secs(5), async {
        while a.results.result.rows.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
            a.poll();
        }
    })
    .await
    .unwrap();
    assert!(a.busy());
    assert!(screen(&mut a, 120, 40).contains("Esc Stop"));
    // The editor stays usable, and Esc does not move the focus while cancelling.
    a.editor = input("SELECT 5", false);
    press(&mut a, KeyCode::Esc);
    assert_eq!(a.focus, Focus::Editor);
    wait_for_work(&mut a).await;
    assert!(
        a.status.starts_with("Cancelled. Showing the"),
        "{}",
        a.status
    );
    assert!(!a.results.result.rows.is_empty());
    assert!(a.results.result.truncated);
    press(&mut a, KeyCode::F(5));
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][0], "5");
}
#[tokio::test]
async fn an_open_transaction_is_always_visible() {
    let mut a = sqlite_app("CREATE TABLE t(a)").await;
    for (sql, visible) in [("BEGIN", true), ("SELECT 1", true), ("COMMIT", false)] {
        a.editor = input(sql, false);
        press(&mut a, KeyCode::F(5));
        wait_for_work(&mut a).await;
        for (w, h) in [(120, 40), (55, 26)] {
            let shown = screen(&mut a, w, h).contains("TRANSACTION OPEN");
            assert_eq!(shown, visible, "{sql} at {w}x{h}");
        }
    }
}
/// An app whose saved connections live in a new temporary folder.
fn app_with_history(name: &str) -> (App, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("dbrust-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let history = History::load_from(dir.join("connections.json")).unwrap();
    (App::new(history, Some(dir.join("data"))), dir)
}
fn alt(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), M::ALT)
}
async fn run_sql(a: &mut App, sql: &str) {
    a.editor = input(sql, false);
    press(a, KeyCode::F(5));
    wait_for_work(a).await;
}
#[test]
fn every_connection_screen_fits_the_smallest_terminal() {
    let mut a = app();
    let saved = SavedConnection {
        name: "live".into(),
        ..SavedConnection::from_url("postgres://u:p@db.example.com/app").unwrap()
    };
    a.history.entries.push(saved);
    for mode in [Mode::Url, Mode::Manual] {
        a.form.set_mode(mode);
        let shown = screen(&mut a, 55, 26);
        for text in [
            "Name (optional)",
            "[ ] Production",
            "[ ] Save password",
            "Connect  ↵",
        ] {
            assert!(shown.contains(text), "{mode:?} is missing {text}:\n{shown}");
        }
    }
    a.form.set_mode(Mode::History);
    press(&mut a, KeyCode::Char('e'));
    let shown = screen(&mut a, 55, 26);
    for text in ["db.example.com/app", "live", "[ ] Production", "Save  ↵"] {
        assert!(shown.contains(text), "edit is missing {text}:\n{shown}");
    }
}
#[tokio::test]
async fn production_connections_stay_read_only_until_writes_are_allowed() {
    let (mut a, dir) = app_with_history("production");
    let url = format!("sqlite://{}?mode=rwc", dir.join("live.db").display());
    let mut setup = Session::connect(&url, false).await.unwrap();
    setup.execute("CREATE TABLE t(a)").await.unwrap();

    a.paste(&url);
    press(&mut a, KeyCode::Tab);
    a.paste("live");
    press(&mut a, KeyCode::Tab);
    press(&mut a, KeyCode::Char(' ')); // Production
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert!(!a.connecting, "{}", a.status);
    assert!(screen(&mut a, 120, 40).contains("PRODUCTION · READ ONLY"));
    assert!(screen(&mut a, 55, 26).contains("READ ONLY"));

    run_sql(&mut a, "INSERT INTO t VALUES (1)").await;
    assert!(a.status.contains("Alt+W allows writes"), "{}", a.status);
    a.key(alt('w'));
    assert!(screen(&mut a, 55, 26).contains("change data on live"));
    press(&mut a, KeyCode::Esc);
    run_sql(&mut a, "INSERT INTO t VALUES (1)").await;
    assert!(a.results.error.is_some());

    a.key(alt('w'));
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert!(screen(&mut a, 120, 40).contains("WRITES ALLOWED"));
    run_sql(&mut a, "INSERT INTO t VALUES (1)").await;
    assert_eq!(a.results.error, None);
    a.key(alt('w'));
    wait_for_work(&mut a).await;
    run_sql(&mut a, "INSERT INTO t VALUES (1)").await;
    assert!(a.results.error.is_some());

    // Opening the same server by its plain URL or by its name keeps the protection.
    for target in [url.as_str(), "live"] {
        let history = History::load_from(dir.join("connections.json")).unwrap();
        let mut b = App::new(history, Some(dir.join("data")));
        b.open(target);
        wait_for_work(&mut b).await;
        assert!(b.state.read_only, "{target}: {}", b.status);
        assert_eq!(b.connection.label(), "live");
    }
    let mut b = app();
    b.open("unknown");
    assert!(b.connecting && b.status.contains("No saved connection"));
    std::fs::remove_dir_all(dir).unwrap();
}
#[tokio::test]
async fn saved_connections_can_be_edited_and_deleted() {
    let (mut a, dir) = app_with_history("edit");
    let mut old = SavedConnection::from_url("postgres://u:p@old.example.com/app").unwrap();
    old.options.save_password = true;
    a.keyring.store(&old, "secret").await.unwrap();
    let Keyring::Memory(passwords) = a.keyring.clone() else {
        unreachable!()
    };
    a.history.remember(old).unwrap();
    a.form = ConnectionForm::new(true);

    press(&mut a, KeyCode::Char('e'));
    a.paste("renamed");
    press(&mut a, KeyCode::BackTab);
    a.key(KeyEvent::new(KeyCode::Char('a'), M::CONTROL));
    a.paste("postgres://u:typed@new.example.com/app");
    press(&mut a, KeyCode::Enter);
    let saved = &a.history.entries[0];
    assert_eq!(saved.label(), "renamed");
    assert_eq!(saved.url, "postgres://u@new.example.com/app");
    assert!(saved.needs_password && saved.options.save_password);
    // The password belonged to the old address.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(passwords.lock().unwrap().is_empty());

    press(&mut a, KeyCode::Delete);
    assert!(screen(&mut a, 55, 26).contains("Delete this connection?"));
    press(&mut a, KeyCode::Esc);
    assert_eq!(a.history.entries.len(), 1);
    press(&mut a, KeyCode::Delete);
    press(&mut a, KeyCode::Enter);
    assert!(a.history.entries.is_empty());
    let file = std::fs::read_to_string(dir.join("connections.json")).unwrap();
    assert_eq!(file, "[]");
    std::fs::remove_dir_all(dir).unwrap();
}
#[tokio::test]
#[ignore = "requires a running PostgreSQL server that checks passwords"]
async fn postgres_password_is_saved_only_when_asked_and_after_it_works() {
    let url = std::env::var("DBRUST_TEST_POSTGRES_URL").expect("Set DBRUST_TEST_POSTGRES_URL");
    let password = url::Url::parse(&url)
        .unwrap()
        .password()
        .unwrap()
        .to_owned();
    let (mut a, dir) = app_with_history("password");
    let Keyring::Memory(passwords) = a.keyring.clone() else {
        unreachable!()
    };
    let saved = SavedConnection::from_url(&url).unwrap();
    a.history.remember(saved.clone()).unwrap();
    a.form = ConnectionForm::new(true);

    // Without opting in, the password is asked for and not kept.
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.form.mode, Mode::Password);
    a.paste(&password);
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert!(!a.connecting, "{}", a.status);
    assert!(passwords.lock().unwrap().is_empty());

    // A wrong password is never saved.
    for (typed, works) in [("wrong", false), (password.as_str(), true)] {
        a.connecting = true;
        a.form.ask_password(&a.history);
        a.paste(typed);
        press(&mut a, KeyCode::Tab);
        press(&mut a, KeyCode::Char(' ')); // Save password
        press(&mut a, KeyCode::Enter);
        wait_for_work(&mut a).await;
        assert_eq!(a.connecting, !works, "{}", a.status);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(passwords.lock().unwrap().is_empty(), !works);
    }
    let file = std::fs::read_to_string(dir.join("connections.json")).unwrap();
    assert!(!file.contains(&password));

    // Now it connects without asking, until the saved password stops working.
    a.form = ConnectionForm::new(true);
    a.connecting = true;
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert!(!a.connecting, "{}", a.status);
    let outdated = saved.with_password("outdated").unwrap();
    a.keyring.store(&saved, &outdated).await.unwrap();
    a.form = ConnectionForm::new(true);
    a.connecting = true;
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert_eq!(a.form.mode, Mode::Password);
    assert!(a.status.contains("not accepted"), "{}", a.status);
    std::fs::remove_dir_all(dir).unwrap();
}
fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), M::CONTROL)
}
fn jump(a: &mut App, row: u16, column: u16) {
    a.editor.cancel_selection();
    a.editor.move_cursor(CursorMove::Jump(row, column));
}
#[tokio::test]
async fn runs_the_statement_at_the_cursor_the_selection_or_everything() {
    let mut a = sqlite_app("CREATE TABLE t(a)").await;
    a.editor = TextArea::from([
        "INSERT INTO t VALUES ('é');",
        "SELECT 'one'; SELECT 'two';",
        "",
        "-- the last one",
        "SELECT count(*) FROM t",
    ]);
    // Only the statement at the cursor runs, so nothing is inserted.
    jump(&mut a, 3, 5);
    press(&mut a, KeyCode::F(5));
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][0], "0");
    assert!(a.status.starts_with("Line 5 · 1 rows"), "{}", a.status);
    jump(&mut a, 1, 20);
    a.key(KeyEvent::new(KeyCode::Enter, M::CONTROL));
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][0], "two");

    // A selection may cover several statements, or part of one.
    jump(&mut a, 0, 27);
    a.editor.start_selection();
    a.editor.move_cursor(CursorMove::Jump(1, 12));
    press(&mut a, KeyCode::F(5));
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][0], "one");

    a.key(KeyEvent::new(KeyCode::F(5), M::SHIFT));
    wait_for_work(&mut a).await;
    assert!(
        a.status.starts_with("3 results · 1 affected"),
        "{}",
        a.status
    );
    assert_eq!(a.results.result.rows[0][0], "1");
    assert!(screen(&mut a, 120, 40).contains(" 2 SELECT 'two' "));

    // Tabs switch with the keyboard and the mouse.
    a.focus = Focus::Results;
    press(&mut a, KeyCode::Char('['));
    assert_eq!(a.results.result.rows[0][0], "two");
    press(&mut a, KeyCode::Char(']'));
    press(&mut a, KeyCode::Char(']'));
    assert_eq!(a.results.result.rows[0][0], "one");
    let shown = screen(&mut a, 120, 40);
    let (y, line) = shown
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains(" 3 SELECT count"))
        .unwrap();
    let before = &line[..line.find(" 3 SELECT count").unwrap()];
    a.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: before.chars().count() as u16 + 2,
        row: y as u16,
        modifiers: M::NONE,
    });
    assert_eq!(a.results.result.rows[0][0], "1");
    assert!(screen(&mut a, 55, 26).contains(" 3 SELECT count"));
}
#[tokio::test]
async fn a_failing_statement_keeps_earlier_results_in_their_tabs() {
    let mut a = sqlite_app("CREATE TABLE t(a)").await;
    a.editor = input("SELECT 1; SELECT nope; SELECT 3", false);
    a.key(KeyEvent::new(KeyCode::F(5), M::SHIFT));
    wait_for_work(&mut a).await;
    let error = a.results.error.clone().unwrap();
    assert!(error.contains("no such column: nope"), "{error}");
    assert!(
        error.contains("Statement 2 of 3 failed. Earlier"),
        "{error}"
    );
    a.focus = Focus::Results;
    press(&mut a, KeyCode::Enter);
    assert!(matches!(&a.popup, Some(Popup::Value(v)) if v.text == error));
    press(&mut a, KeyCode::Esc);
    press(&mut a, KeyCode::Char('['));
    assert_eq!(a.results.result.rows[0][0], "1");
}
#[tokio::test]
async fn slash_searches_tables_and_filters_loaded_rows() {
    let setup = "CREATE TABLE orders(id); CREATE TABLE users(id); CREATE TABLE old_users(id);
                 INSERT INTO users VALUES ('ann'), ('bob'), ('Anna')";
    let mut a = sqlite_app(setup).await;
    a.focus = Focus::Browser;
    press(&mut a, KeyCode::Char('/'));
    a.paste("USERS");
    let shown = screen(&mut a, 120, 40);
    assert!(shown.contains("/USERS") && !shown.contains("orders"));
    press(&mut a, KeyCode::Down);
    assert_eq!(a.tables.selected().unwrap().name, "users");
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert_eq!(a.active_object, "users");
    assert_eq!(a.focus, Focus::Results);
    // The search is over, but its table stays selected.
    assert!(screen(&mut a, 120, 40).contains("orders"));
    assert_eq!(a.tables.selected().unwrap().name, "users");

    run_sql(&mut a, "SELECT id FROM users").await;
    press(&mut a, KeyCode::Char('/'));
    a.paste("ann");
    press(&mut a, KeyCode::Enter);
    assert!(screen(&mut a, 120, 40).contains("“ann” in 2 of 3 loaded rows"));
    press(&mut a, KeyCode::Down);
    assert_eq!(a.results.selected_text().unwrap(), "Anna");
    press(&mut a, KeyCode::Down);
    assert_eq!(a.results.row, 1);
    press(&mut a, KeyCode::Esc);
    assert_eq!(a.results.len(), 3);
    assert_eq!(a.focus, Focus::Results);
}
#[test]
fn finding_text_in_the_editor_moves_through_every_match() {
    let mut a = app();
    a.connecting = false;
    a.editor = TextArea::from(["select a.b", "from a*b", "where A.B > 1"]);
    jump(&mut a, 0, 0);
    a.key(ctrl('f'));
    a.paste("a.b");
    assert_eq!(a.editor.cursor(), (0, 7));
    press(&mut a, KeyCode::Enter);
    // The dot is not a wildcard, and case does not matter.
    assert_eq!(a.editor.cursor(), (2, 6));
    press(&mut a, KeyCode::Up);
    assert_eq!(a.editor.cursor(), (0, 7));
    assert!(screen(&mut a, 55, 26).contains("Find: a.b"));
    press(&mut a, KeyCode::Esc);
    press(&mut a, KeyCode::Char('X'));
    assert_eq!(a.editor.lines()[0], "select Xa.b");
}
#[tokio::test]
async fn the_action_list_finds_and_runs_actions() {
    let mut a = sqlite_app("CREATE TABLE t(a)").await;
    a.editor = input("SELECT 1; SELECT 2", false);
    a.key(ctrl('p'));
    for (w, h) in [(120, 40), (55, 26)] {
        assert!(screen(&mut a, w, h).contains("Run everything in the editor"));
    }
    assert!(!screen(&mut a, 120, 40).contains("Filter keys"));
    for c in "every run".chars() {
        press(&mut a, KeyCode::Char(c));
    }
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert!(a.popup.is_none());
    assert_eq!(a.results.tab_count(), 2);
    a.key(ctrl('p'));
    a.paste("nothing matches this");
    press(&mut a, KeyCode::Enter);
    assert!(a.popup.is_some());
    press(&mut a, KeyCode::Esc);
    assert!(a.popup.is_none());
}
#[test]
fn long_lists_move_by_page_and_keep_the_selection_visible() {
    let mut a = app();
    a.connecting = false;
    a.focus = Focus::Browser;
    let table = |i| TableName {
        schema: String::new(),
        name: format!("table_{i:03}"),
    };
    a.tables = TableBrowser::new((0..200).map(table).collect());
    screen(&mut a, 120, 40);
    for (key, selected) in [
        (KeyCode::PageDown, "table_033"),
        (KeyCode::End, "table_199"),
        (KeyCode::PageUp, "table_166"),
        (KeyCode::Home, "table_000"),
    ] {
        press(&mut a, key);
        assert_eq!(a.tables.selected().unwrap().name, selected);
        assert!(screen(&mut a, 120, 40).contains(selected));
    }
}
#[tokio::test]
async fn table_rows_sort_filter_and_page_on_the_server() {
    let mut a = sqlite_app(
        "CREATE TABLE people(id INTEGER PRIMARY KEY, name TEXT, city TEXT);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1500)
         INSERT INTO people SELECT i, 'p' || i, CASE i % 3 WHEN 0 THEN 'Oslo' WHEN 1 THEN 'Rome' END FROM n",
    )
    .await;
    a.focus = Focus::Browser;
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert_eq!(a.results.len(), 1000);
    assert!(
        a.status.starts_with("Rows 1–1000 · N next page"),
        "{}",
        a.status
    );
    press(&mut a, KeyCode::Char('n'));
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][0], "1001");
    assert!(
        a.status.starts_with("Rows 1001–1500 · P previous"),
        "{}",
        a.status
    );
    press(&mut a, KeyCode::Char('n'));
    assert!(!a.busy() && a.status.contains("last page"));

    // Sorting covers rows that were not loaded, and keeps the column selected.
    press(&mut a, KeyCode::Char('s'));
    wait_for_work(&mut a).await;
    press(&mut a, KeyCode::Char('s'));
    wait_for_work(&mut a).await;
    assert_eq!(a.results.result.rows[0][0], "1500");
    assert!(screen(&mut a, 120, 40).contains("id ↓"));
    press(&mut a, KeyCode::Right);
    press(&mut a, KeyCode::Right);
    press(&mut a, KeyCode::Char('='));
    wait_for_work(&mut a).await;
    assert_eq!((a.results.len(), a.results.col), (500, 2));
    assert!(screen(&mut a, 120, 40).contains("WHERE \"city\" = 'Oslo'"));

    // The editor gets the same query, and nothing was changed there before.
    assert_eq!(a.editor.lines().len(), 1);
    a.focus = Focus::Browser;
    press(&mut a, KeyCode::Char('e'));
    let query = a.editor.lines().last().unwrap();
    assert!(
        query.contains("WHERE (\"city\" = 'Oslo') ORDER BY \"id\" DESC"),
        "{query}"
    );

    // A wrong condition shows the server's error and can be corrected.
    a.focus = Focus::Results;
    press(&mut a, KeyCode::Char('/'));
    a.paste(" AND nope = 1");
    assert!(!a.busy());
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert!(a.results.error.as_ref().unwrap().contains("nope"));
    press(&mut a, KeyCode::Char('/'));
    a.key(ctrl('a'));
    a.paste("id > 1490; DELETE FROM people");
    press(&mut a, KeyCode::Enter);
    assert!(!a.busy() && a.status.contains("one condition"));
    a.key(ctrl('a'));
    a.paste("city IS NULL");
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert_eq!(a.results.len(), 500);
    press(&mut a, KeyCode::Esc);
    wait_for_work(&mut a).await;
    assert_eq!(a.results.len(), 1000);

    // Results of typed SQL only sort what was loaded.
    a.focus = Focus::Editor;
    run_sql(&mut a, "SELECT 2 AS n UNION ALL SELECT 10 ORDER BY 1").await;
    a.focus = Focus::Results;
    press(&mut a, KeyCode::Char('s'));
    press(&mut a, KeyCode::Char('s'));
    assert_eq!(a.results.selected_text().unwrap(), "10");
    assert!(a.status.contains("loaded rows only"));
    press(&mut a, KeyCode::Char('n'));
    assert!(a.status.contains("Only table rows"));
}
#[tokio::test]
async fn the_row_view_shows_every_value_and_formats_json() {
    let mut a = sqlite_app("CREATE TABLE t(a)").await;
    run_sql(
        &mut a,
        r#"SELECT 1 AS id, '{"b":[1,2],"a":null}' AS payload, NULL AS gone UNION ALL SELECT 2, 'plain', 'x'"#,
    )
    .await;
    a.focus = Focus::Results;
    press(&mut a, KeyCode::Char(' '));
    let shown = screen(&mut a, 55, 26);
    for text in ["id       1", "    \"b\": [", "gone     NULL"] {
        assert!(shown.contains(text), "missing {text}:\n{shown}");
    }
    press(&mut a, KeyCode::Right);
    assert!(screen(&mut a, 55, 26).contains("payload  plain"));
    a.key(ctrl('c'));
    assert_eq!(
        a.clipboard.paste().unwrap(),
        "id       2\npayload  plain\ngone     x"
    );
    press(&mut a, KeyCode::Right);
    press(&mut a, KeyCode::Char(' '));
    assert!(a.popup.is_none());
    assert_eq!(a.results.row, 1);
}
/// Connects to a database file in `dir`, using the options that `a` has saved for it.
async fn open_file(a: &mut App, dir: &std::path::Path, name: &str) {
    let url = format!("sqlite://{}?mode=rwc", dir.join(name).display());
    a.open(&url);
    wait_for_work(a).await;
    assert!(!a.connecting, "{}", a.status);
}
fn editor_text(a: &App) -> String {
    a.editor.lines().join("\n")
}
fn type_sql(a: &mut App, sql: &str) {
    a.focus = Focus::Editor;
    a.key(ctrl('a'));
    a.paste(sql);
}
#[tokio::test]
async fn editor_text_and_past_queries_survive_a_restart() {
    let (mut a, dir) = app_with_history("restart");
    open_file(&mut a, &dir, "one.db").await;
    assert_eq!(editor_text(&a), "SELECT 1 AS hello;");
    type_sql(&mut a, "SELECT 'é'\n  AS first;\nSELECT nope");
    press(&mut a, KeyCode::F(5));
    wait_for_work(&mut a).await;
    a.key(ctrl('a'));
    press(&mut a, KeyCode::Up);
    a.key(KeyEvent::new(KeyCode::F(5), M::SHIFT));
    wait_for_work(&mut a).await;
    // Typing is saved without running anything.
    a.paste("-- later\n");
    let text = editor_text(&a);
    assert!(a.save_at.is_some());
    a.save_at = Some(Instant::now());
    a.poll();
    assert!(a.save_at.is_none());

    // Another connection has its own text, and coming back restores the first.
    open_file(&mut a, &dir, "two.db").await;
    assert_eq!(editor_text(&a), "SELECT 1 AS hello;");
    open_file(&mut a, &dir, "one.db").await;
    assert_eq!(editor_text(&a), text);

    let history = History::load_from(dir.join("connections.json")).unwrap();
    let mut a = App::new(history, Some(dir.join("data")));
    open_file(&mut a, &dir, "one.db").await;
    assert_eq!(editor_text(&a), text);
    a.key(ctrl('r'));
    for (width, height) in [(55, 26), (120, 40)] {
        let shown = screen(&mut a, width, height);
        for part in ["Past queries", "failed · ", "SELECT nope", "Tab pin"] {
            assert!(shown.contains(part), "missing {part}:\n{shown}");
        }
    }
    // Pinning keeps the same query selected while it moves to the top.
    a.paste("select");
    press(&mut a, KeyCode::Down);
    let Some(Popup::PastQueries(picker, entries)) = &a.popup else {
        panic!("closed");
    };
    let Picked::Item(i) = picker.current() else {
        panic!("nothing selected");
    };
    let chosen = entries[i].text.clone();
    press(&mut a, KeyCode::Tab);
    assert!(screen(&mut a, 120, 40).contains("★ SELECT"));
    press(&mut a, KeyCode::Enter);
    assert!(a.popup.is_none());
    assert_eq!(editor_text(&a), format!("{text}\n\n{chosen}"));
    a.key(ctrl('z'));
    assert_eq!(editor_text(&a), text);

    // Removing leaves the others.
    let count = a.storage.history().unwrap().len();
    a.key(ctrl('r'));
    press(&mut a, KeyCode::Delete);
    let left = a.storage.history().unwrap();
    assert_eq!(left.len(), count - 1);
    assert!(!left.iter().any(|e| e.text == chosen));
    std::fs::remove_dir_all(dir).unwrap();
}
#[tokio::test]
async fn statements_with_passwords_are_not_recorded() {
    let (mut a, dir) = app_with_history("secret");
    open_file(&mut a, &dir, "one.db").await;
    for sql in ["ALTER ROLE x PASSWORD 'hunter2'", "SELECT 2"] {
        type_sql(&mut a, sql);
        press(&mut a, KeyCode::F(5));
        wait_for_work(&mut a).await;
    }
    let texts: Vec<_> = a.storage.history().unwrap();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].text, "SELECT 2");
    std::fs::remove_dir_all(dir).unwrap();
}
#[tokio::test]
async fn text_is_never_lost_when_it_cannot_be_saved() {
    let (mut a, dir) = app_with_history("unsaved");
    // With the history off, nothing reaches the disk, but the text stays while dbrust runs.
    let url = format!("sqlite://{}?mode=rwc", dir.join("one.db").display());
    let mut saved = SavedConnection::from_url(&url).unwrap();
    saved.options.keep_history = false;
    a.history.remember(saved).unwrap();
    open_file(&mut a, &dir, "one.db").await;
    type_sql(&mut a, "SELECT 'private'");
    press(&mut a, KeyCode::F(5));
    wait_for_work(&mut a).await;
    assert!(!dir.join("data").exists());
    a.key(ctrl('r'));
    assert!(a.popup.is_none() && a.status.contains("does not keep"));
    // The same goes for a folder that cannot be written.
    open_file(&mut a, &dir, "two.db").await;
    assert_eq!(editor_text(&a), "SELECT 1 AS hello;");
    std::fs::write(dir.join("data"), "in the way").unwrap();
    type_sql(&mut a, "SELECT 'two'");
    assert!(!a.save_editor());
    assert!(a.status.contains("Could not save your SQL"), "{}", a.status);
    open_file(&mut a, &dir, "one.db").await;
    assert_eq!(editor_text(&a), "SELECT 'private'");
    open_file(&mut a, &dir, "two.db").await;
    assert_eq!(editor_text(&a), "SELECT 'two'");
    assert!(a.status.contains("not being saved"), "{}", a.status);
    std::fs::remove_dir_all(dir).unwrap();
}
#[tokio::test]
async fn saved_sql_follows_a_connection_to_its_new_url() {
    let (mut a, dir) = app_with_history("moved");
    open_file(&mut a, &dir, "one.db").await;
    type_sql(&mut a, "SELECT 'before'");
    a.save_editor();
    let moved = format!("sqlite://{}?mode=rwc", dir.join("two.db").display());
    let saved = SavedConnection::from_url(&moved).unwrap();
    a.form_action(FormAction::Save(0, saved));
    type_sql(&mut a, "SELECT 'after'");
    assert!(a.save_editor());
    open_file(&mut a, &dir, "two.db").await;
    assert_eq!(editor_text(&a), "SELECT 'after'");
    assert_eq!(std::fs::read_dir(dir.join("data")).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}
fn type_text(a: &mut App, text: &str) {
    for c in text.chars() {
        press(a, KeyCode::Char(c));
    }
}
#[tokio::test]
async fn suggestions_open_while_typing_and_only_tab_accepts() {
    let mut a = sqlite_app(
        "CREATE TABLE customers(id INTEGER, full_name TEXT, \"group\" TEXT);
         CREATE VIEW broken AS SELECT * FROM customers; CREATE TABLE other(z);
         CREATE VIEW gone AS SELECT * FROM other; DROP TABLE other;",
    )
    .await;
    a.focus = Focus::Editor;
    a.editor = editor("");
    type_text(&mut a, "SELECT c");
    assert!(a.completion.is_none());
    a.editor = editor("");
    type_text(&mut a, "select * from cu");
    for (width, height) in [(55, 26), (120, 40)] {
        let shown = screen(&mut a, width, height);
        assert!(shown.contains("› customers"), "{shown}");
        assert!(shown.contains("Tab accept · Esc close"), "{shown}");
    }
    press(&mut a, KeyCode::Tab);
    assert_eq!(editor_text(&a), "select * from customers");
    assert_eq!(a.focus, Focus::Editor);
    assert!(a.completion.is_none());

    // The alias offers columns, and a reserved name is quoted.
    type_text(&mut a, " c where c.");
    assert!(screen(&mut a, 120, 40).contains("full_name"));
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Tab);
    assert!(editor_text(&a).ends_with("c.\"group\""));

    // Enter adds a line, Esc closes, and Tab then moves on as usual.
    type_text(&mut a, " an");
    assert!(a.completion.is_some());
    press(&mut a, KeyCode::Enter);
    assert!(a.completion.is_none());
    assert!(editor_text(&a).ends_with(" an\n"));
    type_text(&mut a, "or");
    press(&mut a, KeyCode::Esc);
    assert!(a.completion.is_none() && a.focus == Focus::Editor);
    press(&mut a, KeyCode::Tab);
    assert_eq!(a.focus, Focus::Results);

    // Ctrl+Space opens it without typing, and a click accepts.
    a.focus = Focus::Editor;
    a.editor = editor("SELECT  FROM customers");
    a.editor.move_cursor(CursorMove::Jump(0, 7));
    a.key(ctrl(' '));
    assert_eq!(editor_text(&a), "SELECT  FROM customers");
    let shown = screen(&mut a, 120, 40);
    let row = shown.lines().position(|l| l.contains("full_name")).unwrap();
    let column = shown.lines().nth(row).unwrap().find("full_name").unwrap();
    let column = shown.lines().nth(row).unwrap()[..column].chars().count();
    a.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: column as u16,
        row: row as u16,
        modifiers: M::NONE,
    });
    assert_eq!(editor_text(&a), "SELECT full_name FROM customers");
}
#[tokio::test]
async fn sql_is_colored_without_hiding_the_cursor() {
    let mut a = sqlite_app("CREATE TABLE t(a)").await;
    a.focus = Focus::Editor;
    a.editor = editor("SELECT t.order, 'é\n\tx' , 42 -- note");
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    terminal.draw(|f| a.draw(f)).unwrap();
    let area = a.panes[1];
    let buffer = terminal.backend().buffer();
    let color = |x: u16, y: u16| {
        let cell = &buffer[(area.x + 1 + x, area.y + 1 + y)];
        (cell.symbol().to_owned(), cell.fg)
    };
    let plain = color(7, 0);
    assert_eq!(plain, ("t".into(), Color::Reset));
    let keyword = color(0, 0).1;
    assert_ne!(keyword, Color::Reset);
    assert_eq!(color(5, 0), ("T".into(), keyword));
    // A column after a dot is not a keyword.
    assert_eq!(color(9, 0), ("o".into(), Color::Reset));
    let string = color(16, 0).1;
    assert_eq!(color(17, 0), ("é".into(), string));
    // The tab moves the rest of the line to its fourth column.
    assert_eq!(color(4, 1), ("x".into(), string));
    assert_eq!(color(6, 1), (" ".into(), Color::Reset));
    assert_eq!(color(9, 1).0, "4");
    assert!(![Color::Reset, string, keyword].contains(&color(9, 1).1));
    assert_eq!(color(12, 1), ("-".into(), ui::MUTED));
    let cursor = &buffer[(area.x + 1 + 19, area.y + 2)];
    assert!(cursor.modifier.contains(Modifier::REVERSED));
}
/// Chooses the entry of the copy menu that contains every word.
fn choose_copy(a: &mut App, words: &str) {
    a.focus = Focus::Results;
    press(a, KeyCode::Char('c'));
    assert!(matches!(a.popup, Some(Popup::Copy(..))), "{}", a.status);
    a.paste(words);
    press(a, KeyCode::Enter);
}
#[tokio::test]
async fn rows_are_copied_as_they_are_shown() {
    let mut a = sqlite_app(
        "CREATE TABLE \"my list\"(id INTEGER PRIMARY KEY, note TEXT);
         INSERT INTO \"my list\" VALUES (1, 'b'), (2, NULL), (3, 'it''s')",
    )
    .await;
    a.focus = Focus::Results;
    press(&mut a, KeyCode::Char('c'));
    assert!(a.popup.is_none() && a.status.contains("no rows"));
    a.focus = Focus::Browser;
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    a.focus = Focus::Results;
    press(&mut a, KeyCode::Char('c'));
    for (width, height) in [(55, 26), (120, 40)] {
        let shown = screen(&mut a, width, height);
        for part in [
            "Copy this row as CSV",
            "Copy 3 rows as INSERT",
            "whole table",
        ] {
            assert!(shown.contains(part), "missing {part}:\n{shown}");
        }
    }
    press(&mut a, KeyCode::Esc);
    choose_copy(&mut a, "3 rows insert");
    assert_eq!(
        a.clipboard.paste().unwrap(),
        "INSERT INTO \"my list\" (\"id\", \"note\") VALUES\n(1, 'b'),\n(2, NULL),\n(3, 'it''s');\n"
    );
    assert_eq!(a.status, "Copied 3 rows as INSERT.");
    press(&mut a, KeyCode::Down);
    choose_copy(&mut a, "this row json");
    assert_eq!(a.clipboard.paste().unwrap(), "{\"id\":2,\"note\":null}");

    // Local sorting and filtering apply, and the status says what is missing.
    run_sql(&mut a, "SELECT id, note FROM \"my list\"").await;
    a.focus = Focus::Results;
    press(&mut a, KeyCode::Char('s'));
    press(&mut a, KeyCode::Char('s'));
    a.results.set_filter("t");
    choose_copy(&mut a, "copy 1 row csv");
    assert_eq!(a.clipboard.paste().unwrap(), "id,note\n3,it's\n");
    assert_eq!(a.status, "Copied 1 row as CSV (filtered).");
    choose_copy(&mut a, "this row insert");
    assert!(a.status.contains("Replace table_name"));
}
#[tokio::test]
async fn exports_ask_before_replacing_and_cover_the_whole_table() {
    let dir = std::env::temp_dir().join(format!("dbrust-export-app-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = sqlite_app(
        "CREATE TABLE people(id INTEGER PRIMARY KEY);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 12000)
         INSERT INTO people SELECT i FROM n",
    )
    .await;
    a.focus = Focus::Browser;
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    let path = dir.join("people.csv");
    let lines = || std::fs::read_to_string(&path).unwrap().lines().count();
    let name = |a: &mut App, path: &std::path::Path| {
        a.key(ctrl('a'));
        a.paste(&path.display().to_string());
    };
    choose_copy(&mut a, "whole table");
    assert!(screen(&mut a, 55, 26).contains("people.csv"));
    name(&mut a, &dir.join("people.txt"));
    press(&mut a, KeyCode::Enter);
    assert!(a.status.contains(".csv or .json") && a.popup.is_some());
    for (width, height) in [(55, 26), (120, 40)] {
        assert!(screen(&mut a, width, height).contains("End the file name"));
    }
    name(&mut a, &path);
    press(&mut a, KeyCode::Enter);
    wait_for_work(&mut a).await;
    assert_eq!(lines(), 12_001);
    assert!(
        a.status.starts_with("Exported 12000 rows to "),
        "{}",
        a.status
    );
    // The page on screen did not change.
    assert_eq!(a.results.len(), 1000);

    // Only the loaded rows this time. Saying no returns to the name.
    choose_copy(&mut a, "export 1000");
    name(&mut a, &path);
    press(&mut a, KeyCode::Enter);
    assert!(screen(&mut a, 55, 26).contains("Replace the file?"));
    press(&mut a, KeyCode::Esc);
    assert!(matches!(a.popup, Some(Popup::Export(_))));
    assert_eq!(lines(), 12_001);
    press(&mut a, KeyCode::Enter);
    press(&mut a, KeyCode::Enter);
    assert!(a.popup.is_none(), "{}", a.status);
    assert_eq!(lines(), 1001);
    assert!(a.status.contains("1000 rows (this page)"), "{}", a.status);

    // A folder that does not exist keeps the form open.
    choose_copy(&mut a, "export 1000");
    name(&mut a, &dir.join("missing/people.json"));
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.popup, Some(Popup::Export(_))));
    assert!(a.status.contains("Cannot write"), "{}", a.status);
    press(&mut a, KeyCode::Esc);

    // Cancelling leaves the earlier file and no other.
    if let Some(open) = &mut a.open_table {
        let slow = "id IN (WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT i FROM n)";
        open.page.condition = slow.into();
    }
    choose_copy(&mut a, "whole table");
    name(&mut a, &dir.join("slow.csv"));
    press(&mut a, KeyCode::Enter);
    assert!(a.busy());
    tokio::time::sleep(Duration::from_millis(50)).await;
    press(&mut a, KeyCode::Esc);
    wait_for_work(&mut a).await;
    assert_eq!(a.status, "Cancelled. No file was written.");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    assert_eq!(a.results.len(), 1000);
    std::fs::remove_dir_all(dir).unwrap();
}
