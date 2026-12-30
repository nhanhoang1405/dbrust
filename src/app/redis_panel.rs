//! Redis screens: the filter toolbar, key browser, filter form, and value inspector.

use super::{
    grid::Grid,
    ui::{ACCENT, ScrollList, button, centered, field, input, muted, panel},
};
use crate::{
    db::QueryResult,
    redis_browser::{self, BrowserEntry, BrowserSnapshot, KeyFilter, KeySort},
};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as M};
use ratatui::{prelude::*, widgets::*};
use ratatui_textarea::TextArea;

/// Toolbar controls, in the order they are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// Opens the filter form with the given field focused.
    Filter(usize),
    ClearFilters,
    More,
    Rescan,
    Tree,
    Sort,
    Order,
    Find,
}
const CONTROLS: [Control; 11] = [
    Control::Filter(0),
    Control::Filter(1),
    Control::Filter(2),
    Control::Filter(0),
    Control::ClearFilters,
    Control::More,
    Control::Rescan,
    Control::Tree,
    Control::Sort,
    Control::Order,
    Control::Find,
];

#[derive(Default)]
pub struct RedisPanel {
    pub filter: KeyFilter,
    pub list: ScrollList,
    pub tree: bool,
    pub namespace: String,
    snapshot: BrowserSnapshot,
    sort: KeySort,
    descending: bool,
    /// The visible rows, rebuilt only when the snapshot or view options change.
    entries: Vec<BrowserEntry>,
    controls: Vec<Rect>,
    /// Type, TTL, and length of the inspected key.
    key_info: String,
    /// The inspected string value, which the grid shows line by line.
    document: Option<String>,
    pub value_query: String,
    unfiltered: Option<QueryResult>,
}
impl RedisPanel {
    pub fn new(snapshot: BrowserSnapshot) -> Self {
        let mut panel = Self::default();
        panel.set_snapshot(snapshot);
        panel
    }
    #[cfg(test)]
    pub fn snapshot(&self) -> &BrowserSnapshot {
        &self.snapshot
    }
    pub fn entries(&self) -> &[BrowserEntry] {
        &self.entries
    }
    pub fn labels(&self) -> Vec<String> {
        self.entries.iter().map(BrowserEntry::label).collect()
    }
    fn rebuild(&mut self) {
        self.entries = redis_browser::entries(
            &self.snapshot,
            self.tree,
            &self.namespace,
            self.sort,
            self.descending,
        );
    }
    /// Replaces the scanned keys and keeps the selected key selected.
    pub fn set_snapshot(&mut self, snapshot: BrowserSnapshot) {
        let selected = match self.entries.get(self.list.selected) {
            Some(BrowserEntry::Key(key)) => Some(key.label.clone()),
            _ => None,
        };
        self.snapshot = snapshot;
        self.rebuild();
        self.list.selected = selected
            .and_then(|label| {
                self.entries
                    .iter()
                    .position(|e| matches!(e, BrowserEntry::Key(k) if k.label == label))
            })
            .unwrap_or(0);
    }
    pub fn toggle_tree(&mut self) {
        self.tree = !self.tree;
        self.open_namespace(String::new());
    }
    pub fn next_sort(&mut self) {
        self.sort = self.sort.next();
        self.list.selected = 0;
        self.rebuild();
    }
    pub fn reverse_order(&mut self) {
        self.descending = !self.descending;
        self.list.selected = 0;
        self.rebuild();
    }
    pub fn open_namespace(&mut self, prefix: String) {
        self.namespace = prefix;
        self.list.reset();
        self.rebuild();
    }
    pub fn namespace_up(&mut self) {
        let parent = self
            .namespace
            .trim_end_matches(':')
            .rsplit_once(':')
            .map(|(prefix, _)| format!("{prefix}:"))
            .unwrap_or_default();
        self.open_namespace(parent);
    }
    pub fn set_filter(&mut self, filter: KeyFilter) {
        self.filter = filter;
        self.open_namespace(String::new());
    }
    pub fn control_at(&self, point: Position) -> Option<Control> {
        let i = self.controls.iter().position(|r| r.contains(point))?;
        CONTROLS.get(i).copied()
    }

