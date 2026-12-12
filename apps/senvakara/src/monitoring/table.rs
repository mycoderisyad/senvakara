//! The All apps table: its columns, the value of every cell and the order of its rows.
//!
//! A column a later task fills gets its value in [`cell`], the one place that decides what a
//! cell says; until then the cell says "Not available" and what it is waiting for. The Uptime
//! and Errors cells come from the hub (`hub::facts`), which says why when it has no answer. A hosted
//! app has no CPU or memory at all (MONITORING.md section 9.1): it says so as well, and never
//! shows a number that was not read.

use senvakara_app::monitoring::AppSummary;
use slint::{ModelRc, VecModel};

use crate::{MonAppRow, MonCell, MonColumn};

use super::sort::{sort_by_name, sort_by_number, Direction};
use super::status::Status;
use super::wording::{bytes, percent, plain, sentence, NAME_CAP, NOT_AVAILABLE};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Column {
    #[default]
    Name,
    Status,
    Alerts,
    Cpu,
    Memory,
    Requests,
    ErrorRate,
    Slowest,
    Uptime,
    Errors,
    Deploy,
}

/// Every column, in the order of the table. The cells of a row are the ones after Status.
pub(super) const COLUMNS: [Column; 11] = [
    Column::Name,
    Column::Status,
    Column::Alerts,
    Column::Cpu,
    Column::Memory,
    Column::Requests,
    Column::ErrorRate,
    Column::Slowest,
    Column::Uptime,
    Column::Errors,
    Column::Deploy,
];

impl Column {
    pub(super) fn id(self) -> &'static str {
        match self {
            Column::Name => "name",
            Column::Status => "status",
            Column::Alerts => "alerts",
            Column::Cpu => "cpu",
            Column::Memory => "memory",
            Column::Requests => "requests",
            Column::ErrorRate => "error-rate",
            Column::Slowest => "slowest",
            Column::Uptime => "uptime",
            Column::Errors => "errors",
            Column::Deploy => "deploy",
        }
    }

    pub(super) fn from_id(id: &str) -> Option<Column> {
        COLUMNS.into_iter().find(|column| column.id() == id)
    }

    fn label(self) -> &'static str {
        match self {
            Column::Name => "App",
            Column::Status => "Status",
            Column::Alerts => "Open alerts",
            Column::Cpu => "CPU",
            Column::Memory => "Memory",
            Column::Requests => "Requests/min",
            Column::ErrorRate => "Error rate",
            Column::Slowest => "Slowest",
            Column::Uptime => "Uptime",
            Column::Errors => "Errors",
            Column::Deploy => "Last deploy",
        }
    }

    /// What the column measures, for the header's tip.
    fn tip(self) -> &'static str {
        match self {
            Column::Name => "The name of the app.",
            Column::Status => "The worst state among the app's components.",
            Column::Alerts => "Alerts of the app that are open now.",
            Column::Cpu => {
                "CPU summed over the app's components on hosts, in percent of one core: 100 % \
                 is one full core, as docker stats and systemd-cgtop show it."
            }
            Column::Memory => {
                "Memory summed over the app's components on hosts, without the file cache, as \
                 docker stats shows it."
            }
            Column::Requests => "Requests per minute, from web server access logs.",
            Column::ErrorRate => "The share of requests answered with an error.",
            Column::Slowest => "The slowest response in the time range.",
            Column::Uptime => {
                "Whether the app's web endpoints are up, as the hub's checks last found them."
            }
            Column::Errors => "Application errors that are not resolved yet.",
            Column::Deploy => "When the app was last deployed.",
        }
    }

    /// The order a first click on the header gives: the heaviest app first for a number,
    /// A to Z for the name, problems first for the status.
    fn first_direction(self) -> Direction {
        match self {
            Column::Name | Column::Status => Direction::Ascending,
            _ => Direction::Descending,
        }
    }
}

/// The sort after a click on the header of `clicked`: another click on the sorted column
/// turns the order around, a click on another column sorts by it in its first direction.
pub(super) fn next_sort(now: (Column, Direction), clicked: Column) -> (Column, Direction) {
    if now.0 == clicked {
        (clicked, now.1.flipped())
    } else {
        (clicked, clicked.first_direction())
    }
}

/// One value of a row.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Cell {
    /// The number the column sorts by; `None` when there is none.
    pub(super) value: Option<f64>,
    pub(super) text: String,
    /// Why there is no value; empty when there is one.
    pub(super) reason: String,
}

impl Cell {
    pub(super) fn of(value: f64, text: String) -> Cell {
        Cell {
            value: Some(value),
            text,
            reason: String::new(),
        }
    }

