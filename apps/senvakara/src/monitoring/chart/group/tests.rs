use std::cell::RefCell;
use std::rc::Rc;

use slint::Model;

use super::super::render::render;
use super::super::units::Unit;
use super::*;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
// 2026-12-11 07:05:09 UTC, 14:05:09 in Jakarta.
const NOW: i64 = 1_796_972_709_000;

/// A group whose jobs are collected instead of drawn on a worker, so a test decides when,
/// and whether, an image comes back.
struct Bench {
    group: Rc<ChartGroup>,
    jobs: Rc<RefCell<Vec<Job>>>,
}

impl Bench {
    fn new(scale: f32) -> Bench {
        let jobs = Rc::new(RefCell::new(Vec::new()));
        let queue = jobs.clone();
        let group = ChartGroup::with(
            Style::for_tests(),
            scale,
            NOW,
            Box::new(|_| 7 * HOUR),
            Box::new(move |job| queue.borrow_mut().push(job)),
        );
        Bench { group, jobs }
    }

    /// A chart with `count` series of one sample per 15 s over the last three hours, laid out
    /// with a plot of 800 by 200 logical pixels.
    fn chart(&self, count: usize) -> i32 {
        let id = self.group.add(ChartSpec {
            title: "CPU".into(),
            unit: Unit::Percent,
            fixed: Some((0.0, 100.0)),
            ..ChartSpec::default()
        });
        self.group.set_series(id, series(count));
        self.group.resized(id, 800.0, 200.0);
        id
    }

    fn take_jobs(&self) -> Vec<Job> {
        std::mem::take(&mut *self.jobs.borrow_mut())
    }

    /// Draw every waiting job and hand the images back; how many were taken.
    fn settle(&self) -> usize {
        let mut taken = 0;
        loop {
            let jobs = self.take_jobs();
            if jobs.is_empty() {
                return taken;
            }
            for job in jobs {
                taken += usize::from(self.group.deliver(render(&job)));
            }
        }
    }

    fn row(&self, id: i32) -> ChartView {
        self.group
            .model()
            .row_data(id as usize)
            .expect("the chart's row")
    }
}

fn series(count: usize) -> Vec<Series> {
    (0..count)
        .map(|index| Series {
            label: format!("core {index}"),
            colour: index,
            interval_ms: 15_000,
            points: (0..720)
                .map(|step| {
                    let at_ms = NOW - 3 * HOUR + step * 15_000;
                    (at_ms, 10.0 * index as f64 + (step % 7) as f64)
                })
                .collect(),
        })
        .collect()
}

#[test]
fn a_chart_asks_for_one_image_once_its_plot_has_a_size() {
    let bench = Bench::new(1.0);
    let id = bench.group.add(ChartSpec::default());
    bench.group.set_series(id, series(2));
    assert!(bench.take_jobs().is_empty(), "no size yet, nothing to draw");

    bench.group.resized(id, 800.0, 200.0);
    bench.group.resized(id, 800.2, 200.0);
    let jobs = bench.take_jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!((jobs[0].need.cols, jobs[0].need.height), (800, 200));

    assert!(bench.group.deliver(render(&jobs[0])));
    let row = bench.row(id);
    assert_eq!(
        row.image.size().width,
        1_600,
        "half a view wider on each side"
    );
    assert!((row.image_width - 1_600.0).abs() < 0.01);
    assert!((row.image_x + 400.0).abs() <= 1.0, "{}", row.image_x);
    assert!(row.y_ticks.row_count() >= 2);
    assert!(row.x_ticks.row_count() >= 2);
    assert!(bench.take_jobs().is_empty(), "the image serves the view");
}

#[test]
fn a_pan_inside_the_image_moves_it_and_draws_nothing() {
    let bench = Bench::new(1.0);
    let id = bench.chart(8);
    bench.settle();
    let before = bench.row(id).image_x;
    for step in 1..=4 {
        bench.group.pan_step(-1);
        let moved = bench.row(id).image_x - before;
        assert!(
            (moved - 80.0 * step as f32).abs() <= 1.0,
            "step {step}: {moved}"
        );
    }
    assert!(bench.take_jobs().is_empty());
}