    /// Forgets the inspected key.
    pub fn clear_value(&mut self) {
        self.key_info.clear();
        self.document = None;
        self.value_query.clear();
        self.unfiltered = None;
    }
    pub fn document(&self) -> Option<&String> {
        self.document.as_ref()
    }
    /// Turns the property rows of an inspected key into a header and a typed table.
    pub fn inspect(&mut self, result: &mut QueryResult) {
        let rows = &result.rows;
        if rows.len() < 3 {
            return;
        }
        let kind = rows[1][1].to_string();
        let ttl = rows[2][1].to_string();
        let has_length = rows
            .get(3)
            .is_some_and(|r| r[0].as_str().starts_with("Length"));
        let length = if has_length {
            let unit = if kind == "string" { "bytes" } else { "items" };
            format!(" · {} {unit}", rows[3][1])
        } else {
            String::new()
        };
        self.key_info = format!(" {kind} · TTL {ttl}{length}");
        self.document = None;
        if kind == "string" {
            let document = rows.get(4).map(|r| r[1].to_string()).unwrap_or_default();
            result.rows = document.lines().map(|line| vec![line.into()]).collect();
            if result.rows.is_empty() {
                result.rows = vec![vec!["".into()]];
            }
            result.columns = vec!["JSON / Text".into()];
            self.document = Some(document);
        } else {
            result.rows.drain(..if has_length { 4 } else { 3 });
            result.columns = match kind.as_str() {
                "hash" => vec!["Field".into(), "Value".into()],
                "zset" => vec!["Member".into(), "Score".into()],
                "stream" => vec!["Entry ID".into(), "Fields".into()],
                "list" | "set" => vec!["Index".into(), "Value".into()],
                _ => vec!["Property".into(), "Value".into()],
            };
        }
    }
    /// Shows only loaded rows containing `query`. A blank query restores all of them.
    pub fn find_value(&mut self, query: &str, grid: &mut Grid) {
        let source = self
            .unfiltered
            .get_or_insert_with(|| std::mem::take(&mut grid.result));
        self.value_query = query.into();
        let query = query.to_lowercase();
        let rows = source.rows.iter().filter(|row| {
            query.is_empty()
                || row
                    .iter()
                    .any(|v| v.as_str().to_lowercase().contains(&query))
        });
        grid.show(QueryResult {
            columns: source.columns.clone(),
            rows: rows.cloned().collect(),
            truncated: source.truncated,
            ..Default::default()
        });
    }

