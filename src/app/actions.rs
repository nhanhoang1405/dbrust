//! Everything the workspace can do, with its shortcut. The action list shows this table.

use super::picker::{Item, Picker};
use crate::schema::TableView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Run,
    RunAll,
    Connections,
    Refresh,
    ToggleWrites,
    Search,
    FindInEditor,
    PastQueries,
    EditPreview,
    View(TableView),
    NextView,
    PreviousView,
    CopyRows,
    ShowRow,
    SortColumn,
    MatchCell,
    NextPage,
    PreviousPage,
    NextResult,
    PreviousResult,
    FilterKeys,
    ClearKeyFilters,
    Rescan,
    KeyTree,
    SortKeys,
    ReverseKeys,
    FilterValue,
    Help,
    Quit,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    Both,
    Sql,
    Redis,
}
const ACTIONS: &[(Action, &str, &str, For)] = &[
    (
        Action::Run,
        "Run the selection or the statement at the cursor",
        "F5",
        For::Both,
    ),
    (
        Action::RunAll,
        "Run everything in the editor",
        "Shift+F5",
        For::Both,
    ),
    (Action::CopyRows, "Copy or export rows", "C", For::Both),
    (
        Action::ShowRow,
        "Show the whole selected row",
        "Space",
        For::Both,
    ),
    (
        Action::SortColumn,
        "Sort results by the selected column",
        "S",
        For::Both,
    ),
    (
        Action::MatchCell,
        "Keep rows with the selected value",
        "=",
        For::Both,
    ),
    (Action::NextPage, "Next page of the table", "N", For::Sql),
    (
        Action::PreviousPage,
        "Previous page of the table",
        "P",
        For::Sql,
    ),
    (Action::Search, "Search the focused panel", "/", For::Both),
    (
        Action::FindInEditor,
        "Find in the editor",
        "Ctrl+F",
        For::Both,
    ),
    (
        Action::PastQueries,
        "Search past queries",
        "Ctrl+R",
        For::Both,
    ),
    (
        Action::EditPreview,
        "Add the table's query to the editor",
        "E",
        For::Sql,
    ),
    (
        Action::View(TableView::Records),
        "Show table rows",
        "Alt+1",
        For::Sql,
    ),
    (
        Action::View(TableView::Columns),
        "Show table columns",
        "Alt+2",
        For::Sql,
    ),
    (
        Action::View(TableView::Indexes),
        "Show table indexes",
        "Alt+3",
        For::Sql,
    ),
    (
        Action::View(TableView::ForeignKeys),
        "Show table foreign keys",
        "Alt+4",
        For::Sql,
    ),
    (
        Action::View(TableView::Definition),
        "Show table definition",
        "Alt+5",
        For::Sql,
    ),
    (Action::NextResult, "Next result", "]", For::Sql),
    (Action::PreviousResult, "Previous result", "[", For::Sql),
    (
        Action::FilterKeys,
        "Filter keys on the server",
        "F4",
        For::Redis,
    ),
    (
        Action::ClearKeyFilters,
        "Clear the key filters",
        "",
        For::Redis,
    ),
    (
        Action::Rescan,
        "Start a new key scan",
        "Shift+F3",
        For::Redis,
    ),
    (
        Action::KeyTree,
        "Switch between key list and tree",
        "F6",
        For::Redis,
    ),
    (Action::SortKeys, "Change the key sorting", "F7", For::Redis),
    (
        Action::ReverseKeys,
        "Reverse the key order",
        "F8",
        For::Redis,
    ),
    (
        Action::FilterValue,
        "Filter the loaded values",
        "F9",
        For::Redis,
    ),
    (
        Action::Refresh,
        "Refresh tables, or scan more keys",
        "F3",
        For::Both,
    ),
    (Action::Connections, "Connections", "F2", For::Both),
    (
        Action::ToggleWrites,
        "Allow or block writes on a production connection",
        "Alt+W",
        For::Both,
    ),
    (Action::Help, "Help", "F1", For::Both),
    (Action::Quit, "Quit", "Ctrl+Q", For::Both),
];

/// The searchable list and the action behind each of its items.
pub fn list(redis: bool) -> (Picker, Vec<Action>) {
    let hidden = if redis { For::Sql } else { For::Redis };
    let shown = || ACTIONS.iter().filter(move |a| a.3 != hidden);
    let items = shown()
        .map(|(_, label, keys, _)| Item {
            label: (*label).into(),
            detail: (*keys).into(),
            body: String::new(),
        })
        .collect();
    let actions = shown().map(|a| a.0).collect();
    (
        Picker::new("Actions", " ↑↓ select · Enter run · Esc close ", items),
        actions,
    )
}