#[test]
fn a_pan_past_the_image_asks_once_and_shows_the_old_image_shifted_meanwhile() {
    let bench = Bench::new(1.0);
    let id = bench.chart(8);
    bench.settle();
    let first = bench.row(id);
    for _ in 0..7 {
        bench.group.pan_step(-1);
    }
    let jobs = bench.take_jobs();
    assert_eq!(
        jobs.len(),
        1,
        "one worker per chart, however many pans follow"
    );
    let waiting = bench.row(id);
    assert_eq!(waiting.image, first.image, "still the previous image");
    assert!((waiting.image_x - first.image_x - 560.0).abs() <= 1.0);

    // The seventh pan is still inside what the sixth asked for.
    assert!(bench.group.deliver(render(&jobs[0])));
    let after = bench.row(id);
    assert_ne!(after.image, first.image);
    assert!(after.image_x <= 0.0 && after.image_x + after.image_width >= 800.0);
    assert!(bench.take_jobs().is_empty());
}

#[test]
fn a_result_for_a_range_that_changed_meanwhile_is_dropped_and_asked_again() {
    let bench = Bench::new(1.0);
    let id = bench.chart(4);
    let stale = bench.take_jobs();
    assert_eq!(stale.len(), 1);

    bench.group.zoom_step(1);
    assert!(
        bench.take_jobs().is_empty(),
        "the first request is still under way"
    );
    assert!(
        !bench.group.deliver(render(&stale[0])),
        "drawn for another zoom"
    );
    assert_eq!(
        bench.row(id).image.size().width,
        0,
        "nothing stale is shown"
    );

    let fresh = bench.take_jobs();
    assert_eq!(fresh.len(), 1);
    assert!(fresh[0].need.ms_per_px < stale[0].need.ms_per_px);
    assert!(bench.group.deliver(render(&fresh[0])));
    assert!(
        !bench.group.deliver(render(&fresh[0])),
        "an answer nobody waits for"
    );
}

#[test]
fn a_result_is_also_dropped_when_the_data_or_the_size_changed() {
    let bench = Bench::new(1.0);
    let id = bench.chart(2);
    let old_data = bench.take_jobs();
    bench.group.set_series(id, series(3));
    assert!(!bench.group.deliver(render(&old_data[0])));

    let old_size = bench.take_jobs();
    bench.group.resized(id, 640.0, 200.0);
    assert!(!bench.group.deliver(render(&old_size[0])));
    assert_eq!(bench.settle(), 1);
    assert_eq!(bench.row(id).image.size().width, 1_280);
}

#[test]
fn a_drag_on_one_chart_zooms_every_chart_of_the_group() {
    let bench = Bench::new(1.0);
    let (first, second) = (bench.chart(1), bench.chart(1));
    bench.settle();
    let changes = Rc::new(Cell::new(0));
    let counter = changes.clone();
    bench
        .group
        .on_range_changed(move || counter.set(counter.get() + 1));

    // The middle half of the view, dragged right to left.
    bench.group.zoom_drag(second, 600.0, 200.0);
    assert_eq!(bench.group.window(), (NOW - 45 * MINUTE, NOW - 15 * MINUTE));
    assert_eq!(changes.get(), 1);
    let jobs = bench.take_jobs();
    let charts: Vec<i32> = jobs.iter().map(|job| job.chart).collect();
    assert_eq!(charts, [first, second]);
    assert!(!bench.group.range_view().live);

    // Until the new images arrive the old ones are stretched over the new view.
    let stretched = bench.row(first);
    assert!((stretched.image_width - 3_200.0).abs() < 1.0);
}