    /// Draws the filter toolbar and returns the area below it.
    pub fn draw_toolbar(&mut self, frame: &mut Frame, area: Rect) -> Rect {
        let [filters, actions, summary, rest] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(area);
        let filters = Layout::horizontal([
            Constraint::Percentage(50),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
        ])
        .split(filters);
        let actions = Layout::horizontal([Constraint::Ratio(1, 8); 8]).split(actions);
        self.controls = filters.iter().chain(actions.iter()).copied().collect();
        for (i, (title, value)) in [
            (" Key pattern · F4 ", self.filter.pattern.as_str()),
            (" Type ", type_label(&self.filter)),
            (" Expiry ", self.filter.expiry.label()),
        ]
        .into_iter()
        .enumerate()
        {
            frame.render_widget(Paragraph::new(value).block(panel(title, false)), filters[i]);
        }
        for (i, label) in [
            "F4 Filters",
            "Clear",
            "F3 More",
            "⇧F3 Rescan",
            if self.tree { "F6 List" } else { "F6 Tree" },
            "F7 Sort",
            "F8 Order",
            "F9 Find",
        ]
        .into_iter()
        .enumerate()
        {
            frame.render_widget(
                Paragraph::new(label).style(Style::default().fg(ACCENT)),
                actions[i],
            );
        }
        let total = self.snapshot.total.map(|n| n.to_string());
        let found = if self.value_query.is_empty() {
            String::new()
        } else {
            format!(" · values: {} (loaded preview only)", self.value_query)
        };
        frame.render_widget(
            Paragraph::new(format!(
                " {} matched · {} returned by SCAN · DB {} · {} · sort {} {}{found}",
                self.snapshot.keys.len(),
                self.snapshot.scanned,
                total.as_deref().unwrap_or("?"),
                if self.snapshot.capped {
                    "limit reached; narrow filters"
                } else if self.snapshot.complete {
                    "Complete"
                } else {
                    "Partial; Scan more"
                },
                self.sort.label(),
                if self.descending { "↓" } else { "↑" },
            ))
            .style(muted()),
            summary,
        );
        rest
    }
    pub fn draw_browser(&mut self, frame: &mut Frame, area: Rect, focused: bool) {
        let title = if !self.tree {
            " Type    TTL     Key ".into()
        } else if self.namespace.is_empty() {
            " Namespaces / · Backspace up ".into()
        } else {
            format!(" {} · Backspace up ", self.namespace)
        };
        let items = self.entries.iter().map(|entry| {
            let color = match entry {
                BrowserEntry::Folder(..) => ACCENT,
                BrowserEntry::Key(k) => match k.kind.as_str() {
                    "string" => Color::LightBlue,
                    "hash" => Color::LightMagenta,
                    "list" => Color::LightYellow,
                    "set" | "zset" => Color::LightGreen,
                    _ => Color::Reset,
                },
            };
            (entry.label(), Style::default().fg(color))
        });
        self.list.draw(frame, area, panel(&title, focused), items);
        if self.entries.is_empty() {
            let hint = if self.snapshot.complete {
                "No matching keys.\nF4 edits filters; Clear resets.\nShift+F3 starts a fresh scan."
            } else {
                "No matches in this scan page.\nF3 scans more keys.\nF4 edits filters."
            };
            frame.render_widget(
                Paragraph::new(hint)
                    .wrap(Wrap { trim: false })
                    .style(muted()),
                area.inner(Margin::new(2, 2)),
            );
        }
    }
    /// Draws the inspected key's header, if any, and returns the area below it.
    pub fn draw_key_info(&self, frame: &mut Frame, area: Rect) -> Rect {
        if self.key_info.is_empty() {
            return area;
        }
        let [header, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
        frame.render_widget(
            Paragraph::new(self.key_info.as_str()).style(Style::default().fg(ACCENT)),
            header,
        );
        rest
    }
}
fn type_label(filter: &KeyFilter) -> &str {
    if filter.kind.is_empty() {
        "All types"
    } else {
        &filter.kind
    }
}

/// What the filter form asks the app to do after an input event.
pub enum FilterAction {
    None,
    Cancel,
    Apply(KeyFilter),
    Reset,
    Invalid(String),
}
/// Fields: pattern, type, expiry, minimum TTL, maximum TTL, Apply, Reset.
pub struct FilterForm {
    draft: KeyFilter,
    pattern: TextArea<'static>,
    ttl_min: TextArea<'static>,
    ttl_max: TextArea<'static>,
    pub focus: usize,
    rects: Vec<Rect>,
}
impl FilterForm {
    pub fn new(filter: &KeyFilter, focus: usize) -> Self {
        let bound =
            |ttl: Option<u64>| input(&ttl.map(|n| n.to_string()).unwrap_or_default(), false);
        Self {
            draft: filter.clone(),
            pattern: input(&filter.pattern, false),
            ttl_min: bound(filter.min_ttl),
            ttl_max: bound(filter.max_ttl),
            focus,
            rects: vec![],
        }
    }
    pub fn active_text(&mut self) -> Option<&mut TextArea<'static>> {
        match self.focus {
            0 => Some(&mut self.pattern),
            3 => Some(&mut self.ttl_min),
            4 => Some(&mut self.ttl_max),
            _ => None,
        }
    }
    fn cycle_type(&mut self, back: bool) {
        let n = KeyFilter::TYPES.len();
        let i = KeyFilter::TYPES
            .iter()
            .position(|v| *v == self.draft.kind)
            .unwrap_or(0);
        self.draft.kind = KeyFilter::TYPES[(i + if back { n - 1 } else { 1 }) % n].into();
    }
    fn apply(&self) -> FilterAction {
        let bound = |text: &TextArea| -> Result<Option<u64>> {
            match text.lines()[0].trim() {
                "" => Ok(None),
                value => Ok(Some(value.parse().map_err(|_| {
                    anyhow::anyhow!("TTL bounds must be nonnegative whole seconds")
                })?)),
            }
        };
        let filter = || -> Result<KeyFilter> {
            let pattern = self.pattern.lines()[0].as_str();
            let filter = KeyFilter {
                pattern: if pattern.is_empty() { "*" } else { pattern }.into(),
                min_ttl: bound(&self.ttl_min)?,
                max_ttl: bound(&self.ttl_max)?,
                ..self.draft.clone()
            };
            filter.validate()?;
            Ok(filter)
        };
        match filter() {
            Ok(filter) => FilterAction::Apply(filter),
            Err(e) => FilterAction::Invalid(e.to_string()),
        }
    }
    pub fn key(&mut self, key: KeyEvent) -> FilterAction {
        match key.code {
            KeyCode::Esc => return FilterAction::Cancel,
            KeyCode::Tab | KeyCode::BackTab => {
                let back = key.code == KeyCode::BackTab || key.modifiers.contains(M::SHIFT);
                self.focus = (self.focus + if back { 6 } else { 1 }) % 7;
            }
            KeyCode::Up => self.focus = self.focus.saturating_sub(1),
            KeyCode::Down => self.focus = (self.focus + 1).min(6),
            KeyCode::Left | KeyCode::Right if self.focus == 1 => {
                self.cycle_type(key.code == KeyCode::Left)
            }
            KeyCode::Left | KeyCode::Right if self.focus == 2 => {
                self.draft.expiry = self.draft.expiry.next()
            }
            KeyCode::Enter if self.focus == 6 => return FilterAction::Reset,
            KeyCode::Enter => return self.apply(),
            _ => {
                if let Some(text) = self.active_text() {
                    text.input(key);
                }
            }
        }
        FilterAction::None
    }
    pub fn click(&mut self, point: Position) -> FilterAction {
        let Some(i) = self.rects.iter().position(|r| r.contains(point)) else {
            return FilterAction::None;
        };
        self.focus = i;
        match i {
            1 => self.cycle_type(false),
            2 => self.draft.expiry = self.draft.expiry.next(),
            5 => return self.apply(),
            6 => return FilterAction::Reset,
            _ => {}
        }
        FilterAction::None
    }
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let popup = centered(area, 76, 23);
        frame.render_widget(Clear, popup);
        frame.render_widget(
            panel(
                " Redis filters · Tab fields · ←→ choices · Enter apply · Esc cancel ",
                true,
            ),
            popup,
        );
        let rows =
            Layout::vertical([Constraint::Length(3); 6]).split(popup.inner(Margin::new(2, 1)));
        let pair = Layout::horizontal([Constraint::Percentage(50); 2]);
        let ttl = pair.split(rows[4]);
        let buttons = pair.split(rows[5]);
        self.rects = vec![
            rows[0], rows[1], rows[2], ttl[0], ttl[1], buttons[0], buttons[1],
        ];
        let focus = self.focus;
        field(
            frame,
            rows[0],
            &mut self.pattern,
            " Key pattern · Redis glob (* ? [abc]) ",
            focus == 0,
        );
        frame.render_widget(
            Paragraph::new(type_label(&self.draft)).block(panel(" Type ←→ ", focus == 1)),
            rows[1],
        );
        frame.render_widget(
            Paragraph::new(self.draft.expiry.label()).block(panel(" Expiry ←→ ", focus == 2)),
            rows[2],
        );
        frame.render_widget(
            Paragraph::new(
                "Name/type: server SCAN · TTL: metadata snapshot\nBlank TTL bounds mean no limit. No expiry = persistent keys.",
            )
            .style(muted()),
            rows[3],
        );
        field(
            frame,
            ttl[0],
            &mut self.ttl_min,
            " Min TTL seconds ",
            focus == 3,
        );
        field(
            frame,
            ttl[1],
            &mut self.ttl_max,
            " Max TTL seconds ",
            focus == 4,
        );
        button(frame, buttons[0], "Apply filters ↵", focus == 5);
        button(frame, buttons[1], "Reset all", focus == 6);
    }
}
