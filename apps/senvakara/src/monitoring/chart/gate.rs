//! The frame-rate gate of the charts (MON-IMPL-16, proposed by MON-SPIKE-05), measured on the
//! spike's case: 8 series over 48 h of one sample per 15 s, on a screen of 8 charts of 900x260
//! at scale 1.0 and of 6 at scale 1.5.
//!
//! What is timed is the chart's own work: on the UI thread the cost of a pan, a hover, asking
//! for a redraw and taking the images in; on worker threads the drawing. What Slint then spends
//! composing the frame is not in these numbers (MON-SPIKE-05 measured that part).
//!
//! `cargo test -p senvakara monitoring::chart::gate -- --ignored --nocapture` prints the table.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{Model, Rgba8Pixel, SharedPixelBuffer};

use super::group::ChartGroup;
use super::render::{render, Job, Rendered};
use super::units::Unit;
use super::{ChartSpec, Series, Style};

const SAMPLE_MS: i64 = 15_000;
const VIEW_MS: i64 = 48 * 3_600_000;
// A round moment, so the samples sit on the time grid the same way on every run.
const NOW: i64 = 1_796_947_200_000;

/// A CPU-like series as in the spike: noise around a daily curve, a spike of one sample now
/// and then, an outage of 40 minutes every nine and a half hours and a lost sample here and
/// there. It holds `views` times the 48 h view, ending at [`NOW`].
fn cpu_like(index: usize, views: i64) -> Series {
    let count = views * VIEW_MS / SAMPLE_MS;
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(index as u64 + 1);
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut level = 30.0;
    let mut points = Vec::with_capacity(count as usize);
    for step in 0..count {
        let at_ms = NOW - (count - step) * SAMPLE_MS;
        let day = (at_ms % 86_400_000) as f64 / 86_400_000.0;
        let busy = if (0.35..0.75).contains(&day) {
            45.0
        } else {
            0.0
        };
        level = 0.9 * level + 0.1 * (20.0 + 6.0 * index as f64 + busy) + 6.0 * (random() - 0.5);
        let outage = (at_ms / 60_000 + 137 * index as i64) % 570 < 40;
        let value = if outage || random() < 0.002 {
            f64::NAN
        } else if random() < 0.003 {
            92.0 + 8.0 * random()
        } else {
            level.clamp(0.0, 100.0)
        };
        points.push((at_ms, value));
    }
    Series {
        label: format!("core {index}"),
        colour: index,
        interval_ms: SAMPLE_MS,
        points,
    }
}

/// A screen of `charts` charts with 8 series each, showing the last 48 h, and the jobs its
/// group has asked for.
struct Screen {
    group: Rc<ChartGroup>,
    jobs: Rc<RefCell<Vec<Job>>>,
}

impl Screen {
    fn new(charts: usize, scale: f32) -> Screen {
        let jobs = Rc::new(RefCell::new(Vec::new()));
        let queue = jobs.clone();
        let group = ChartGroup::with(
            Style::for_tests(),
            scale,
            NOW,
            Box::new(|_| 0),
            Box::new(move |job| queue.borrow_mut().push(job)),
        );
        group.preset((VIEW_MS / 1000) as i32);
        let series: Vec<Series> = (0..8).map(|index| cpu_like(index, 3)).collect();
        for _ in 0..charts {
            let id = group.add(ChartSpec {
                title: "CPU".into(),
                unit: Unit::Percent,
                fixed: Some((0.0, 100.0)),
                ..ChartSpec::default()
            });
            group.set_series(id, series.clone());
            group.resized(id, 900.0, 260.0);
        }
        Screen { group, jobs }
    }

    fn take_jobs(&self) -> Vec<Job> {
        std::mem::take(&mut *self.jobs.borrow_mut())
    }

    /// Draw what was asked for, one worker thread per chart as the app does, and take the
    /// images in. Returns the wall time of the drawing, the longest single drawing, and the
    /// UI-thread time of taking the images in.
    fn redraw(&self) -> Option<(Duration, Duration, Duration)> {
        let jobs = self.take_jobs();
        if jobs.is_empty() {
            return None;
        }
        let started = Instant::now();
        let images: Vec<Rendered> = std::thread::scope(|scope| {
            let workers: Vec<_> = jobs
                .iter()
                .map(|job| scope.spawn(move || render(job)))
                .collect();
            workers
                .into_iter()
                .filter_map(|worker| worker.join().ok())
                .collect()
        });
        let drawing = started.elapsed();
        let slowest = images
            .iter()
            .map(|image| image.took)
            .max()
            .unwrap_or_default();
        let started = Instant::now();
        for image in images {
            self.group.deliver(image);
        }
        Some((drawing, slowest, started.elapsed()))
    }

