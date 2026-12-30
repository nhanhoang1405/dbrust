//! One tab for each result set of the last run.

use super::{
    grid::Grid,
    ui::{muted, selected},
};
use ratatui::{prelude::*, widgets::*};
use std::ops::{Deref, DerefMut};
use unicode_width::UnicodeWidthStr;

/// Older result sets are dropped beyond this many.
const MAX_TABS: usize = 20;

/// Behaves like the grid of the active tab.
#[derive(Default)]
pub struct Results {
    /// Used while `tabs` is empty.
    empty: Grid,
    tabs: Vec<Grid>,
    active: usize,
    areas: Vec<(usize, Rect)>,
}
impl Deref for Results {
    type Target = Grid;
    fn deref(&self) -> &Grid {
        self.tabs.get(self.active).unwrap_or(&self.empty)
    }
}
impl DerefMut for Results {
    fn deref_mut(&mut self) -> &mut Grid {
        self.tabs.get_mut(self.active).unwrap_or(&mut self.empty)
    }
}
impl Results {
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }
    pub fn any_truncated(&self) -> bool {
        self.tabs.iter().any(|t| t.result.truncated)
    }
    /// Removes every tab, leaving `grid` for what comes next.
    pub fn reset(&mut self, grid: Grid) {
        *self = Self {
            empty: grid,
            ..Default::default()
        };
    }
    /// Opens a tab after the others and shows it.
    pub fn push(&mut self, grid: Grid) {
        if self.tabs.len() == MAX_TABS {
            self.tabs.remove(0);
        }
        self.tabs.push(grid);
        self.active = self.tabs.len() - 1;
    }
    pub fn step(&mut self, forward: bool) {
        let n = self.tabs.len().max(1);
        self.active = (self.active + if forward { 1 } else { n - 1 }) % n;
    }
    pub fn click_tab(&mut self, point: Position) -> bool {
        let clicked = self.areas.iter().find(|(_, area)| area.contains(point));
        if let Some((i, _)) = clicked {
            self.active = *i;
        }
        clicked.is_some()
    }
    /// Draws the tabs when there are several, and returns whether it did.
    pub fn draw_tabs(&mut self, frame: &mut Frame, area: Rect) -> bool {
        self.areas.clear();
        if self.tabs.len() < 2 {
            return false;
        }
        let labels: Vec<String> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| format!(" {} {} ", i + 1, tab.name))
            .collect();
        // Start at the first tab that still leaves room for the active one.
        let mut first = self.active;
        let mut used = labels[first].width();
        while first > 0 && used + labels[first - 1].width() <= area.width as usize {
            first -= 1;
            used += labels[first].width();
        }
        let mut x = area.x;
        for (i, label) in labels.iter().enumerate().skip(first) {
            let tab = Rect::new(x, area.y, label.width() as u16, 1).intersection(area);
            if tab.is_empty() {
                break;
            }
            let style = if i == self.active {
                selected()
            } else {
                muted()
            };
            frame.render_widget(Paragraph::new(label.as_str()).style(style), tab);
            self.areas.push((i, tab));
            x = tab.right();
        }
        true
    }
}
/// A short tab name for a statement.
pub fn tab_name(statement: &str) -> String {
    let words = statement.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() <= 18 {
        words
    } else {
        words.chars().take(17).chain(['…']).collect()
    }
}
