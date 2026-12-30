//! Colors and small widgets shared by every screen.

use crossterm::event::KeyCode;
use ratatui::{prelude::*, widgets::*};
use ratatui_textarea::{CursorMove, TextArea};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const ACCENT: Color = Color::Rgb(96, 215, 174);
pub const MUTED: Color = Color::Rgb(140, 155, 175);
pub const BORDER: Color = Color::Rgb(55, 69, 85);
pub const ERROR: Color = Color::LightRed;
/// Borders of a production connection, without and with focus.
const DANGER: [Color; 2] = [Color::Rgb(150, 55, 60), Color::Rgb(255, 110, 110)];

pub fn input(value: &str, secret: bool) -> TextArea<'static> {
    let mut area = TextArea::from([value.to_string()]);
    area.set_cursor_line_style(Style::default());
    area.set_style(Style::default());
    if secret {
        area.set_mask_char('•');
    }
    area
}
pub fn muted() -> Style {
    Style::default().fg(MUTED)
}
pub fn selected() -> Style {
    Style::default().bg(ACCENT).fg(Color::Rgb(18, 23, 32))
}
pub fn panel(title: &str, active: bool) -> Block<'static> {
    Block::bordered()
        .title(title.to_string())
        .border_style(Style::default().fg(if active { ACCENT } else { BORDER }))
}
/// A bordered button. The border is highlighted while it has keyboard focus.
pub fn button(frame: &mut Frame, area: Rect, label: &str, active: bool) {
    frame.render_widget(
        Paragraph::new(label).centered().block(panel("", active)),
        area,
    );
}
/// Marks a connection state that can cause harm when overlooked.
pub fn warning() -> Style {
    Style::default().fg(Color::Black).bg(Color::Yellow).bold()
}
/// Draws a text field, showing its cursor only while it has focus.
pub fn field(
    frame: &mut Frame,
    area: Rect,
    text: &mut TextArea<'static>,
    title: &str,
    active: bool,
) {
    text.set_block(panel(title, active));
    text.set_cursor_style(if active {
        Style::default().reversed()
    } else {
        Style::default()
    });
    frame.render_widget(&*text, area);
}
/// Turns a panel's border red without hiding whether it has focus.
pub fn mark_dangerous(frame: &mut Frame, area: Rect) {
    let buffer = frame.buffer_mut();
    for position in area.positions() {
        let edge = position.x == area.x
            || position.x + 1 == area.right()
            || position.y == area.y
            || position.y + 1 == area.bottom();
        if edge && let Some(cell) = buffer.cell_mut(position) {
            match cell.fg {
                BORDER => cell.fg = DANGER[0],
                ACCENT => cell.fg = DANGER[1],
                _ => {}
            }
        }
    }
}
pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = area.width.min(width);
    let h = area.height.min(height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}
/// The selected text, or the whole field when nothing is selected.
pub fn selected_text(text: &mut TextArea<'_>) -> String {
    if text
        .selection_range()
        .is_some_and(|(start, end)| start != end)
    {
        text.copy();
        text.yank_text()
    } else {
        text.lines().join("\n")
    }
}
/// Moves the cursor of a bordered text area to the clicked cell.
pub fn click_text(text: &mut TextArea<'_>, area: Rect, point: Position) {
    let inner = area.inner(Margin::new(1, 1));
    if !inner.contains(point) {
        return;
    }
    let (top, left) = text.scroll_offset();
    let clicked = text.screen_to_data(
        (top + point.y - inner.y) as usize,
        (left + point.x - inner.x) as usize,
    );
    text.move_cursor(CursorMove::Jump(
        clicked.0.min(u16::MAX as usize) as u16,
        clicked.1.min(u16::MAX as usize) as u16,
    ));
}
fn drop_columns(value: &str, n: usize) -> String {
    let mut width = 0;
    value
        .chars()
        .skip_while(|c| {
            if width < n {
                width += c.width().unwrap_or(0);
                true
            } else {
                false
            }
        })
        .collect()
}

/// Removes the first `n` display columns of a line.
fn shift(line: Line<'_>, mut n: usize) -> Line<'_> {
    if n == 0 {
        return line;
    }
    let style = line.style;
    let spans = line.spans.into_iter().filter_map(|span| {
        let width = span.width();
        if width <= n {
            n -= width;
            return None;
        }
        let rest = drop_columns(&span.content, std::mem::take(&mut n));
        Some(Span::styled(rest, span.style))
    });
    Line::from_iter(spans).style(style)
}

/// A selectable list that also scrolls sideways.
#[derive(Default)]
pub struct ScrollList {
    pub selected: usize,
    x: usize,
    /// The first visible item.
    top: usize,
    area: Rect,
}
impl ScrollList {
    pub fn reset(&mut self) {
        *self = Self {
            area: self.area,
            ..Self::default()
        };
    }
    fn height(&self) -> usize {
        self.area.height.saturating_sub(2).max(1) as usize
    }
    pub fn clamp(&mut self, len: usize) {
        self.selected = self.selected.min(len.saturating_sub(1));
    }
    /// Moves the selection. Returns whether the key does that.
    pub fn key(&mut self, code: KeyCode, len: usize) -> bool {
        self.selected = match code {
            KeyCode::Up => self.selected.saturating_sub(1),
            KeyCode::Down => self.selected + 1,
            KeyCode::PageUp => self.selected.saturating_sub(self.height()),
            KeyCode::PageDown => self.selected + self.height(),
            KeyCode::Home => 0,
            KeyCode::End => len,
            _ => return false,
        };
        self.clamp(len);
        true
    }
    pub fn click(&mut self, row: u16, len: usize) {
        self.selected = self.top + row.saturating_sub(self.area.y + 1) as usize;
        self.clamp(len);
    }
    /// Scrolls the view and keeps the selection inside it.
    pub fn scroll(&mut self, dy: i16, dx: i16, labels: &[String]) {
        let height = self.height();
        self.top = self
            .top
            .saturating_add_signed(dy as isize)
            .min(labels.len().saturating_sub(height));
        self.selected = self.selected.clamp(self.top, self.top + height - 1);
        self.clamp(labels.len());
        if dx != 0 {
            let widest = labels.iter().map(|l| l.width()).max().unwrap_or(0);
            let max = widest.saturating_sub(self.area.width.saturating_sub(4) as usize);
            self.x = self.x.saturating_add_signed(dx as isize).min(max);
        }
    }
    /// Draws only the visible items, because a list can have thousands.
    pub fn draw<'a>(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        block: Block<'_>,
        items: impl ExactSizeIterator<Item = Line<'a>>,
    ) {
        self.area = area;
        let height = self.height();
        let last_top = items.len().saturating_sub(height);
        self.top = self
            .top
            .clamp((self.selected + 1).saturating_sub(height), self.selected)
            .min(last_top);
        let mut state = ListState::default();
        if items.len() > 0 {
            state.select(Some(self.selected - self.top));
        }
        let visible = items
            .skip(self.top)
            .take(height)
            .map(|line| ListItem::new(shift(line, self.x)));
        frame.render_stateful_widget(
            List::new(visible)
                .block(block)
                .highlight_style(selected())
                .highlight_symbol("› "),
            area,
            &mut state,
        );
    }
}
/// Cuts a value to `width` display columns on one line.
pub fn clip(value: &str, width: usize) -> String {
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