    fn settle(&self) {
        while self.redraw().is_some() {}
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// Median, 95th percentile and maximum of `samples`, in milliseconds.
fn spread(samples: &mut [f64]) -> (f64, f64, f64) {
    samples.sort_by(f64::total_cmp);
    let at = |share: f64| samples[((samples.len() - 1) as f64 * share).round() as usize];
    (at(0.5), at(0.95), at(1.0))
}

fn timed(work: impl FnOnce()) -> f64 {
    let started = Instant::now();
    work();
    ms(started.elapsed())
}

#[test]
fn eight_series_over_48_hours_rasterise_within_a_second_in_a_debug_build() {
    // One chart of 900x260 at scale 1.5: an image of 2,700 by 390 pixels from 8 x 11,520
    // visible samples. An optimised build is many times faster; the bound only catches a
    // drawing whose cost has started to follow the number of samples.
    let screen = Screen::new(1, 1.5);
    let jobs = screen.take_jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!((jobs[0].need.cols, jobs[0].need.height), (1_350, 390));
    let rendered = render(&jobs[0]);
    assert_eq!(rendered.pixels.width(), 2_700);
    assert!(
        rendered.took < Duration::from_secs(1),
        "{:?}",
        rendered.took
    );

    // Ten times the samples in the same image must not cost ten times as much.
    let mut dense = jobs[0].clone();
    let longer: Vec<Series> = (0..8).map(|index| cpu_like(index, 30)).collect();
    dense.series = std::sync::Arc::new(longer);
    dense.need.ms_per_px *= 10.0;
    dense.need.first_col /= 10;
    let slower = render(&dense);
    assert!(
        slower.took < rendered.took * 5 + Duration::from_millis(50),
        "{:?} for ten times the samples, {:?} before",
        slower.took,
        rendered.took
    );
}

#[test]
fn an_idle_screen_asks_for_nothing_and_a_pan_inside_the_image_draws_nothing() {
    let screen = Screen::new(8, 1.0);
    screen.settle();
    screen.group.pan_step(-1);
    screen.settle();
    // Paused and settled: time passing changes nothing.
    for second in 1..=30 {
        assert!(!screen.group.tick(NOW + second * 1_000));
    }
    assert!(screen.take_jobs().is_empty());
    for _ in 0..3 {
        screen.group.pan_step(-1);
    }
    assert!(
        screen.take_jobs().is_empty(),
        "three tenths of a view is inside the image"
    );
}

/// Prints the timings of the gate for one screen. Debug build numbers; see the module docs.
fn measure(charts: usize, scale: f32) {
    let screen = Screen::new(charts, scale);
    screen.settle();

    let mut pan = Vec::new();
    let mut ask = Vec::new();
    let (mut drawing, mut slowest, mut taking) = (Vec::new(), Vec::new(), Vec::new());
    let mut redraw = |screen: &Screen| {
        while let Some((wall, longest, take)) = screen.redraw() {
            drawing.push(ms(wall));
            slowest.push(ms(longest));
            taking.push(ms(take));
        }
    };
    // 60 key pans back and 60 forward; every sixth leaves the image and asks for a redraw.
    for direction in [-1, 1] {
        for _ in 0..60 {
            let cost = timed(|| screen.group.pan_step(direction));
            if screen.jobs.borrow().is_empty() {
                pan.push(cost);
            } else {
                ask.push(cost);
            }
            redraw(&screen);
        }
    }
    // A zoom and new data redraw every chart.
    for step in 0..10 {
        ask.push(timed(|| {
            screen.group.zoom_step(if step % 2 == 0 { 1 } else { -1 })
        }));
        redraw(&screen);
    }
    let mut hover: Vec<f64> = (0..300)
        .map(|frame| timed(|| screen.group.hover(0, (frame * 3) as f32)))
        .collect();
    screen.group.hover_end(0);
    let mut idle: Vec<f64> = (1..=300)
        .map(|second| {
            timed(|| {
                let _ = screen.group.tick(NOW + second * 1_000);
            })
        })
        .collect();
    assert!(screen.take_jobs().is_empty(), "idle asks for nothing");
    // Taking an image in frees the one it replaces. A debug build walks every pixel to do
    // that, so it is shown on its own line: it is most of "taking the finished images in".
    let size = screen.group.model().row_data(0).map(|row| row.image.size());
    let size = size.unwrap_or_default();
    let mut freeing: Vec<f64> = (0..20)
        .map(|_| {
            let image = SharedPixelBuffer::<Rgba8Pixel>::new(size.width, size.height);
            timed(|| drop(image))
        })
        .collect();

    println!("\n{charts} charts of 900x260 at scale {scale}, 8 series x 11,520 visible samples (debug build)");
    println!("  what                                        median     p95     max  (ms)");
    let line = |name: &str, samples: &mut Vec<f64>| {
        let (median, p95, max) = spread(samples);
        println!(
            "  {name:<42} {median:>7.2} {p95:>7.2} {max:>7.2}  n={}",
            samples.len()
        );
    };
    line("UI thread: pan inside the image", &mut pan);
    line("UI thread: pan or zoom that asks for images", &mut ask);
    line("UI thread: taking the finished images in", &mut taking);
    line("  of which freeing one replaced image", &mut freeing);
    line("UI thread: hover read-out", &mut hover);
    line("UI thread: clock tick while paused (idle)", &mut idle);
    line("workers: all charts drawn, wall time", &mut drawing);
    line("workers: slowest single chart", &mut slowest);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored --nocapture"]
fn frame_rate_gate_timings_for_a_screen_of_charts() {
    measure(1, 1.0);
    measure(8, 1.0);
    measure(1, 1.5);
    measure(6, 1.5);
}
