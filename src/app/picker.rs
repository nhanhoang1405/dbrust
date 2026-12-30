//! A popup that narrows a list while typing.

use super::ui::{ScrollList, centered, clip, field, input, muted, panel};
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{prelude::*, widgets::*};
use ratatui_textarea::TextArea;
use unicode_width::UnicodeWidthStr;

pub struct Item {
    pub label: String,
    /// Shown on the right, and searched too.
    pub detail: String,
    /// The complete text, shown below the list while the item is selected, and searched too.
    pub body: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picked {
    Nothing,
    Cancel,
    /// The index of the chosen item.
    Item(usize),
}
pub struct Picker {
    title: String,
    hint: &'static str,
    text: TextArea<'static>,
    items: Vec<Item>,
    matches: Vec<usize>,
    list: ScrollList,
    list_area: Rect,
}
impl Picker {
    pub fn new(title: &str, hint: &'static str, items: Vec<Item>) -> Self {
        Self {
            hint,
            title: format!(" {title} · type to search "),
            text: input("", false),
            matches: (0..items.len()).collect(),
            items,
            list: ScrollList::default(),
            list_area: Rect::default(),
        }
    }
    pub fn text(&mut self) -> &mut TextArea<'static> {
        &mut self.text
    }
    /// Keeps the items that contain every typed word.
    pub fn search(&mut self) {
        let query = self.text.lines()[0].to_lowercase();
        let matches = |item: &Item| {
            let text = format!("{} {} {}", item.label, item.detail, item.body).to_lowercase();
            query.split_whitespace().all(|word| text.contains(word))
        };
        let found: Vec<usize> = (0..self.items.len())
            .filter(|i| matches(&self.items[*i]))
            .collect();
        if found != self.matches {
            self.matches = found;
            self.list.reset();
        }
    }
    /// Replaces the items after one of them changed. Follows the item that moved to `moved`, or
    /// keeps the position when it is gone.
    pub fn set_items(&mut self, items: Vec<Item>, moved: Option<usize>) {
        self.items = items;
        let position = self.list.selected;
        self.matches.clear();
        self.search();
        let moved = moved.and_then(|item| self.matches.iter().position(|i| *i == item));
        self.list.selected = moved.unwrap_or(position);
        self.list.clamp(self.matches.len());
    }
    /// The highlighted item.
    pub fn current(&self) -> Picked {
        self.matches
            .get(self.list.selected)
            .map_or(Picked::Nothing, |i| Picked::Item(*i))
    }
    pub fn key(&mut self, key: KeyEvent) -> Picked {
        match key.code {
            KeyCode::Esc => return Picked::Cancel,
            KeyCode::Enter => return self.current(),
            KeyCode::Home | KeyCode::End => {
                self.text.input(key);
            }
            code if self.list.key(code, self.matches.len()) => {}
            _ => {
                self.text.input(key);
                self.search();
            }
        }
        Picked::Nothing
    }
    pub fn mouse(&mut self, mouse: MouseEvent) -> Picked {
        let point = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => self.list.selected = self.list.selected.saturating_sub(3),
            MouseEventKind::ScrollDown => {
                self.list.selected += 3;
                self.list.clamp(self.matches.len());
            }
            MouseEventKind::Down(MouseButton::Left)
                if self
                    .list_area
                    .inner(Margin::new(1, 1))
                    .intersection(Rect::new(0, 0, u16::MAX, self.list_bottom()))
                    .contains(point) =>
            {
                self.list.click(point.y, self.matches.len());
                return self.current();
            }
            _ => {}
        }
        Picked::Nothing
    }
    /// The row below the last item, so that a click on empty space chooses nothing.
    fn list_bottom(&self) -> u16 {
        let items = self.matches.len().min(u16::MAX as usize) as u16;
        self.list_area.y.saturating_add(1).saturating_add(items)
    }
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let body = match self.current() {
            Picked::Item(i) if !self.items[i].body.is_empty() => 7,
            _ => 0,
        };
        let height = self.items.len().min(24) as u16 + 5 + body;
        let popup = centered(area, 80, height.min(24 + body));
        frame.render_widget(Clear, popup);
        let [text, list, preview] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(body),
        ])
        .areas(popup);
        if let Picked::Item(i) = self.current()
            && body > 0
        {
            let text = Paragraph::new(self.items[i].body.as_str()).wrap(Wrap { trim: false });
            frame.render_widget(text.block(panel("", false)), preview);
        }
        field(frame, text, &mut self.text, &self.title, true);
        self.list_area = list;
        let room = list.width.saturating_sub(5) as usize;
        let items = self.matches.iter().map(|i| {
            let item = &self.items[*i];
            let label = clip(&item.label, room.saturating_sub(item.detail.width() + 1));
            let gap = room.saturating_sub(label.width() + item.detail.width());
            Line::from(vec![
                label.into(),
                " ".repeat(gap.max(1)).into(),
                Span::styled(item.detail.as_str(), muted()),
            ])
        });
        let block = panel("", false).title_bottom(self.hint);
        self.list.draw(frame, list, block, items);
    }
}
