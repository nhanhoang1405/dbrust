//! The SQL table list and the tabs that choose what to show about a table.

use super::ui::{ScrollList, muted, panel, selected};
use crate::{db::TableName, schema::TableView};
use ratatui::{prelude::*, widgets::*};

#[derive(Default)]
pub struct TableBrowser {
    pub tables: Vec<TableName>,
    /// Indexes into `tables` that match the search.
    visible: Vec<usize>,
    search: String,
    pub list: ScrollList,
    pub view: TableView,
    pub tabs: Vec<Rect>,
}
impl TableBrowser {
    pub fn new(tables: Vec<TableName>) -> Self {
        let mut browser = Self::default();
        browser.set_tables(tables);
        browser
    }
    pub fn set_tables(&mut self, tables: Vec<TableName>) {
        let selected = self.selected().cloned();
        self.tables = tables;
        self.show_matches(selected);
    }
    /// Lists only the tables whose name contains `text`.
    pub fn set_search(&mut self, text: &str) {
        let selected = self.selected().cloned();
        self.search = text.to_lowercase();
        self.show_matches(selected);
    }
    fn show_matches(&mut self, selected: Option<TableName>) {
        let tables = self.tables.iter().enumerate();
        self.visible = tables
            .filter(|(_, t)| t.label().to_lowercase().contains(&self.search))
            .map(|(i, _)| i)
            .collect();
        self.list.selected = selected
            .and_then(|table| {
                self.visible
                    .iter()
                    .position(|i| self.tables[*i].label() == table.label())
            })
            .unwrap_or(0);
    }
    pub fn len(&self) -> usize {
        self.visible.len()
    }
    pub fn selected(&self) -> Option<&TableName> {
        self.tables.get(*self.visible.get(self.list.selected)?)
    }
    pub fn labels(&self) -> Vec<String> {
        self.visible
            .iter()
            .map(|i| self.tables[*i].label())
            .collect()
    }
    /// The view `step` tabs after the current one, wrapping around.
    pub fn view_after(&self, step: usize) -> TableView {
        let views = TableView::ALL;
        let i = views.iter().position(|v| *v == self.view).unwrap_or(0);
        views[(i + step) % views.len()]
    }
    pub fn view_at(&self, point: Position) -> Option<TableView> {
        let i = self.tabs.iter().position(|r| r.contains(point))?;
        TableView::ALL.get(i).copied()
    }
    pub fn draw(&mut self, frame: &mut Frame, area: Rect, focused: bool) {
        let items = self
            .visible
            .iter()
            .map(|i| Line::from(self.tables[*i].label()));
        let block = panel(" Tables · / search ", focused);
        self.list.draw(frame, area, block, items);
    }
    /// Draws the view tabs and returns the area below them.
    pub fn draw_tabs(&mut self, frame: &mut Frame, area: Rect) -> Rect {
        let [tabs, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
        self.tabs = Layout::horizontal([Constraint::Ratio(1, 5); 5])
            .split(tabs)
            .to_vec();
        for (i, label) in ["1 Rows", "2 Cols", "3 Idx", "4 FKs", "5 DDL"]
            .into_iter()
            .enumerate()
        {
            let style = if TableView::ALL[i] == self.view {
                selected()
            } else {
                muted()
            };
            frame.render_widget(Paragraph::new(label).style(style), self.tabs[i]);
        }
        rest
    }
}
