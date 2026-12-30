//! Copying rows as text and exporting them to files.

use super::{
    ui::{centered, warning},
    *,
};
use crate::export::{self, Destination, Export, Format};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Copy {
        all: bool,
        format: Format,
    },
    /// Export the rows on screen, or everything in the open table.
    Export {
        whole_table: bool,
    },
}
/// Asks for a file name.
pub struct ExportForm {
    pub text: TextArea<'static>,
    pub whole_table: bool,
    title: String,
    area: Rect,
}
impl ExportForm {
    pub fn click(&mut self, point: Position) {
        click_text(&mut self.text, self.area, point);
    }
    /// The file to write. `~` stands for the home folder.
    fn destination(&self) -> Result<Destination> {
        let typed = self.text.lines()[0].trim();
        let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_owned());
        let path = match (typed.strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => PathBuf::from(typed),
        };
        let Some(format) = Format::of_file(&path) else {
            anyhow::bail!("End the file name with .csv or .json");
        };
        Ok(Destination {
            path: std::path::absolute(path)?,
            format,
            replace: false,
        })
    }
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let popup = centered(area, 76, 7);
        frame.render_widget(Clear, popup);
        let block = panel(&self.title, true).title_bottom(" Enter save · Esc close ");
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let [text, info] =
            Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).areas(inner);
        self.area = text;
        field(frame, text, &mut self.text, " File ", true);
        let info_text = match self.destination() {
            Ok(to) => {
                let folder = to.path.parent().unwrap_or(Path::new(""));
                let line = format!(" {} · in {}", to.format.label(), folder.display());
                Paragraph::new(line).style(muted())
            }
            Err(e) => Paragraph::new(format!(" {e} ")).style(warning()),
        };
        frame.render_widget(info_text.wrap(Wrap { trim: false }), info);
    }
}

pub fn count_rows(n: u64) -> String {
    format!("{n} {}", if n == 1 { "row" } else { "rows" })
}

impl App {
    /// Lists every way to copy or export what the results panel shows.
    pub(super) fn copy_menu(&mut self) {
        if self.results.len() == 0 {
            self.status = "There are no rows to copy.".into();
            return;
        }
        let mut formats = vec![Format::Csv, Format::Json, Format::Markdown];
        if self.redis.is_none() {
            let table = match &self.open_table {
                Some(open) => open.page.table.quoted(self.dialect),
                None => "table_name".into(),
            };
            let dialect = self.dialect;
            formats.push(Format::Insert { table, dialect });
        }
        let note = self.loaded_note();
        let shown = count_rows(self.results.len() as u64);
        let mut items = vec![];
        let mut choices = vec![];
        let mut add = |label: String, detail: &str, choice| {
            items.push(Item {
                label,
                detail: detail.into(),
                body: String::new(),
            });
            choices.push(choice);
        };
        for format in &formats {
            let label = format!("Copy this row as {}", format.label());
            let format = format.clone();
            add(label, "", Choice::Copy { all: false, format });
        }
        for format in &formats {
            let label = format!("Copy {shown} as {}", format.label());
            let format = format.clone();
            add(label, note, Choice::Copy { all: true, format });
        }
        let label = format!("Export {shown} to a file");
        add(label, note, Choice::Export { whole_table: false });
        if self.open_table.is_some() {
            let detail = if self.has_condition() {
                "with its condition"
            } else {
                ""
            };
            let label = "Export the whole table to a file".into();
            add(label, detail, Choice::Export { whole_table: true });
        }
        let picker = Picker::new("Copy or export", " Enter choose · Esc close ", items);
        self.popup = Some(Popup::Copy(Box::new(picker), choices));
    }
    /// Says when the shown rows are not everything.
    fn loaded_note(&self) -> &'static str {
        match &self.open_table {
            Some(open) if open.more || open.page.number > 0 => "this page",
            _ if self.results.result.truncated => "result was cut off",
            _ if !self.results.filter().is_empty() => "filtered",
            _ => "",
        }
    }
    pub(super) fn copy_choice(&mut self, choice: Choice) {
        let (all, format) = match choice {
            Choice::Copy { all, format } => (all, format),
            Choice::Export { whole_table } => return self.export_form(whole_table, None),
        };
        let rows = if all {
            0..self.results.len()
        } else {
            self.results.row..self.results.row + 1
        };
        let count = count_rows(rows.len() as u64);
        let label = format.label();
        let rows = rows.filter_map(|i| self.results.row(i));
        match export::text(format, &self.results.result.columns, rows, !all) {
            Ok(text) => self.clipboard.copy(text),
            Err(e) => {
                self.status = format!("Could not copy: {e:#}");
                return;
            }
        }
        self.status = match (all, self.loaded_note()) {
            (false, _) => format!("Copied the row as {label}."),
            (true, "") => format!("Copied {count} as {label}."),
            (true, note) => format!("Copied {count} as {label} ({note})."),
        };
        if label == "INSERT" && self.open_table.is_none() {
            self.status += " Replace table_name with the name of your table.";
        }
    }
    /// Asks where to save, starting with `path` or a name after the table.
    pub(super) fn export_form(&mut self, whole_table: bool, path: Option<&Path>) {
        let name = match (&self.open_table, path) {
            (_, Some(path)) => path.display().to_string(),
            (Some(open), None) => {
                let safe = |c: char| if c.is_alphanumeric() { c } else { '_' };
                let name = &open.page.table.name;
                format!("{}.csv", name.chars().map(safe).collect::<String>())
            }
            (None, None) => "result.csv".into(),
        };
        let title = if whole_table {
            " Export the whole table ".into()
        } else {
            format!(" Export {} ", count_rows(self.results.len() as u64))
        };
        let mut text = input(&name, false);
        text.move_cursor(CursorMove::End);
        self.popup = Some(Popup::Export(Box::new(ExportForm {
            text,
            whole_table,
            title,
            area: Rect::default(),
        })));
    }
    pub(super) fn submit_export(&mut self) {
        let Some(Popup::Export(form)) = &self.popup else {
            return;
        };
        let whole_table = form.whole_table;
        match form.destination() {
            Err(e) => self.status = e.to_string(),
            Ok(to) if to.path.is_dir() => self.status = "That is a folder.".into(),
            Ok(to) if to.path.exists() => {
                let text = format!("{} already exists.", to.path.display());
                let confirm = Confirm::new("Replace the file?", text);
                self.popup = Some(Popup::Replace(confirm, whole_table, to));
            }
            Ok(to) => self.export(whole_table, to),
        }
    }
    /// The form stays open when the export cannot start.
    pub(super) fn export(&mut self, whole_table: bool, to: Destination) {
        if whole_table {
            if self.busy() {
                self.status = "Wait for the running work, or cancel it first.".into();
            } else if let Some(open) = &self.open_table {
                let page = Box::new(open.page.clone());
                self.popup = None;
                self.start(Task::Export, Work::Export(page, to), "Exporting…");
            }
            return;
        }
        match self.export_loaded(&to) {
            Ok(rows) => {
                self.popup = None;
                let note = match self.loaded_note() {
                    "" => String::new(),
                    note => format!(" ({note})"),
                };
                self.status = format!(
                    "Exported {}{note} to {}.",
                    count_rows(rows),
                    to.path.display()
                );
            }
            Err(e) => self.status = format!("{e:#}"),
        }
    }
    fn export_loaded(&self, to: &Destination) -> Result<u64> {
        let mut export = Export::create(to)?;
        export.columns(&self.results.result.columns)?;
        for i in 0..self.results.len() {
            if let Some(row) = self.results.row(i) {
                export.row(row)?;
            }
        }
        export.finish()
    }
}
