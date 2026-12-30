//! Colors and small widgets shared by every screen.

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

/// A selectable list that also scrolls sideways.
#[derive(Default)]
pub struct ScrollList {
    pub selected: usize,
    x: usize,
    state: ListState,
    area: Rect,
}
impl ScrollList {
    pub fn reset(&mut self) {
        *self = Self {
            area: self.area,
            ..Self::default()
        };
    }
    pub fn clamp(&mut self, len: usize) {
        self.selected = self.selected.min(len.saturating_sub(1));
    }
    pub fn up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }
    pub fn down(&mut self, len: usize) {
        self.selected += 1;
        self.clamp(len);
    }
    pub fn click(&mut self, row: u16, len: usize) {
        self.selected = self.state.offset() + row.saturating_sub(self.area.y + 1) as usize;
        self.clamp(len);
    }
    /// Scrolls the view and keeps the selection inside it.
    pub fn scroll(&mut self, dy: i16, dx: i16, labels: &[String]) {
        let height = self.area.height.saturating_sub(2) as usize;
        let top = self
            .state
            .offset()
            .saturating_add_signed(dy as isize)
            .min(labels.len().saturating_sub(height));
        *self.state.offset_mut() = top;
        self.selected = self.selected.clamp(top, top + height.max(1) - 1);
        self.clamp(labels.len());
        if dx != 0 {
            let widest = labels.iter().map(|l| l.width()).max().unwrap_or(0);
            let max = widest.saturating_sub(self.area.width.saturating_sub(4) as usize);
            self.x = self.x.saturating_add_signed(dx as isize).min(max);
        }
    }
    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        block: Block<'_>,
        items: impl Iterator<Item = (String, Style)>,
    ) {
        self.area = area;
        let items: Vec<ListItem> = items
            .map(|(label, style)| ListItem::new(drop_columns(&label, self.x)).style(style))
            .collect();
        self.state
            .select((!items.is_empty()).then_some(self.selected));
        frame.render_stateful_widget(
            List::new(items)
                .block(block)
                .highlight_style(selected())
                .highlight_symbol("› "),
            area,
            &mut self.state,
        );
    }
}