#[test]
fn the_read_out_names_each_visible_series_at_the_pointer() {
    let bench = Bench::new(1.0);
    let id = bench.chart(3);
    bench.settle();
    bench.group.hover(id, 400.0);
    let row = bench.row(id);
    assert!(row.hover);
    assert_eq!(row.hover_x, 400.0);
    let lines: Vec<(String, String)> = row
        .readout
        .iter()
        .map(|line| (line.label.to_string(), line.value.to_string()))
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].0, "core 0");
    assert!(
        lines.iter().all(|(_, value)| value.ends_with(" %")),
        "{lines:?}"
    );
    // The view ends at 14:05:09, so its middle is 13:35:09; the nearest sample is named.
    assert!(
        row.hover_time.starts_with("Dec 11 13:35:"),
        "{}",
        row.hover_time
    );
    assert!(bench.take_jobs().is_empty(), "a hover draws nothing");

    bench.group.toggle_series(id, 1);
    let row = bench.row(id);
    assert_eq!(row.readout.row_count(), 2);
    assert!(!row.series.row_data(1).expect("the legend entry").shown);
    assert_eq!(
        bench.take_jobs().len(),
        1,
        "the plot is drawn again without it"
    );

    bench.group.hover_end(id);
    assert!(!bench.row(id).hover);
    assert_eq!(bench.row(id).readout.row_count(), 0);
}

#[test]
fn a_live_range_follows_the_clock_by_moving_the_image_and_a_paused_one_is_idle() {
    let bench = Bench::new(1.0);
    let id = bench.chart(2);
    bench.settle();
    let before = bench.row(id).image_x;
    for second in 1..=60 {
        bench.group.tick(NOW + second * 1_000);
    }
    assert!(
        bench.take_jobs().is_empty(),
        "a minute of an hour is inside the image"
    );
    let moved = before - bench.row(id).image_x;
    assert!((moved - 800.0 / 60.0).abs() <= 1.0, "{moved}");

    bench.group.pan_step(-1);
    bench.settle();
    let paused = bench.row(id);
    let changes = Rc::new(Cell::new(0));
    let counter = changes.clone();
    bench
        .group
        .on_range_changed(move || counter.set(counter.get() + 1));
    assert!(!bench.group.tick(NOW + 5 * MINUTE));
    assert!(bench.take_jobs().is_empty());
    assert_eq!(changes.get(), 0, "nothing changed, nobody is told");
    assert_eq!(bench.row(id).image_x, paused.image_x);
}

#[test]
fn auto_refresh_is_reported_to_the_caller_and_new_data_redraws_only_its_chart() {
    let bench = Bench::new(1.0);
    let (first, second) = (bench.chart(1), bench.chart(1));
    bench.settle();
    bench.group.set_refresh(true, 0);
    assert!(!bench.group.tick(NOW + 4_000));
    assert!(bench.group.tick(NOW + 5_000), "five seconds have passed");

    bench.group.set_series(second, series(1));
    let jobs = bench.take_jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].chart, second);
    assert_ne!(jobs[0].chart, first);
}

#[test]
fn beyond_the_limits_plots_get_coarser_instead_of_slower() {
    // Twelve plots of 900 by 260 at scale 1.5 hold 6.3 million pixels.
    let bench = Bench::new(1.5);
    for _ in 0..12 {
        let id = bench.group.add(ChartSpec::default());
        bench.group.set_series(id, series(8));
        bench.group.resized(id, 900.0, 260.0);
    }
    // The first images were asked for while charts were still being added. Once those are
    // in, a zoom asks for all twelve at the resolution the whole group gets.
    bench.settle();
    bench.group.zoom_step(1);
    let jobs = bench.take_jobs();
    assert_eq!(jobs.len(), 12);
    let pixels: usize = jobs.iter().map(|job| job.need.cols * job.need.height).sum();
    assert!(pixels as f32 <= PLOT_PIXEL_BUDGET * 1.01, "{pixels}");
    assert!(jobs[0].need.scale < 1.5 && jobs[0].need.scale >= 1.5 * LOWEST_DETAIL);

    // Sixteen series on one chart cost what eight do: half the columns.
    let crowded = Bench::new(1.0);
    let id = crowded.chart(16);
    let job = crowded.take_jobs().pop().expect("a job");
    assert_eq!(job.need.cols, 400);
    crowded.group.deliver(render(&job));
    assert!(
        (crowded.row(id).image_width - 1_600.0).abs() < 0.01,
        "stretched to the plot"
    );
}

