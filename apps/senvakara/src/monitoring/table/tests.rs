//! Tests of the All apps table: what a cell says and how the rows are ordered.

use senvakara_app::monitoring::AppRecord;

use super::*;

fn summary(name: &str, cpu: Option<f64>, memory: Option<u64>) -> AppSummary {
    AppSummary {
        app: AppRecord {
            id: format!("app-{name}"),
            name: name.to_string(),
            component_count: 1,
            created_at: String::new(),
            updated_at: String::new(),
        },
        cpu_percent: cpu,
        memory_bytes: memory,
        measured: u32::from(cpu.is_some() || memory.is_some()),
        approximate: false,
        reason: None,
    }
}

fn names(rows: &[AppRow]) -> Vec<&str> {
    rows.iter().map(|row| row.name.as_str()).collect()
}

fn rows() -> Vec<AppRow> {
    const GIB: u64 = 1 << 30;
    vec![
        AppRow::of(&summary("blog", Some(3.5), Some(4 * GIB)), Status::Fine, 0),
        AppRow::of(&summary("shop", Some(182.0), Some(GIB)), Status::Problem, 0),
        AppRow::of(&summary("landing", None, None), Status::Unknown, 0),
        AppRow::of(&summary("api", Some(41.2), Some(2 * GIB)), Status::Fine, 0),
    ]
}

#[test]
fn sorting_by_cpu_puts_the_heaviest_app_first_and_the_one_without_data_last() {
    let mut rows = rows();
    sort_rows(&mut rows, Column::Cpu, Direction::Descending);
    assert_eq!(names(&rows), ["shop", "api", "blog", "landing"]);
    sort_rows(&mut rows, Column::Cpu, Direction::Ascending);
    assert_eq!(names(&rows), ["blog", "api", "shop", "landing"]);
}

#[test]
fn sorting_by_memory_orders_by_bytes_and_not_by_the_text_of_the_cell() {
    let mut rows = rows();
    sort_rows(&mut rows, Column::Memory, Direction::Descending);
    assert_eq!(names(&rows), ["blog", "api", "shop", "landing"]);
}

#[test]
fn a_column_nothing_fills_yet_leaves_the_rows_in_name_order() {
    let mut rows = rows();
    sort_rows(&mut rows, Column::Requests, Direction::Descending);
    assert_eq!(names(&rows), ["api", "blog", "landing", "shop"]);
}

#[test]
fn sorting_by_status_shows_problems_first() {
    let mut rows = rows();
    sort_rows(&mut rows, Column::Status, Direction::Ascending);
    assert_eq!(names(&rows), ["shop", "landing", "api", "blog"]);
}

#[test]
fn sorting_by_name_goes_both_ways() {
    let mut rows = rows();
    sort_rows(&mut rows, Column::Name, Direction::Descending);
    assert_eq!(names(&rows), ["shop", "landing", "blog", "api"]);
}

#[test]
fn a_second_click_on_a_header_turns_the_order_around() {
    let first = next_sort((Column::Name, Direction::Ascending), Column::Cpu);
    assert_eq!(first, (Column::Cpu, Direction::Descending));
    assert_eq!(
        next_sort(first, Column::Cpu),
        (Column::Cpu, Direction::Ascending)
    );
    assert_eq!(
        next_sort(first, Column::Name),
        (Column::Name, Direction::Ascending)
    );
}

#[test]
fn a_measured_app_shows_its_numbers_as_the_hosts_tools_write_them() {
    let row = AppRow::of(
        &summary("shop", Some(182.04), Some(1_610_612_736)),
        Status::Fine,
        0,
    );
    let cpu = &row.cells[1];
    assert_eq!((cpu.text.as_str(), cpu.value), ("182.0 %", Some(182.04)));
    assert_eq!(row.cells[2].text, "1.5 GiB");
    assert_eq!(row.note, "");
}

