//! The result grid: rows, the selected cell, scrolling, and query errors.

use super::ui::{ACCENT, ERROR, MUTED, muted, selected};
use crate::db::{Cell, Event, QueryResult};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{prelude::*, widgets::*};
use std::cmp::Ordering;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Columns grow to fit their content up to this width, and further if there is room to spare.
const MAX_WIDTH: usize = 40;
/// How much of a value is measured.
const MEASURED: usize = 200;
/// A wide last column scrolls sideways instead of being cut off.
const WIDE: usize = 1024;

#[derive(Default)]
pub struct Grid {
    /// The tab label.
    pub name: String,
    pub result: QueryResult,
    /// Shows only loaded rows that contain this text.
    filter: String,
    /// The column to sort loaded rows by, and whether the order is descending.
    sort: Option<(usize, bool)>,
    /// Indexes of the shown rows while a filter or sorting is set.
    order: Vec<usize>,
    /// The width each column needs, for the first `measured` rows.
    needed: Vec<usize>,
    measured: usize,
    /// Why the last query failed. Shown in place of its results.
    pub error: Option<String>,
    pub row: usize,
    pub col: usize,
    pub x: usize,
    pub y: usize,
    /// Lets the last column use the remaining width, for Redis values.
    pub wide_last_column: bool,
    pub area: Rect,
    pub vbar: Rect,
    pub hbar: Rect,
}
impl Grid {
    pub fn new(name: &str, wide_last_column: bool) -> Self {
        Self {
            name: name.into(),
            wide_last_column,
            ..Default::default()
        }
    }
    pub fn show(&mut self, result: QueryResult) {
        self.result = result;
        self.error = None;
        self.filter.clear();
        self.sort = None;
        self.measured = 0;
        self.needed.clear();
        self.home();
    }
    pub fn fail(&mut self, error: String) {
        self.show(QueryResult::default());
        self.error = Some(error);
    }
    /// Adds rows that arrived for the shown result.
    pub fn apply(&mut self, event: Event) {
        self.result.apply(event);
        self.arrange();
    }
    pub fn filter(&self) -> &str {
        &self.filter
    }
    pub fn set_filter(&mut self, text: &str) {
        if text != self.filter {
            self.filter = text.into();
            self.arrange();
            self.row = 0;
            self.y = 0;
        }
    }
    /// Sorts the loaded rows by the selected column: ascending, descending, then not at all.
    pub fn cycle_sort(&mut self) {
        self.sort = match self.sort {
            Some((column, false)) if column == self.col => Some((column, true)),
            Some((column, true)) if column == self.col => None,
            _ => Some((self.col, false)),
        };
        self.arrange();
        self.row = 0;
        self.y = 0;
    }
    pub fn is_sorted(&self) -> bool {
        self.sort.is_some()
    }
    /// Works out which rows to show, and in which order.
    fn arrange(&mut self) {
        self.order.clear();
        if self.filter.is_empty() && self.sort.is_none() {
            return;
        }
        let text = self.filter.to_lowercase();
        let rows = &self.result.rows;
        self.order.extend((0..rows.len()).filter(|i| {
            text.is_empty()
                || rows[*i]
                    .iter()
                    .any(|cell| cell.as_str().to_lowercase().contains(&text))
        }));
        if let Some((column, descending)) = self.sort {
            self.order.sort_by(|a, b| {
                let (Some(a), Some(b)) = (rows[*a].get(column), rows[*b].get(column)) else {
                    return Ordering::Equal;
                };
                let order = a.compare(b);
                // NULL stays at the end in both directions.
                if descending && !a.is_null() && !b.is_null() {
                    order.reverse()
                } else {
                    order
                }
            });
        }
    }
    fn is_arranged(&self) -> bool {
        !self.filter.is_empty() || self.sort.is_some()
    }
    /// Says that the filter only covers the rows that were loaded.
    pub fn filter_note(&self) -> Option<String> {
        (!self.filter.is_empty()).then(|| {
            format!(
                "“{}” in {} of {} loaded rows",
                self.filter,
                self.len(),
                self.result.rows.len()
            )
        })
    }
    /// The number of rows shown.
    pub fn len(&self) -> usize {
        if self.is_arranged() {
            self.order.len()
        } else {
            self.result.rows.len()
        }
    }
    /// The shown row at `i`.
    pub fn row(&self, i: usize) -> Option<&Vec<Cell>> {
        let i = if self.is_arranged() {
            *self.order.get(i)?
        } else {
            i
        };
        self.result.rows.get(i)
    }
    fn home(&mut self) {
        self.row = 0;
        self.col = 0;
        self.x = 0;
        self.y = 0;
    }
    pub fn selected(&self) -> Option<&Cell> {
        self.row(self.row)?.get(self.col)
    }
    pub fn selected_text(&self) -> Option<String> {
        self.error
            .clone()
            .or_else(|| self.selected().map(Cell::to_string))
    }
    fn max_y(&self) -> usize {
        self.len()
            .saturating_sub(self.area.height.saturating_sub(1) as usize)
    }
    fn max_x(&self) -> usize {
        self.widths()
            .iter()
            .sum::<usize>()
            .saturating_sub(self.area.width as usize)
    }
    /// Measures rows that arrived since the last call.
    fn measure(&mut self) {
        let columns = &self.result.columns;
        if self.needed.len() != columns.len() || self.measured > self.result.rows.len() {
            self.measured = 0;
            // Two more columns leave room for the sort arrow.
            let names = columns.iter();
            self.needed = names
                .map(|c| text_width(&c.name, MEASURED) + 2 + 2)
                .collect();
        }
        for row in &self.result.rows[self.measured..] {
            let last = row.len().saturating_sub(1);
            for (i, (needed, cell)) in self.needed.iter_mut().zip(row).enumerate() {
                let limit = if self.wide_last_column && i == last {
                    WIDE
                } else {
                    MEASURED
                };
                // One column separates values and one holds the border.
                *needed = (*needed).max(text_width(cell.as_str(), limit) + 2);
            }
        }
        self.measured = self.result.rows.len();
    }
    fn widths(&self) -> Vec<usize> {
        let mut widths: Vec<usize> = self.needed.iter().map(|w| *w.min(&MAX_WIDTH)).collect();
        if self.wide_last_column
            && let (Some(width), Some(needed)) = (widths.last_mut(), self.needed.last())
        {
            *width = *needed;
        }
        let mut spare = (self.area.width as usize).saturating_sub(widths.iter().sum());
        for (width, needed) in widths.iter_mut().zip(&self.needed) {
            let more = spare.min(needed - *width);
            *width += more;
            spare -= more;
        }
        widths
    }
    fn reveal(&mut self) {
        let height = self.area.height.saturating_sub(1).max(1) as usize;
        if self.row < self.y {
            self.y = self.row;
        }
        if self.row >= self.y + height {
            self.y = self.row + 1 - height;
        }
        self.measure();
        let widths = self.widths();
        let left: usize = widths.iter().take(self.col).sum();
        let right = left + widths.get(self.col).copied().unwrap_or(0);
        let width = self.area.width.max(1) as usize;
        if right > self.x + width {
            self.x = right.saturating_sub(width);
        }
        // The start of a value matters more than its end.
        self.x = self.x.min(left).min(self.max_x());
        self.y = self.y.min(self.max_y());
    }
    /// Selects another row, for the row view.
    pub fn step_row(&mut self, forward: bool) {
        self.row = if forward {
            (self.row + 1).min(self.len().saturating_sub(1))
        } else {
            self.row.saturating_sub(1)
        };
        self.reveal();
    }
    /// Selects a column that may still be out of view.
    pub fn select_column(&mut self, column: usize) {
        self.col = column.min(self.result.columns.len().saturating_sub(1));
        self.reveal();
    }
    pub fn scroll(&mut self, dy: i16, dx: i16) {
        self.measure();
        self.y = self.y.saturating_add_signed(dy as isize).min(self.max_y());
        self.x = self.x.saturating_add_signed(dx as isize).min(self.max_x());
    }
    pub fn key(&mut self, key: KeyEvent) {
        let last_row = self.len().saturating_sub(1);
        match key.code {
            KeyCode::Up => self.row = self.row.saturating_sub(1),
            KeyCode::Down => self.row = (self.row + 1).min(last_row),
            KeyCode::Left => self.col = self.col.saturating_sub(1),
            KeyCode::Right => {
                self.col = (self.col + 1).min(self.result.columns.len().saturating_sub(1))
            }
            KeyCode::PageDown => return self.scroll(self.area.height as i16, 0),
            KeyCode::PageUp => return self.scroll(-(self.area.height as i16), 0),
            KeyCode::Home => return self.home(),
            KeyCode::End => self.row = last_row,
            _ => return,
        }
        self.reveal();
    }
    /// Jumps when the point is on a scrollbar.
    pub fn drag_scrollbar(&mut self, point: Position) -> bool {
        if self.vbar.contains(point) {
            self.y = (point.y - self.vbar.y) as usize * self.max_y()
                / self.vbar.height.saturating_sub(1).max(1) as usize;
        } else if self.hbar.contains(point) {
            self.x = (point.x - self.hbar.x) as usize * self.max_x()
                / self.hbar.width.saturating_sub(1).max(1) as usize;
        } else {
            return false;
        }
        true
    }
    /// Selects the clicked cell. Returns whether the header was clicked instead.
    pub fn click(&mut self, point: Position) -> bool {
        if !self.area.contains(point) || self.result.columns.is_empty() {
            return false;
        }
        let mut x = self.x + (point.x - self.area.x) as usize;
        let widths = self.widths();
        let clicked = widths.iter().position(|width| {
            let inside = x < *width;
            x = x.saturating_sub(*width);
            inside
        });
        let Some(column) = clicked else {
            return false;
        };
        self.col = column;
        if point.y == self.area.y {
            return true;
        }
        self.row =
            (self.y + (point.y - self.area.y - 1) as usize).min(self.len().saturating_sub(1));
        false
    }
    /// Names the selected cell. NULL is spelled out so it cannot be read as the text "NULL".
    pub fn title(&self) -> Option<String> {
        let value = self.selected()?;
        let kind = match self.result.columns.get(self.col) {
            Some(column) if !column.type_name.is_empty() => format!(" {}", column.type_name),
            _ => String::new(),
        };
        let (row, col) = (self.row + 1, self.col + 1);
        Some(if value.is_null() {
            format!(" Cell [{row}, {col}]{kind} is NULL ")
        } else {
            let value = value.as_str().replace('\n', " ↵ ");
            format!(" Cell [{row}, {col}]{kind}: {value} ")
        })
    }
    /// Draws the rows and scrollbars, or `hint` before the first query. `sorted` names a column
    /// that the server sorted by.
    pub fn draw(
        &mut self,
        frame: &mut Frame,
        inner: Rect,
        hint: &str,
        sorted: Option<&(String, bool)>,
    ) {
        self.measure();
        self.area = Rect::new(
            inner.x,
            inner.y,
            inner.width.saturating_sub(1),
            inner.height.saturating_sub(1),
        );
        self.vbar = Rect::new(
            inner.right().saturating_sub(1),
            inner.y,
            1,
            self.area.height,
        );
        self.hbar = Rect::new(
            inner.x,
            inner.bottom().saturating_sub(1),
            self.area.width,
            1,
        );
        self.y = self.y.min(self.max_y());
        self.x = self.x.min(self.max_x());
        if let Some(error) = &self.error {
            frame.render_widget(
                Paragraph::new(
                    vec![Line::from("Query failed").style(Style::default().fg(ERROR).bold())]
                        .into_iter()
                        .chain(error.lines().map(Line::from))
                        .chain([
                            Line::default(),
                            Line::from("Enter opens the full message. Ctrl+C copies it.")
                                .style(muted()),
                        ])
                        .collect::<Vec<_>>(),
                )
                .wrap(Wrap { trim: false }),
                self.area,
            );
        } else if self.result.columns.is_empty() {
            frame.render_widget(Paragraph::new(hint), self.area);
        } else {
            frame.render_widget(
                Paragraph::new(self.lines(sorted))
                    .scroll((0, self.x.min(u16::MAX as usize) as u16)),
                self.area,
            );
        }
        for (orientation, area, max, position) in [
            (
                ScrollbarOrientation::VerticalRight,
                self.vbar,
                self.max_y(),
                self.y,
            ),
            (
                ScrollbarOrientation::HorizontalBottom,
                self.hbar,
                self.max_x(),
                self.x,
            ),
        ] {
            let mut state = ScrollbarState::new(max + 1)
                .position(position)
                .viewport_content_length(1);
            frame.render_stateful_widget(
                Scrollbar::new(orientation)
                    .begin_symbol(None)
                    .end_symbol(None),
                area,
                &mut state,
            );
        }
    }
    fn lines(&self, sorted: Option<&(String, bool)>) -> Vec<Line<'static>> {
        let widths = self.widths();
        let arrow = |i: usize, name: &str| {
            let descending = match (self.sort, sorted) {
                (Some((column, descending)), _) => (column == i).then_some(descending),
                (None, Some((column, descending))) => (column == name).then_some(*descending),
                (None, None) => None,
            };
            match descending {
                Some(true) => " ↓",
                Some(false) => " ↑",
                None => "",
            }
        };
        let header = self.result.columns.iter().enumerate().map(|(i, column)| {
            let color = if i == self.col { ACCENT } else { MUTED };
            let arrow = arrow(i, &column.name);
            // Keep the arrow when the name is cut off.
            let room = widths[i].saturating_sub(2 + arrow.width());
            let mut name = clip(&column.name, room);
            name.push_str(arrow);
            Span::styled(
                cell_text(&name, widths[i]),
                Style::default().fg(color).bold(),
            )
        });
        let height = self.area.height.saturating_sub(1) as usize;
        let rows = (self.y..self.len().min(self.y + height))
            .filter_map(|i| Some((i, self.row(i)?)))
            .map(|(row, cells)| {
                let cells = cells.iter().enumerate();
                Line::from_iter(cells.map(|(col, cell)| {
                    Span::styled(
                        cell_text(cell.as_str(), widths[col]),
                        self.cell_style(row, col, cell),
                    )
                }))
            });
        std::iter::once(Line::from_iter(header))
            .chain(rows)
            .collect()
    }
    fn cell_style(&self, row: usize, col: usize, cell: &Cell) -> Style {
        let is_selected = row == self.row && col == self.col;
        let style = if is_selected {
            selected()
        } else if cell.is_null() {
            muted()
        } else {
            Style::default()
        };
        if cell.is_null() {
            style.italic()
        } else if row == self.row && !is_selected {
            style.bold()
        } else {
            style
        }
    }
}
/// The display width of the first `limit` characters. Control characters show as spaces.
fn text_width(value: &str, limit: usize) -> usize {
    let chars = value.chars().take(limit);
    chars.map(|c| c.width().unwrap_or(1)).sum()
}
/// Cuts a value to `width` display columns on one line.
fn clip(value: &str, width: usize) -> String {
    let mut used = 0;
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= width
        })
        .collect()
}
/// Fits a value into a cell of `width` display columns, including its separator.
fn cell_text(value: &str, width: usize) -> String {
    let width = width.max(2);
    let mut out = clip(value, width - 2);
    out.push_str(&" ".repeat(width - 1 - out.width()));
    out.push('│');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_cells_have_fixed_display_width() {
        assert_eq!(cell_text("hello 世界 🌍", 25).width(), 25);
        assert_eq!(cell_text("hello 世界 🌍", 9).width(), 9);
        assert_eq!(cell_text("a\nb\t", 25).width(), 25);
    }
    fn grid(rows: &[[Cell; 2]]) -> Grid {
        let mut grid = Grid::default();
        grid.show(QueryResult {
            columns: vec!["id".into(), "note".into()],
            rows: rows.iter().map(|row| row.to_vec()).collect(),
            ..Default::default()
        });
        grid.area = Rect::new(0, 0, 60, 10);
        grid.measure();
        grid
    }
    fn number(text: &str) -> Cell {
        Cell::Number(text.into())
    }
    #[test]
    fn columns_fit_their_content_and_use_spare_room() {
        let mut grid = grid(&[[number("1"), "x".repeat(300).as_str().into()]]);
        assert_eq!(grid.widths(), [6, 54]);
        grid.area.width = 20;
        assert_eq!(grid.widths(), [6, MAX_WIDTH]);
        grid.result.rows.push(vec![number("1234567"), Cell::Null]);
        grid.measure();
        assert_eq!(grid.widths(), [9, MAX_WIDTH]);
        // Clicks find the column under the pointer after scrolling sideways.
        grid.x = 5;
        assert!(!grid.click(Position::new(3, 1)));
        assert_eq!(grid.col, 0);
        assert!(grid.click(Position::new(4, 0)));
        assert_eq!(grid.col, 1);
    }
    #[test]
    fn loaded_rows_sort_by_value_with_null_last() {
        let mut grid = grid(&[
            [number("10"), "b".into()],
            [number("9"), "B".into()],
            [Cell::Null, "a".into()],
            [number("-1.5"), "c".into()],
            [number("9007199254740993"), "d".into()],
            [number("9007199254740992"), "e".into()],
        ]);
        let shown = |grid: &Grid, column: usize| -> String {
            let rows = (0..grid.len()).map(|i| grid.row(i).unwrap()[column].to_string());
            rows.collect::<Vec<_>>().join(" ")
        };
        grid.cycle_sort();
        assert_eq!(
            shown(&grid, 0),
            "-1.5 9 10 9007199254740992 9007199254740993 NULL"
        );
        grid.cycle_sort();
        assert_eq!(
            shown(&grid, 0),
            "9007199254740993 9007199254740992 10 9 -1.5 NULL"
        );
        // Sorting and filtering combine, and new rows join in.
        grid.set_filter("9");
        grid.apply(Event::Rows(vec![vec![number("99"), "z".into()]]));
        assert_eq!(shown(&grid, 1), "d e z B");
        grid.set_filter("");
        grid.cycle_sort();
        assert_eq!(shown(&grid, 1), "b B a c d e z");
    }
}