#[test]
fn a_plot_with_nothing_to_draw_says_why() {
    let bench = Bench::new(1.0);
    let id = bench.group.add(ChartSpec {
        title: "Disk I/O".into(),
        empty: "History needs the agent. Install it on this host to see more.".into(),
        ..ChartSpec::default()
    });
    assert!(bench.row(id).empty.starts_with("History needs the agent."));
    assert!(bench
        .row(id)
        .summary
        .starts_with("Disk I/O. History needs the agent."));

    bench.group.set_spec(id, ChartSpec::default());
    assert_eq!(bench.row(id).empty, "No data for this chart yet.");

    bench.group.set_series(id, series(2));
    assert_eq!(bench.row(id).empty, "");
    bench.group.toggle_series(id, 0);
    bench.group.toggle_series(id, 1);
    assert!(bench.row(id).empty.starts_with("Every series is hidden."));
    bench.group.toggle_series(id, 0);

    // The samples cover the last three hours only.
    bench.group.absolute("2026-12-10 08:00", "2026-12-10 09:00");
    assert_eq!(bench.row(id).empty, "No samples in this time range.");
}

#[test]
fn the_time_range_control_shows_what_the_group_does() {
    let bench = Bench::new(1.0);
    let view = bench.group.range_view();
    assert_eq!((view.preset, view.live), (3_600, true));
    assert_eq!(view.summary, "Live, last 1 h");
    assert_eq!(view.presets.row_count(), 7);
    assert_eq!((view.refresh_on, view.refresh_index), (true, 1));
    assert!(view.can_back && !view.can_forward);

    bench.group.preset(900);
    assert_eq!(bench.group.range_view().preset, 900);
    assert_eq!(bench.group.window(), (NOW - 15 * MINUTE, NOW));

    bench.group.absolute("2026-12-11 09:00", "2026-12-11 12:30");
    let view = bench.group.range_view();
    assert_eq!((view.preset, view.live), (0, false));
    assert_eq!(view.summary, "Paused, Dec 11 09:00 to 12:30");
    assert_eq!(view.problem, "");
    assert!(view.can_forward);
    assert_eq!(
        bench.group.data_window().0,
        bench.group.window().0 - 210 * MINUTE
    );

    bench.group.back_to_live();
    let view = bench.group.range_view();
    assert!(view.live);
    assert_eq!(view.summary, "Live, last 3 h 30 min");
}

#[test]
fn an_absolute_entry_that_cannot_be_used_says_why_and_keeps_the_range() {
    let bench = Bench::new(1.0);
    let before = bench.group.window();
    for (from, to, word) in [
        ("soon", "2026-12-11 12:00", "Start: \"soon\" is not a date"),
        ("2026-12-11 09:00", "", "End: Enter a date"),
        ("2026-12-11 12:00", "2026-12-11 09:00", "before the end"),
        ("2027-01-01 00:00", "2027-01-02 00:00", "future"),
    ] {
        bench.group.absolute(from, to);
        let problem = bench.group.range_view().problem;
        assert!(problem.contains(word), "{problem}");
        assert_eq!(bench.group.window(), before);
    }
    bench.group.preset(300);
    assert_eq!(
        bench.group.range_view().problem,
        "",
        "a preset clears the problem"
    );
}

#[test]
fn the_absolute_fields_are_not_rewritten_while_a_live_range_follows_the_clock() {
    let bench = Bench::new(1.0);
    let typed = bench.group.range_view();
    assert_eq!(typed.to_text, "2026-12-11 14:05");
    bench.group.tick(NOW + 10 * MINUTE);
    assert_eq!(bench.group.range_view().to_text, typed.to_text);
    bench.group.pan_step(-1);
    assert_eq!(bench.group.range_view().to_text, "2026-12-11 14:09");
}

#[test]
fn a_result_for_a_group_that_is_gone_is_ignored() {
    let bench = Bench::new(1.0);
    bench.chart(1);
    let job = bench.take_jobs().pop().expect("a job");
    let rendered = render(&job);
    drop(bench);
    deliver_to(rendered);
}
