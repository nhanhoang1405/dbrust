//! The result grid: rows, the selected cell, scrolling, and query errors.

use super::ui::{ACCENT, ERROR, MUTED, muted, selected};
use crate::db::{Cell, QueryResult};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{prelude::*, widgets::*};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const CELL_WIDTH: usize = 25;

#[derive(Default)]
pub struct Grid {
    pub result: QueryResult,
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
    pub fn show(&mut self, result: QueryResult) {
        self.result = result;
        self.error = None;
        self.home();
    }
    pub fn fail(&mut self, error: String) {
        self.show(QueryResult::default());
        self.error = Some(error);
    }
    pub fn clear(&mut self) {
        self.show(QueryResult::default());
    }
    fn home(&mut self) {
        self.row = 0;
        self.col = 0;
        self.x = 0;
        self.y = 0;
    }
    pub fn selected(&self) -> Option<&Cell> {
        self.result.rows.get(self.row)?.get(self.col)
    }
    pub fn selected_text(&self) -> Option<String> {
        self.error
            .clone()
            .or_else(|| self.selected().map(Cell::to_string))
    }
    fn max_y(&self) -> usize {
        self.result
            .rows
            .len()
            .saturating_sub(self.area.height.saturating_sub(1) as usize)
    }
    fn max_x(&self) -> usize {
        self.widths()
            .iter()
            .sum::<usize>()
            .saturating_sub(self.area.width as usize)
    }
    fn widths(&self) -> Vec<usize> {
        let mut widths = vec![CELL_WIDTH; self.result.columns.len()];
        if self.wide_last_column
            && let Some(last) = widths.last_mut()
        {
            let i = self.result.columns.len() - 1;
            let content = self
                .result
                .rows
                .iter()
                .filter_map(|r| r.get(i))
                .map(|v| v.as_str().width() + 2)
                .max()
                .unwrap_or(CELL_WIDTH)
                .min(1024);
            *last = content
                .max((self.area.width as usize).saturating_sub(i * CELL_WIDTH))
                .max(CELL_WIDTH);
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
        let width = self.area.width.max(1) as usize;
        if self.col * CELL_WIDTH < self.x {
            self.x = self.col * CELL_WIDTH;
        }
        if (self.col + 1) * CELL_WIDTH > self.x + width {
            self.x = ((self.col + 1) * CELL_WIDTH).saturating_sub(width);
        }
        self.x = self.x.min(self.max_x());
        self.y = self.y.min(self.max_y());
    }
    pub fn scroll(&mut self, dy: i16, dx: i16) {
        self.y = self.y.saturating_add_signed(dy as isize).min(self.max_y());
        self.x = self.x.saturating_add_signed(dx as isize).min(self.max_x());
    }
    pub fn key(&mut self, key: KeyEvent) {
        let last_row = self.result.rows.len().saturating_sub(1);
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
    pub fn click(&mut self, point: Position) {
        if self.area.contains(point) && point.y > self.area.y {
            self.row = (self.y + (point.y - self.area.y - 1) as usize)
                .min(self.result.rows.len().saturating_sub(1));
            self.col = ((self.x + (point.x - self.area.x) as usize) / CELL_WIDTH)
                .min(self.result.columns.len().saturating_sub(1));
        }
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
    /// Draws the rows and scrollbars, or `hint` before the first query.
    pub fn draw(&mut self, frame: &mut Frame, inner: Rect, hint: &str) {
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
                Paragraph::new(vec![
                    Line::from("Query failed").style(Style::default().fg(ERROR).bold()),
                    Line::default(),
                    Line::from(error.as_str()),
                    Line::default(),
                    Line::from("Enter opens the full message. Ctrl+C copies it.").style(muted()),
                ])
                .wrap(Wrap { trim: false }),
                self.area,
            );
        } else if self.result.columns.is_empty() {
            frame.render_widget(Paragraph::new(hint), self.area);
        } else {
            frame.render_widget(
                Paragraph::new(self.lines()).scroll((0, self.x.min(u16::MAX as usize) as u16)),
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
    fn lines(&self) -> Vec<Line<'static>> {
        let widths = self.widths();
        let header = self.result.columns.iter().enumerate().map(|(i, column)| {
            let color = if i == self.col { ACCENT } else { MUTED };
            Span::styled(
                cell_text(&column.name, widths[i]),
                Style::default().fg(color).bold(),
            )
        });
        let rows = self
            .result
            .rows
            .iter()
            .enumerate()
            .skip(self.y)
            .take(self.area.height.saturating_sub(1) as usize)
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
/// Fits a value into a cell of `width` display columns, including its separator.
fn cell_text(value: &str, width: usize) -> String {
    let width = width.max(2);
    let mut out = String::new();
    let mut used = 0;
    for c in value.chars() {
        let c = if c.is_control() { ' ' } else { c };
        let w = c.width().unwrap_or(0);
        if used + w > width - 2 {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push_str(&" ".repeat(width - 1 - used));
    out.push('│');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_cells_have_fixed_display_width() {
        assert_eq!(cell_text("hello 世界 🌍", CELL_WIDTH).width(), CELL_WIDTH);
        assert_eq!(cell_text("a\nb\t", CELL_WIDTH).width(), CELL_WIDTH);
    }
}
