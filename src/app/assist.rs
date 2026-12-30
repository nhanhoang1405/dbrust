//! Help while typing SQL: colors and the suggestion list.

use super::ui::{MUTED, ScrollList, clip, muted, panel};
use crate::{
    complete::{Suggestion, Suggestions},
    sql::{Dialect, Kind, is_keyword, tokens},
};
use crossterm::event::KeyCode;
use ratatui::{prelude::*, widgets::*};
use ratatui_textarea::TextArea;
use std::ops::Range;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const KEYWORD: Color = Color::Rgb(120, 170, 255);
const STRING: Color = Color::Rgb(230, 190, 120);
const NUMBER: Color = Color::Rgb(215, 145, 215);
const VISIBLE: usize = 8;

/// Remembers the colors of the text, because drawing happens far more often than typing.
#[derive(Default)]
pub struct Highlighter {
    lines: Vec<String>,
    dialect: Option<Dialect>,
    /// Colored bytes of every line, in order.
    spans: Vec<Vec<(Range<usize>, Color)>>,
}
impl Highlighter {
    fn update(&mut self, lines: &[String], dialect: Dialect) {
        if self.dialect == Some(dialect) && self.lines == lines {
            return;
        }
        self.dialect = Some(dialect);
        self.lines = lines.to_vec();
        self.spans = vec![vec![]; lines.len()];
        let text = lines.join("\n");
        let (mut line, mut start) = (0, 0);
        let mut after_dot = false;
        for token in tokens(&text, dialect) {
            let word = &text[token.range.clone()];
            let color = match token.kind {
                // `t.order` is a column.
                Kind::Word if !after_dot && is_keyword(word) => Some(KEYWORD),
                Kind::String => Some(STRING),
                Kind::Number => Some(NUMBER),
                Kind::Comment => Some(MUTED),
                _ => None,
            };
            after_dot = word == ".";
            let Some(color) = color else {
                continue;
            };
            let mut at = token.range.start;
            loop {
                while at > start + lines[line].len() {
                    start += lines[line].len() + 1;
                    line += 1;
                }
                let end = token.range.end.min(start + lines[line].len());
                if at < end {
                    self.spans[line].push((at - start..end - start, color));
                }
                if token.range.end <= end + 1 {
                    break;
                }
                at = end + 1;
            }
        }
    }
    /// Colors text that is already drawn in `inner`, and leaves the cursor and selection alone.
    pub fn paint(&mut self, frame: &mut Frame, inner: Rect, text: &TextArea, dialect: Dialect) {
        self.update(text.lines(), dialect);
        let (top, left) = text.scroll_offset();
        let (left, right) = (left as usize, left as usize + inner.width as usize);
        let tab = (text.tab_length() as usize).max(1);
        let lines = self.lines.iter().zip(&self.spans).skip(top as usize);
        for (y, (line, spans)) in (inner.y..inner.bottom()).zip(lines) {
            let mut spans = spans.iter().peekable();
            let mut x = 0;
            for (i, c) in line.char_indices() {
                if x >= right || spans.peek().is_none() {
                    break;
                }
                while spans.next_if(|(range, _)| range.end <= i).is_some() {}
                if x >= left
                    && let Some((range, color)) = spans.peek()
                    && range.contains(&i)
                    && let Some(cell) = frame
                        .buffer_mut()
                        .cell_mut((inner.x + (x - left) as u16, y))
                    && cell.bg == Color::Reset
                    && !cell.modifier.contains(Modifier::REVERSED)
                {
                    cell.set_fg(*color);
                }
                x += match c {
                    '\t' => tab - x % tab,
                    c => c.width().unwrap_or(0),
                };
            }
        }
    }
}

/// The open suggestion list.
pub struct Completion {
    pub found: Suggestions,
    /// Opened with Ctrl+Space, so it stays open below two letters.
    pub forced: bool,
    list: ScrollList,
    area: Rect,
}
impl Completion {
    pub fn new(found: Suggestions, forced: bool) -> Self {
        Self {
            found,
            forced,
            list: ScrollList::default(),
            area: Rect::default(),
        }
    }
    pub fn selected(&self) -> Option<&Suggestion> {
        self.found.items.get(self.list.selected)
    }
    /// Moves the selection. Returns whether the key does that.
    pub fn key(&mut self, code: KeyCode) -> bool {
        matches!(
            code,
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
        ) && self.list.key(code, self.found.items.len())
    }
    /// Selects the clicked suggestion. Returns whether there was one.
    pub fn click(&mut self, point: Position) -> bool {
        let inside = self.area.inner(Margin::new(1, 1)).contains(point);
        if inside {
            self.list.click(point.y, self.found.items.len());
        }
        inside
    }
    /// Draws the list below the cursor, or above it when there is no room.
    pub fn draw(&mut self, frame: &mut Frame, cursor: Position, bounds: Rect) {
        let items = &self.found.items;
        let widest = |part: fn(&Suggestion) -> &str| {
            let widths = items.iter().map(|item| part(item).width());
            widths.max().unwrap_or(0)
        };
        let width = widest(|i| &i.text) + widest(|i| &i.detail) + 6;
        let width = (width.clamp(26, 60) as u16).min(bounds.width);
        let height = items.len().min(VISIBLE) as u16 + 2;
        let below = bounds.bottom().saturating_sub(cursor.y + 1);
        let y = if height <= below {
            cursor.y + 1
        } else {
            cursor.y.saturating_sub(height).max(bounds.y)
        };
        let x = cursor.x.min(bounds.right().saturating_sub(width));
        self.area = Rect::new(x, y, width, height).intersection(bounds);
        frame.render_widget(Clear, self.area);
        let room = width.saturating_sub(4) as usize;
        let items = items.iter().map(|item| {
            let detail = clip(&item.detail, room / 2);
            let text = clip(&item.text, room.saturating_sub(detail.width() + 1));
            let gap = room.saturating_sub(text.width() + detail.width());
            Line::from(vec![
                text.into(),
                " ".repeat(gap).into(),
                Span::styled(detail, muted()),
            ])
        });
        let block = panel("", true).title_bottom(" Tab accept · Esc close ");
        self.list.draw(frame, self.area, block, items);
    }
}