    pub(super) fn missing(reason: &str) -> Cell {
        Cell {
            value: None,
            text: NOT_AVAILABLE.to_string(),
            reason: reason.to_string(),
        }
    }
}

/// What the cell of `column` says for an app with `open_alerts` alerts open now. The reason of
/// a missing CPU or memory is the app's own note, shown once under its name
/// ([`AppRow::note`]).
pub(super) fn cell(column: Column, summary: &AppSummary, open_alerts: u32) -> Cell {
    match column {
        Column::Cpu => match summary.cpu_percent {
            Some(value) => Cell::of(value, percent(value)),
            None => Cell::missing(""),
        },
        Column::Memory => match summary.memory_bytes {
            Some(value) => Cell::of(value as f64, bytes(value)),
            None => Cell::missing(""),
        },
        // Counted from the inbox, so 0 is a read value: no alert is open.
        Column::Alerts => Cell::of(f64::from(open_alerts), open_alerts.to_string()),
        Column::Requests | Column::ErrorRate | Column::Slowest => {
            Cell::missing("needs access logs")
        }
        // The hub's answers are put in by [`AppRow::with_hub`] once they were read.
        Column::Uptime | Column::Errors => Cell::missing("needs the hub"),
        Column::Deploy => Cell::missing("no provider connected"),
        Column::Name | Column::Status => Cell::missing(""),
    }
}

/// One app of the table.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AppRow {
    pub(super) id: String,
    pub(super) name: String,
    /// Why the app has no numbers, or only part of them; empty when it has them all.
    pub(super) note: String,
    pub(super) status: Status,
    /// One per column after Status, in the order of [`COLUMNS`].
    pub(super) cells: Vec<Cell>,
}

impl AppRow {
    pub(super) fn of(summary: &AppSummary, status: Status, open_alerts: u32) -> AppRow {
        let mut notes = Vec::new();
        if let Some(reason) = &summary.reason {
            notes.push(sentence(reason));
        }
        if summary.approximate {
            notes.push("Includes a bare process, whose numbers are approximate.".to_string());
        }
        AppRow {
            id: summary.app.id.clone(),
            name: plain(&summary.app.name, NAME_CAP),
            note: notes.join(" "),
            status,
            cells: COLUMNS[2..]
                .iter()
                .map(|column| cell(*column, summary, open_alerts))
                .collect(),
        }
    }

    /// The row with what the hub said of the app's endpoints and error projects.
    pub(super) fn with_hub(mut self, uptime: Cell, errors: Cell) -> AppRow {
        for (column, cell) in [(Column::Uptime, uptime), (Column::Errors, errors)] {
            let index = COLUMNS[2..].iter().position(|other| *other == column);
            if let Some(slot) = index.and_then(|index| self.cells.get_mut(index)) {
                *slot = cell;
            }
        }
        self
    }

    fn number(&self, column: Column) -> Option<f64> {
        match column {
            Column::Name => None,
            Column::Status => Some(self.status.rank()),
            _ => {
                let index = COLUMNS[2..].iter().position(|other| *other == column)?;
                self.cells.get(index)?.value
            }
        }
    }
}

/// Put `rows` in the order of the table: by `column` in `direction`, a row without a value
/// last, ties by name.
pub(super) fn sort_rows(rows: &mut [AppRow], column: Column, direction: Direction) {
    if column == Column::Name {
        sort_by_name(rows, direction, |row| &row.name);
    } else {
        sort_by_number(
            rows,
            direction,
            |row| row.number(column),
            |row| row.name.as_str(),
        );
    }
}

pub(super) fn cell_view(cell: &Cell) -> MonCell {
    MonCell {
        text: cell.text.as_str().into(),
        reason: cell.reason.as_str().into(),
        missing: cell.value.is_none(),
    }
}

pub(super) fn row_view(row: &AppRow) -> MonAppRow {
    let cells: Vec<MonCell> = row.cells.iter().map(cell_view).collect();
    MonAppRow {
        id: row.id.as_str().into(),
        name: row.name.as_str().into(),
        note: row.note.as_str().into(),
        tone: row.status.tone().into(),
        status: row.status.word().into(),
        cells: ModelRc::new(VecModel::from(cells)),
    }
}

/// The headers, with the sorted one marked.
pub(super) fn column_views(sort: (Column, Direction)) -> Vec<MonColumn> {
    COLUMNS
        .iter()
        .map(|column| MonColumn {
            id: column.id().into(),
            label: column.label().into(),
            tip: column.tip().into(),
            sort: if *column == sort.0 {
                sort.1.word().into()
            } else {
                Default::default()
            },
        })
        .collect()
}

#[cfg(test)]
mod tests;