#[test]
fn an_app_with_no_data_says_why_and_shows_no_number() {
    let mut hosted = summary("landing", None, None);
    hosted.reason = Some("No component on a host to measure".into());
    let row = AppRow::of(&hosted, Status::Unknown, 0);
    assert_eq!(row.note, "No component on a host to measure.");
    // Open alerts are counted from the inbox, so that cell has a value; the rest have none.
    for cell in &row.cells[1..] {
        assert_eq!(cell.text, "Not available");
        assert_eq!(cell.value, None);
    }
    let view = row_view(&row);
    assert_eq!(view.status, "No data");
    assert_eq!(view.note, "No component on a host to measure.");
}

#[test]
fn every_reason_of_the_backend_reaches_the_row() {
    for reason in [
        "Live values are read only while Monitoring is open",
        "No reading yet",
        "1 of 2 components measured",
        "CPU needs a second reading",
        "Resource use per service needs cgroup v2; this host runs cgroup v1",
    ] {
        let mut one = summary("shop", None, Some(10));
        one.reason = Some(reason.into());
        let row = AppRow::of(&one, Status::Unknown, 0);
        assert_eq!(row.note, format!("{reason}."));
    }
}

#[test]
fn an_approximate_sum_is_marked_as_one() {
    let mut one = summary("worker", Some(5.0), Some(10));
    one.approximate = true;
    let row = AppRow::of(&one, Status::Fine, 0);
    assert!(row.note.contains("approximate"), "{}", row.note);
}

#[test]
fn open_alerts_are_counted_and_the_columns_of_later_tasks_say_what_they_wait_for() {
    let row = AppRow::of(&summary("shop", Some(1.0), Some(1)), Status::Fine, 2);
    let reason = |column: Column| {
        let index = COLUMNS[2..]
            .iter()
            .position(|other| *other == column)
            .expect("a cell column");
        row.cells[index].reason.as_str()
    };
    assert_eq!(reason(Column::Alerts), "");
    assert_eq!(
        (row.cells[0].text.as_str(), row.cells[0].value),
        ("2", Some(2.0)),
        "open alerts are a count, and sort as one"
    );
    assert_eq!(reason(Column::Requests), "needs access logs");
    assert_eq!(reason(Column::ErrorRate), "needs access logs");
    assert_eq!(reason(Column::Slowest), "needs access logs");
    assert_eq!(reason(Column::Uptime), "needs the hub");
    assert_eq!(reason(Column::Errors), "needs the hub");
    assert_eq!(reason(Column::Deploy), "no provider connected");
    assert_eq!(row.cells.len(), COLUMNS.len() - 2);
}

#[test]
fn what_the_hub_said_fills_the_uptime_and_errors_columns_and_no_other() {
    let plain = AppRow::of(&summary("shop", Some(1.0), Some(1)), Status::Fine, 0);
    let row = plain.clone().with_hub(
        Cell::of(0.0, "Up".to_string()),
        Cell::missing("no error project"),
    );
    let place = |column: Column| {
        COLUMNS[2..]
            .iter()
            .position(|other| *other == column)
            .expect("a cell column")
    };
    let uptime = &row.cells[place(Column::Uptime)];
    assert_eq!((uptime.text.as_str(), uptime.value), ("Up", Some(0.0)));
    let errors = &row.cells[place(Column::Errors)];
    assert_eq!(
        (errors.reason.as_str(), errors.value),
        ("no error project", None)
    );
    for (index, cell) in row.cells.iter().enumerate() {
        if index != place(Column::Uptime) && index != place(Column::Errors) {
            assert_eq!(cell, &plain.cells[index]);
        }
    }
}

#[test]
fn the_sorted_header_is_the_only_one_that_says_so() {
    let views = column_views((Column::Memory, Direction::Descending));
    let sorted: Vec<_> = views.iter().filter(|view| !view.sort.is_empty()).collect();
    assert_eq!(sorted.len(), 1);
    assert_eq!(
        (sorted[0].id.as_str(), sorted[0].sort.as_str()),
        ("memory", "descending")
    );
    assert!(views.iter().all(|view| !view.tip.is_empty()));
    let cpu = views.iter().find(|view| view.id == "cpu").expect("cpu");
    assert!(cpu.tip.contains("percent of one core"));
    for column in COLUMNS {
        assert_eq!(Column::from_id(column.id()), Some(column));
    }
}
