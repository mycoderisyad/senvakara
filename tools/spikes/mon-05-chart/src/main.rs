//! MON-SPIKE-05 benchmark: a time-series chart under Slint's software renderer, headless.
//!
//! A custom `Platform` hands Slint a `MinimalSoftwareWindow` with `ReusedBuffer` (what the
//! winit software backend uses on Windows once a buffer has been presented: softbuffer's
//! win32 buffer age is 1). Each frame: Rust updates the chart data, then the window renders
//! into a buffer. Nothing is presented; this measures the chart code and the renderer.
//!
//! Commands (release build):
//!   spike-mon-05-chart suite [all|one|other|update|screen|partial|downsample]
//!                                           the matrix of the record, as Markdown rows
//!   spike-mon-05-chart run <mode> <w>x<h> <scale> <charts> <series> <points> <action>
//!   spike-mon-05-chart shot <dir>           PNGs of every mode (quality comparison)
//!   spike-mon-05-chart mem <mode>           private bytes for 8 charts x 8 series x 11,520
//!   spike-mon-05-chart input                hover and drag-to-zoom through pointer events
//!   spike-mon-05-chart zeno | raster | downsample   cost of one step alone
//! Set SPIKE_CPU=n to pin the thread to logical processor n.

mod data;
mod downsample;
mod raster;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    Color, ComponentHandle, Image, LogicalPosition, Model, ModelRc, PhysicalSize, Rgba8Pixel,
    SharedPixelBuffer, SharedString, VecModel,
};

use data::{Series, STEP};
use downsample::{polyline, Vertex, View};

slint::include_modules!();

// ---------------------------------------------------------------------------------------------
// Platform

thread_local! {
    static CURRENT: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

struct BenchPlatform {
    start: Instant,
}

impl Platform for BenchPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        CURRENT.with(|c| *c.borrow_mut() = Some(w.clone()));
        Ok(w)
    }
    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

// ---------------------------------------------------------------------------------------------
// Scenario

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// Axes, grid, labels and legend only: the cost of the text around the plot.
    Labels,
    /// A: one `Path` per series with every sample in its commands string.
    PathRaw,
    /// A: one `Path` per series, min/max per pixel column.
    Path,
    /// B1: Rust draws the plot into an image with the own column-span rasteriser.
    ImageOwn,
    /// B2: Rust draws the plot into an image with zeno strokes.
    ImageZeno,
    /// C: one `Rectangle` per pixel column and series.
    Rects,
    /// B1 drawn twice as wide as the plot, with min/max columns on an absolute time grid;
    /// panning moves the image inside the clipped plot and redraws only when the view leaves
    /// the drawn range or the data changes.
    ImageShift,
    /// B1 with every chart rasterised on its own worker thread; the UI thread only sets the
    /// finished images (SharedPixelBuffer is Send).
    ImageParallel,
}

impl Mode {
    fn parse(s: &str) -> Mode {
        match s {
            "labels" => Mode::Labels,
            "path-raw" => Mode::PathRaw,
            "path" => Mode::Path,
            "img-own" => Mode::ImageOwn,
            "img-zeno" => Mode::ImageZeno,
            "rects" => Mode::Rects,
            "img-shift" => Mode::ImageShift,
            "img-par" => Mode::ImageParallel,
            _ => panic!("unknown mode {s}"),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Mode::Labels => "labels",
            Mode::PathRaw => "path-raw",
            Mode::Path => "path",
            Mode::ImageOwn => "img-own",
            Mode::ImageZeno => "img-zeno",
            Mode::Rects => "rects",
            Mode::ImageShift => "img-shift",
            Mode::ImageParallel => "img-par",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    /// The shared time range moves 3 logical px every frame (all charts).
    Pan,
    /// A new sample arrives on every series of every chart; the window follows "now".
    Update,
    /// Only chart 0 gets a new sample (partial rendering of one chart among several).
    UpdateOne,
    /// The pointer moves 3 px per frame over chart 0: hover read-out only.
    Hover,
    /// Nothing changes.
    Idle,
}

impl Action {
    fn parse(s: &str) -> Action {
        match s {
            "pan" => Action::Pan,
            "update" => Action::Update,
            "update-one" => Action::UpdateOne,
            "hover" => Action::Hover,
            "idle" => Action::Idle,
            _ => panic!("unknown action {s}"),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Action::Pan => "pan",
            Action::Update => "update",
            Action::UpdateOne => "update-one",
            Action::Hover => "hover",
            Action::Idle => "idle",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Scenario {
    mode: Mode,
    plot_w: f32,
    plot_h: f32,
    scale: f32,
    charts: usize,
    series: usize,
    points: usize,
    action: Action,
}

const LINE_WIDTH: f32 = 1.5;
const WARMUP: usize = 20;
const MAX_FRAMES: usize = 300;
const MIN_FRAMES: usize = 10;
const TIME_CAP: Duration = Duration::from_secs(6);

// ---------------------------------------------------------------------------------------------
// One chart

struct Chart {
    series: Vec<Series>,
    title: SharedString,
    ymin: f32,
    ymax: f32,
    paths: Rc<VecModel<SeriesPath>>,
    rects: Rc<VecModel<ColRect>>,
    yticks: Rc<VecModel<Tick>>,
    xticks: Rc<VecModel<Tick>>,
    legend: Rc<VecModel<LegendItem>>,
    image: Image,
    /// Two pixel buffers used in turn: Slint holds one while Rust draws into the other, so
    /// neither is reallocated or copied (SharedPixelBuffer is reference counted).
    buffers: [Option<SharedPixelBuffer<Rgba8Pixel>>; 2],
    flip: usize,
    /// img-shift: absolute pixel column of the cached image's left edge, its seconds per
    /// pixel, and the offset of the view inside it (logical px, <= 0).
    cache_c0: i64,
    cache_dt: f64,
    shift: f32,
    image_w: f32,
}

struct Scratch {
    verts: Vec<Vertex>,
    mask: Vec<u8>,
    cmds: Vec<zeno::Command>,
    cols: Vec<(f32, f32)>,
    text: String,
}

fn color(c: [u8; 3]) -> Color {
    Color::from_rgb_u8(c[0], c[1], c[2])
}

fn clock(t: f64) -> String {
    let s = t.rem_euclid(86400.0) as u64;
    format!("{:02}:{:02}", s / 3600, s / 60 % 60)
}

impl Chart {
    fn new(index: usize, series: usize, points: usize) -> Chart {
        let series: Vec<Series> = (0..series).map(|i| Series::new(i, index, points)).collect();
        let (ymin, ymax) = series[0].range();
        let unit = series[0].unit();
        let title = match series[0].kind {
            data::Kind::Cpu => "CPU",
            data::Kind::Memory => "Memory",
            data::Kind::Network => "Network in",
        };
        let legend = series
            .iter()
            .map(|s| LegendItem {
                name: s.name.clone().into(),
                value: format!(
                    "{:.1}{unit}",
                    s.v.iter().rev().find(|v| !v.is_nan()).unwrap_or(&0.0)
                )
                .into(),
                color: color(s.color),
            })
            .collect::<Vec<_>>();
        Chart {
            title: format!("{title} · chart {index}").into(),
            ymin,
            ymax,
            paths: Rc::new(VecModel::default()),
            rects: Rc::new(VecModel::default()),
            yticks: Rc::new(VecModel::default()),
            xticks: Rc::new(VecModel::default()),
            legend: Rc::new(VecModel::from(legend)),
            image: Image::default(),
            buffers: [None, None],
            flip: 0,
            cache_c0: 0,
            cache_dt: 0.0,
            shift: 0.0,
            image_w: 0.0,
            series,
        }
    }

    fn data(&self) -> ChartData {
        ChartData {
            title: self.title.clone(),
            image: self.image.clone(),
            paths: ModelRc::from(self.paths.clone()),
            rects: ModelRc::from(self.rects.clone()),
            yticks: ModelRc::from(self.yticks.clone()),
            xticks: ModelRc::from(self.xticks.clone()),
            legend: ModelRc::from(self.legend.clone()),
            shift: self.shift,
            image_w: self.image_w,
        }
    }

    fn set_yticks(&self, plot_h: f32) {
        let unit = self.series[0].unit();
        let ticks = (0..5)
            .map(|k| {
                let f = k as f32 / 4.0;
                Tick {
                    pos: plot_h * (1.0 - f),
                    label: format!("{:.0}{unit}", self.ymin + f * (self.ymax - self.ymin)).into(),
                }
            })
            .collect::<Vec<_>>();
        self.yticks.set_vec(ticks);
    }

    /// Time ticks on round hours, about six across the plot. Only rows that change are set.
    fn set_xticks(&self, t0: f64, t1: f64, plot_w: f32) {
        let span = t1 - t0;
        let step = [3600.0, 7200.0, 10800.0, 14400.0, 21600.0, 43200.0]
            .into_iter()
            .find(|s| span / s <= 8.0)
            .unwrap_or(86400.0);
        let mut k = (t0 / step).ceil();
        let mut i = 0;
        while k * step <= t1 {
            let t = k * step;
            let tick = Tick {
                pos: ((t - t0) / span * plot_w as f64) as f32,
                label: clock(t).into(),
            };
            if i < self.xticks.row_count() {
                if self.xticks.row_data(i).as_ref() != Some(&tick) {
                    self.xticks.set_row_data(i, tick);
                }
            } else {
                self.xticks.push(tick);
            }
            i += 1;
            k += 1.0;
        }
        while self.xticks.row_count() > i {
            self.xticks.remove(self.xticks.row_count() - 1);
        }
    }

    fn set_legend_values(&self) {
        let unit = self.series[0].unit();
        for (i, s) in self.series.iter().enumerate() {
            let mut row = self.legend.row_data(i).unwrap();
            let v =
                s.v.iter()
                    .rev()
                    .find(|v| !v.is_nan())
                    .copied()
                    .unwrap_or(0.0);
            row.value = format!("{v:.1}{unit}").into();
            self.legend.set_row_data(i, row);
        }
    }

    /// Redraws the plot for `[t0, t1]`. Returns true when the outer row must be set again
    /// (the image changed).
    fn draw(&mut self, sc: &Scenario, t0: f64, t1: f64, scr: &mut Scratch) -> bool {
        let pw = (sc.plot_w * sc.scale).round() as usize;
        let ph = (sc.plot_h * sc.scale).round() as usize;
        let view = View {
            t0,
            t1,
            w: pw,
            h: ph,
            ymin: self.ymin,
            ymax: self.ymax,
        };
        let lw = LINE_WIDTH * sc.scale;
        self.set_xticks(t0, t1, sc.plot_w);
        match sc.mode {
            Mode::Labels | Mode::ImageParallel => false,
            Mode::Path | Mode::PathRaw => {
                let inv = 1.0 / sc.scale;
                for (i, s) in self.series.iter().enumerate() {
                    polyline(s, &view, sc.mode == Mode::Path, &mut scr.verts);
                    let text = &mut scr.text;
                    text.clear();
                    use std::fmt::Write;
                    let mut first = true;
                    for v in &scr.verts {
                        let cmd = if v.pen && !first { 'L' } else { 'M' };
                        first = false;
                        let _ = write!(text, "{cmd}{:.2} {:.2}", v.x * inv, v.y * inv);
                    }
                    let row = SeriesPath {
                        commands: text.as_str().into(),
                        color: color(s.color),
                    };
                    if i < self.paths.row_count() {
                        self.paths.set_row_data(i, row);
                    } else {
                        self.paths.push(row);
                    }
                }
                false
            }
            Mode::ImageOwn | Mode::ImageZeno => {
                self.flip ^= 1;
                let slot = &mut self.buffers[self.flip];
                if slot
                    .as_ref()
                    .is_none_or(|b| b.width() != pw as u32 || b.height() != ph as u32)
                {
                    *slot = Some(SharedPixelBuffer::<Rgba8Pixel>::new(pw as u32, ph as u32));
                }
                let buf = slot.as_mut().unwrap();
                // Not shared any more (Slint dropped it when the other buffer was set), so
                // this does not copy.
                let bytes = buf.make_mut_bytes();
                bytes.fill(0);
                for s in &self.series {
                    polyline(s, &view, true, &mut scr.verts);
                    let c = [s.color[0], s.color[1], s.color[2], 255];
                    if sc.mode == Mode::ImageOwn {
                        raster::spans(bytes, &mut scr.cols, pw, ph, &scr.verts, c, lw);
                    } else {
                        raster::zeno_stroke(
                            bytes,
                            &mut scr.mask,
                            &mut scr.cmds,
                            pw,
                            ph,
                            &scr.verts,
                            c,
                            lw,
                        );
                    }
                }
                self.image = Image::from_rgba8_premultiplied(buf.clone());
                true
            }
            Mode::ImageShift => {
                let dt = (t1 - t0) / pw as f64;
                let col = (t0 / dt).round() as i64;
                let wide = 2 * pw;
                let inside = self.cache_dt == dt
                    && col >= self.cache_c0
                    && col + pw as i64 <= self.cache_c0 + wide as i64;
                if !inside {
                    // View in the middle: half a plot of margin on each side.
                    self.cache_c0 = col - (pw / 2) as i64;
                    self.cache_dt = dt;
                    let view = View {
                        t0: self.cache_c0 as f64 * dt,
                        t1: (self.cache_c0 + wide as i64) as f64 * dt,
                        w: wide,
                        h: ph,
                        ymin: self.ymin,
                        ymax: self.ymax,
                    };
                    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(wide as u32, ph as u32);
                    let bytes = buf.make_mut_bytes();
                    for s in &self.series {
                        polyline(s, &view, true, &mut scr.verts);
                        let c = [s.color[0], s.color[1], s.color[2], 255];
                        raster::spans(bytes, &mut scr.cols, wide, ph, &scr.verts, c, lw);
                    }
                    self.image = Image::from_rgba8_premultiplied(buf);
                    self.image_w = wide as f32 / sc.scale;
                }
                self.shift = -((col - self.cache_c0) as f32) / sc.scale;
                true
            }
            Mode::Rects => {
                let inv = 1.0 / sc.scale;
                let mut n = 0;
                for s in &self.series {
                    polyline(s, &view, true, &mut scr.verts);
                    let c = color(s.color);
                    let rects = &self.rects;
                    raster::for_each_column_span(&scr.verts, pw, lw, |col, top, bottom| {
                        let r = ColRect {
                            x: col as f32 * inv,
                            y: top.max(0.0) * inv,
                            w: inv,
                            h: (bottom.min(ph as f32) - top.max(0.0)).max(0.0) * inv,
                            color: c,
                        };
                        if n < rects.row_count() {
                            rects.set_row_data(n, r);
                        } else {
                            rects.push(r);
                        }
                        n += 1;
                    });
                }
                while self.rects.row_count() > n {
                    self.rects.remove(self.rects.row_count() - 1);
                }
                false
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Harness

struct Harness {
    sc: Scenario,
    ui: Bench,
    win: Rc<MinimalSoftwareWindow>,
    buffer: Vec<PremultipliedRgbaColor>,
    stride: usize,
    charts: Vec<Chart>,
    model: Rc<VecModel<ChartData>>,
    scratch: Scratch,
    span: f64,
    t0: f64,
    hover: Rc<VecModel<LegendItem>>,
}

fn cols_for(sc: &Scenario) -> usize {
    if sc.charts == 1 || sc.plot_w > 1000.0 {
        1
    } else {
        2
    }
}

impl Harness {
    fn new(sc: Scenario) -> Harness {
        let ui = Bench::new().unwrap();
        let win = CURRENT
            .with(|c| c.borrow_mut().take())
            .expect("window adapter");
        win.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: sc.scale,
        });
        let cols = cols_for(&sc);
        let rows = sc.charts.div_ceil(cols);
        ui.set_cols(cols as i32);
        ui.set_plot_w(sc.plot_w);
        ui.set_plot_h(sc.plot_h);
        let cell_w = ui.get_cell_w();
        let cell_h = ui.get_cell_h();
        let lw = 8.0 + cols as f32 * (cell_w + 8.0);
        let lh = 8.0 + rows as f32 * (cell_h + 8.0);
        let pw = (lw * sc.scale).ceil() as u32;
        let ph = (lh * sc.scale).ceil() as u32;
        win.set_size(PhysicalSize::new(pw, ph));
        ui.show().unwrap();

        // Data: two visible spans, so panning back half a span stays inside the data.
        let charts: Vec<Chart> = (0..sc.charts)
            .map(|i| Chart::new(i, sc.series, sc.points * 2))
            .collect();
        for c in &charts {
            c.set_yticks(sc.plot_h);
        }
        let span = sc.points as f64 * STEP;
        let end = (sc.points * 2) as f64 * STEP;
        let model = Rc::new(VecModel::from(
            charts.iter().map(|c| c.data()).collect::<Vec<_>>(),
        ));
        ui.set_charts(ModelRc::from(model.clone()));
        let hover = Rc::new(VecModel::default());
        ui.set_hover_values(ModelRc::from(hover.clone()));
        let mut h = Harness {
            sc,
            ui,
            win,
            buffer: vec![PremultipliedRgbaColor::default(); (pw * ph) as usize],
            stride: pw as usize,
            charts,
            model,
            scratch: Scratch {
                verts: Vec::new(),
                mask: Vec::new(),
                cmds: Vec::new(),
                cols: Vec::new(),
                text: String::new(),
            },
            span,
            t0: end - span,
            hover,
        };
        h.redraw_all(h.charts.len());
        h
    }

    /// Redraws charts `0..n`.
    fn redraw_all(&mut self, n: usize) {
        if self.sc.mode != Mode::ImageParallel {
            for i in 0..n {
                self.redraw_chart(i);
            }
            return;
        }
        let sc = self.sc;
        let (t0, t1) = (self.t0, self.t0 + self.span);
        let pw = (sc.plot_w * sc.scale).round() as usize;
        let ph = (sc.plot_h * sc.scale).round() as usize;
        let lw = LINE_WIDTH * sc.scale;
        let jobs: Vec<(&Vec<Series>, f32, f32)> = self.charts[..n]
            .iter()
            .map(|c| (&c.series, c.ymin, c.ymax))
            .collect();
        let images: Vec<SharedPixelBuffer<Rgba8Pixel>> = std::thread::scope(|scope| {
            let handles: Vec<_> = jobs
                .into_iter()
                .map(|(series, ymin, ymax)| {
                    scope.spawn(move || {
                        let view = View {
                            t0,
                            t1,
                            w: pw,
                            h: ph,
                            ymin,
                            ymax,
                        };
                        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(pw as u32, ph as u32);
                        let bytes = buf.make_mut_bytes();
                        let (mut verts, mut cols) = (Vec::new(), Vec::new());
                        for s in series {
                            polyline(s, &view, true, &mut verts);
                            let c = [s.color[0], s.color[1], s.color[2], 255];
                            raster::spans(bytes, &mut cols, pw, ph, &verts, c, lw);
                        }
                        buf
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (i, buf) in images.into_iter().enumerate() {
            self.charts[i].set_xticks(t0, t1, sc.plot_w);
            self.charts[i].image = Image::from_rgba8_premultiplied(buf);
            self.model.set_row_data(i, self.charts[i].data());
        }
    }

    fn redraw_chart(&mut self, i: usize) {
        let (t0, t1) = (self.t0, self.t0 + self.span);
        if self.charts[i].draw(&self.sc, t0, t1, &mut self.scratch) {
            self.model.set_row_data(i, self.charts[i].data());
        }
    }

    /// Hover read-out at plot x (logical px) of chart 0.
    fn hover_at(&self, x: f32) {
        let t = self.t0 + x as f64 / self.sc.plot_w as f64 * self.span;
        let c = &self.charts[0];
        let unit = c.series[0].unit();
        let rows = c
            .series
            .iter()
            .map(|s| {
                let i = s.index_at(t).min(s.t.len() - 1);
                let v = s.v[i];
                LegendItem {
                    name: format!("{} {}", s.name, clock(s.t[i])).into(),
                    value: if v.is_nan() {
                        "no data".into()
                    } else {
                        format!("{v:.1}{unit}").into()
                    },
                    color: color(s.color),
                }
            })
            .collect::<Vec<_>>();
        if self.hover.row_count() == rows.len() {
            for (i, r) in rows.into_iter().enumerate() {
                self.hover.set_row_data(i, r);
            }
        } else {
            self.hover.set_vec(rows);
        }
        self.ui.set_hover_x(x);
        self.ui.set_hover_on(true);
    }

    /// The Rust side of one frame. Returns the time it took.
    fn step(&mut self, frame: usize) -> Duration {
        let start = Instant::now();
        match self.sc.action {
            Action::Pan => {
                // 3 logical px per frame, back for 150 frames, then forward, and so on.
                let dt = 3.0 / self.sc.plot_w as f64 * self.span;
                let dir = if (frame / 150) % 2 == 0 { -1.0 } else { 1.0 };
                self.t0 += dir * dt;
                self.redraw_all(self.charts.len());
            }
            Action::Update | Action::UpdateOne => {
                let n = if self.sc.action == Action::Update {
                    self.charts.len()
                } else {
                    1
                };
                for i in 0..n {
                    for s in &mut self.charts[i].series {
                        s.push_next();
                    }
                    self.charts[i].cache_dt = 0.0;
                }
                // The window follows the newest sample. For UpdateOne the other charts keep
                // their old window: they are not redrawn (each chart has its own time here).
                let newest = self.charts[0].series[0].t.last().copied().unwrap() + STEP;
                self.t0 = newest - self.span;
                for i in 0..n {
                    self.charts[i].set_legend_values();
                }
                self.redraw_all(n);
            }
            Action::Hover => {
                let x = 20.0 + (frame * 3 % (self.sc.plot_w as usize - 40)) as f32;
                // Through the real input path: TouchArea mouse-x -> hovered callback -> Rust.
                let cell = 8.0;
                self.win.dispatch_event(WindowEvent::PointerMoved {
                    position: LogicalPosition::new(cell + 50.0 + x, cell + 24.0 + 40.0),
                });
            }
            Action::Idle => {}
        }
        start.elapsed()
    }

    /// Renders if needed. Returns (time, drawn, dirty physical pixels).
    fn render(&mut self) -> (Duration, bool, u64) {
        let start = Instant::now();
        slint::platform::update_timers_and_animations();
        let mut area = 0u64;
        let stride = self.stride;
        let buffer = &mut self.buffer;
        let drawn = self.win.draw_if_needed(|r| {
            let region = r.render(buffer, stride);
            area = region
                .iter()
                .map(|(_, s)| s.width as u64 * s.height as u64)
                .sum();
        });
        (start.elapsed(), drawn, area)
    }
}

/// CPU cycles this thread has run (reference/TSC cycles), so time spent waiting for a core
/// while other programs build is not counted.
fn thread_cycles() -> u64 {
    let mut c = 0u64;
    // SAFETY: plain Win32 call on the current thread's pseudo handle.
    unsafe {
        QueryThreadCycleTime(GetCurrentThread(), &mut c);
    }
    c
}

thread_local! {
    static TSC_PER_MS: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// TSC ticks per millisecond, measured once against the wall clock.
fn tsc_per_ms() -> f64 {
    TSC_PER_MS.with(|c| {
        if c.get() == 0.0 {
            // SAFETY: rdtsc has no preconditions on x86_64.
            let a = unsafe { core::arch::x86_64::_rdtsc() };
            let wall = Instant::now();
            std::thread::sleep(Duration::from_millis(300));
            let b = unsafe { core::arch::x86_64::_rdtsc() };
            c.set((b - a) as f64 / (wall.elapsed().as_secs_f64() * 1e3));
        }
        c.get()
    })
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let i = ((v.len() - 1) as f64 * p).round() as usize;
    v[i]
}

struct Stats {
    frames: usize,
    drawn: usize,
    data_med: f64,
    data_p95: f64,
    render_med: f64,
    render_p95: f64,
    total_med: f64,
    total_p95: f64,
    cpu_med: f64,
    cpu_p95: f64,
    cpu_max: f64,
    dirty_med: f64,
    screen_px: u64,
}

fn run(sc: Scenario) -> Stats {
    let tsc = tsc_per_ms();
    let mut h = Harness::new(sc);
    if sc.action == Action::Hover {
        let hh = Rc::new(RefCell::new(None::<f32>));
        let hh2 = hh.clone();
        h.ui.on_hovered(move |i, x| {
            if i == 0 {
                *hh2.borrow_mut() = Some(x);
            }
        });
        // The callback only records x; the read-out is computed right after dispatch, as the
        // real handler would do synchronously.
        let mut total = Vec::new();
        let mut cpu = Vec::new();
        let mut data = Vec::new();
        let mut rend = Vec::new();
        let mut dirty = Vec::new();
        let mut drawn = 0;
        h.render();
        let start = Instant::now();
        let mut frame = 0;
        let warm = WARMUP;
        while frame < warm + MAX_FRAMES && (frame < warm + MIN_FRAMES || start.elapsed() < TIME_CAP)
        {
            let c0 = thread_cycles();
            let mut d = h.step(frame);
            let t = Instant::now();
            if let Some(x) = hh.borrow_mut().take() {
                h.hover_at(x);
            }
            d += t.elapsed();
            let (r, dr, area) = h.render();
            let c1 = thread_cycles();
            if frame >= warm {
                data.push(d.as_secs_f64() * 1e3);
                rend.push(r.as_secs_f64() * 1e3);
                total.push((d + r).as_secs_f64() * 1e3);
                cpu.push((c1 - c0) as f64 / tsc);
                dirty.push(area as f64);
                drawn += dr as usize;
            }
            frame += 1;
        }
        return finish(&h, data, rend, total, cpu, dirty, drawn);
    }

    // First full frame (not counted).
    h.render();
    let mut total = Vec::new();
    let mut cpu = Vec::new();
    let mut data = Vec::new();
    let mut rend = Vec::new();
    let mut dirty = Vec::new();
    let mut drawn = 0;
    let start = Instant::now();
    let mut frame = 0;
    // Slow variants (a frame over 50 ms) get two warm-up frames instead of twenty.
    let probe = Instant::now();
    h.step(0);
    h.render();
    let warm = if probe.elapsed() > Duration::from_millis(50) {
        2
    } else {
        WARMUP
    };
    while frame < warm + MAX_FRAMES && (frame < warm + MIN_FRAMES || start.elapsed() < TIME_CAP) {
        let c0 = thread_cycles();
        let d = h.step(frame);
        let (r, dr, area) = h.render();
        let c1 = thread_cycles();
        if frame >= warm {
            data.push(d.as_secs_f64() * 1e3);
            rend.push(r.as_secs_f64() * 1e3);
            total.push((d + r).as_secs_f64() * 1e3);
            cpu.push((c1 - c0) as f64 / tsc);
            dirty.push(area as f64);
            drawn += dr as usize;
        }
        frame += 1;
    }
    finish(&h, data, rend, total, cpu, dirty, drawn)
}

fn finish(
    h: &Harness,
    mut data: Vec<f64>,
    mut rend: Vec<f64>,
    mut total: Vec<f64>,
    mut cpu: Vec<f64>,
    mut dirty: Vec<f64>,
    drawn: usize,
) -> Stats {
    let frames = total.len();
    Stats {
        frames,
        drawn,
        data_med: pct(&mut data, 0.5),
        data_p95: pct(&mut data, 0.95),
        render_med: pct(&mut rend, 0.5),
        render_p95: pct(&mut rend, 0.95),
        total_med: pct(&mut total, 0.5),
        total_p95: pct(&mut total, 0.95),
        cpu_med: pct(&mut cpu, 0.5),
        cpu_p95: pct(&mut cpu, 0.95),
        cpu_max: pct(&mut cpu, 1.0),
        dirty_med: pct(&mut dirty, 0.5),
        screen_px: h.buffer.len() as u64,
    }
}

fn header() {
    println!(
        "| mode | plot | scale | charts | series | points | action | Rust med | Rust p95 | render med | render p95 | total med | total p95 | thread CPU med | thread CPU p95 | thread CPU max | dirty px (share) | drawn/frames |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
}

fn row(sc: &Scenario, r: &Stats) {
    println!(
        "| {} | {}x{} | {} | {} | {} | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.0} ({:.0} %) | {}/{} |",
        sc.mode.name(),
        sc.plot_w,
        sc.plot_h,
        sc.scale,
        sc.charts,
        sc.series,
        sc.points,
        sc.action.name(),
        r.data_med,
        r.data_p95,
        r.render_med,
        r.render_p95,
        r.total_med,
        r.total_p95,
        r.cpu_med,
        r.cpu_p95,
        r.cpu_max,
        r.dirty_med,
        r.dirty_med / r.screen_px as f64 * 100.0,
        r.drawn,
        r.frames
    );
}

fn run_print(sc: Scenario) {
    let r = run(sc);
    row(&sc, &r);
}

fn sc(
    mode: Mode,
    (plot_w, plot_h): (f32, f32),
    scale: f32,
    charts: usize,
    series: usize,
    points: usize,
    action: Action,
) -> Scenario {
    Scenario {
        mode,
        plot_w,
        plot_h,
        scale,
        charts,
        series,
        points,
        action,
    }
}

/// The matrix of the record. `part` selects one block so a block can be repeated alone.
fn suite(part: &str) {
    use Action::*;
    use Mode::*;
    let small = (900.0, 260.0);
    let large = (1600.0, 420.0);
    header();
    // 1. One chart, panning, every approach.
    if part == "all" || part == "one" {
        for size in [small, large] {
            for scale in [1.0, 1.5] {
                for s in [1, 4, 8] {
                    for p in [5760, 11520] {
                        for mode in [ImageOwn, ImageShift, ImageZeno, Path, PathRaw] {
                            // The slow variants only where they say something new.
                            if matches!(mode, Path | PathRaw | ImageZeno)
                                && (s == 4 || scale == 1.5 && size == large && s == 8)
                            {
                                continue;
                            }
                            run_print(sc(mode, size, scale, 1, s, p, Pan));
                        }
                    }
                }
            }
        }
    }
    // 2. Third way: one Rectangle per pixel column and series; and labels only.
    if part == "all" || part == "other" {
        for size in [small, large] {
            for scale in [1.0, 1.5] {
                for s in [1, 4, 8] {
                    run_print(sc(Rects, size, scale, 1, s, 5760, Pan));
                }
                run_print(sc(Labels, size, scale, 1, 8, 11520, Pan));
            }
        }
    }
    // 3. New samples (auto refresh) and idle, one chart.
    if part == "all" || part == "update" {
        for size in [small, large] {
            for scale in [1.0, 1.5] {
                for mode in [ImageOwn, ImageShift, ImageZeno, Path] {
                    for action in [Update, Idle] {
                        run_print(sc(mode, size, scale, 1, 8, 11520, action));
                    }
                }
            }
        }
    }
    // 4. A screen of charts with a shared time range.
    if part == "all" || part == "screen" {
        for scale in [1.0, 1.5] {
            for charts in [6, 8] {
                for s in [4, 8] {
                    for p in [5760, 11520] {
                        for mode in [Labels, ImageOwn, ImageShift] {
                            if mode == Labels && (s == 4 || p == 5760) {
                                continue;
                            }
                            run_print(sc(mode, small, scale, charts, s, p, Pan));
                        }
                    }
                }
            }
            run_print(sc(ImageShift, large, scale, 4, 8, 11520, Pan));
            run_print(sc(ImageOwn, large, scale, 4, 8, 11520, Pan));
            run_print(sc(ImageParallel, small, scale, 8, 8, 11520, Pan));
            run_print(sc(ImageParallel, small, scale, 6, 8, 11520, Pan));
        }
        // The slow approaches on a screen, once each.
        run_print(sc(Path, small, 1.0, 6, 4, 5760, Pan));
        run_print(sc(ImageZeno, small, 1.0, 6, 4, 5760, Pan));
    }
    // 5. One chart of eight gets a sample, the pointer hovers, nothing changes.
    if part == "all" || part == "partial" {
        for scale in [1.0, 1.5] {
            run_print(sc(ImageParallel, small, scale, 8, 8, 11520, Update));
            for mode in [ImageOwn, ImageShift] {
                for action in [Update, UpdateOne, Hover, Idle] {
                    run_print(sc(mode, small, scale, 8, 8, 11520, action));
                }
            }
        }
    }
    if part == "all" || part == "downsample" {
        downsample_cost();
    }
}

fn downsample_cost() {
    println!();
    println!("| points visible | plot px (physical) | min/max per column: ms per series (med) | vertices out | raw: vertices |");
    println!("|---|---|---|---|---|");
    for &p in &[5760usize, 11520] {
        let s = Series::new(0, 0, p * 2);
        for &w in &[900usize, 1350, 1600, 2400] {
            let view = View {
                t0: p as f64 * STEP,
                t1: 2.0 * p as f64 * STEP,
                w,
                h: 400,
                ymin: 0.0,
                ymax: 100.0,
            };
            let mut out = Vec::new();
            let mut times = Vec::new();
            for _ in 0..200 {
                let t = thread_cycles();
                polyline(&s, &view, true, &mut out);
                times.push((thread_cycles() - t) as f64 / tsc_per_ms());
            }
            let ds = out.len();
            polyline(&s, &view, false, &mut out);
            println!(
                "| {p} | {w} | {:.3} | {ds} | {} |",
                pct(&mut times, 0.5),
                out.len()
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Other commands

fn shot(dir: &str) {
    std::fs::create_dir_all(dir).unwrap();
    for mode in [
        Mode::PathRaw,
        Mode::Path,
        Mode::ImageOwn,
        Mode::ImageZeno,
        Mode::Rects,
    ] {
        for scale in [1.0f32, 1.5] {
            let sc = Scenario {
                mode,
                plot_w: 900.0,
                plot_h: 260.0,
                scale,
                charts: 1,
                series: 4,
                points: 5760,
                action: Action::Idle,
            };
            let mut h = Harness::new(sc);
            h.render();
            let (w, ht) = (h.stride as u32, (h.buffer.len() / h.stride) as u32);
            let mut img = image::RgbaImage::new(w, ht);
            for (i, p) in h.buffer.iter().enumerate() {
                img.put_pixel(
                    i as u32 % w,
                    i as u32 / w,
                    image::Rgba([p.red, p.green, p.blue, 255]),
                );
            }
            let path = format!("{dir}/{}-{}.png", mode.name(), scale);
            img.save(&path).unwrap();
            println!("{path}");
        }
    }
}

/// Cost of the own rasteriser for one series, split into its steps.
fn raster_probe() {
    println!("| series kind | plot (physical) | polyline ms | column spans ms | spans+fill ms | covered px | image alloc ms |");
    println!("|---|---|---|---|---|---|---|");
    for chart in 0..3 {
        let s = Series::new(0, chart, 11520);
        for &(w, h) in &[(900usize, 260usize), (1350, 390), (2400, 630)] {
            let view = View {
                t0: 5760.0 * STEP,
                t1: 11520.0 * STEP,
                w,
                h,
                ymin: s.range().0,
                ymax: s.range().1,
            };
            let mut verts = Vec::new();
            let mut cols = Vec::new();
            let mut buf = vec![0u8; w * h * 4];
            let (mut a, mut b, mut c, mut d) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            let mut px = 0.0;
            for _ in 0..50 {
                let t = thread_cycles();
                polyline(&s, &view, true, &mut verts);
                a.push((thread_cycles() - t) as f64 / tsc_per_ms());
                let t = thread_cycles();
                let mut covered = 0.0;
                raster::for_each_column_span(&verts, w, 1.5, |_, lo, hi| covered += hi - lo);
                b.push((thread_cycles() - t) as f64 / tsc_per_ms());
                px = covered;
                let t = thread_cycles();
                raster::spans(&mut buf, &mut cols, w, h, &verts, [91, 196, 174, 255], 1.5);
                c.push((thread_cycles() - t) as f64 / tsc_per_ms());
                let t = thread_cycles();
                let img = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
                std::hint::black_box(&img);
                d.push((thread_cycles() - t) as f64 / tsc_per_ms());
            }
            println!(
                "| {:?} | {w}x{h} | {:.3} | {:.3} | {:.3} | {px:.0} | {:.3} |",
                s.name,
                pct(&mut a, 0.5),
                pct(&mut b, 0.5),
                pct(&mut c, 0.5),
                pct(&mut d, 0.5)
            );
        }
    }
}

/// Where the time of a zeno stroke goes: join style, vertex count, mask size.
fn zeno_probe() {
    use zeno::{Command, Join, Mask, Point, Stroke};
    println!("| polyline | vertices | join | mask | ms per series (med of 20) |");
    println!("|---|---|---|---|---|");
    let s = Series::new(0, 0, 11520);
    for &(w, h) in &[(900usize, 260usize), (1350, 390)] {
        let view = View {
            t0: 5760.0 * STEP,
            t1: 11520.0 * STEP,
            w,
            h,
            ymin: 0.0,
            ymax: 100.0,
        };
        for ds in [true, false] {
            let mut verts = Vec::new();
            polyline(&s, &view, ds, &mut verts);
            let mut cmds: Vec<Command> = verts
                .iter()
                .map(|v| {
                    let p = Point::new(v.x, v.y);
                    if v.pen {
                        Command::LineTo(p)
                    } else {
                        Command::MoveTo(p)
                    }
                })
                .collect();
            if let Command::LineTo(p) = cmds[0] {
                cmds[0] = Command::MoveTo(p);
            }
            // Same polyline cut into pieces of `n` vertices, each into a mask of its own
            // bounding box (what several Path elements, one per piece, would cost).
            for n in [32usize, 128, 512] {
                let mut times = Vec::new();
                let mut mask = Vec::new();
                for _ in 0..20 {
                    let t = thread_cycles();
                    let mut i = 0;
                    while i + 1 < verts.len() {
                        let piece = &verts[i..(i + n + 1).min(verts.len())];
                        let (mut x0, mut y0, mut x1, mut y1) =
                            (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                        for v in piece {
                            x0 = x0.min(v.x);
                            y0 = y0.min(v.y);
                            x1 = x1.max(v.x);
                            y1 = y1.max(v.y);
                        }
                        let (ox, oy) = ((x0 - 2.0).floor(), (y0 - 2.0).floor());
                        let (pw, ph) = ((x1 - ox + 3.0) as u32, (y1 - oy + 3.0) as u32);
                        let c: Vec<Command> = piece
                            .iter()
                            .enumerate()
                            .map(|(k, v)| {
                                let p = Point::new(v.x - ox, v.y - oy);
                                if k == 0 || !v.pen {
                                    Command::MoveTo(p)
                                } else {
                                    Command::LineTo(p)
                                }
                            })
                            .collect();
                        mask.clear();
                        mask.resize((pw * ph) as usize, 0);
                        Mask::new(&c[..])
                            .size(pw, ph)
                            .style(Stroke::new(1.5 * w as f32 / 900.0))
                            .render_into(&mut mask, None);
                        i += n;
                    }
                    times.push((thread_cycles() - t) as f64 / tsc_per_ms());
                }
                println!(
                    "| {} in pieces of {n} | {} | miter | per piece bbox | {:.2} |",
                    if ds { "min/max per column" } else { "raw" },
                    verts.len(),
                    pct(&mut times, 0.5)
                );
            }
            for (jn, join) in [
                ("miter", Join::Miter),
                ("bevel", Join::Bevel),
                ("round", Join::Round),
            ] {
                let mut mask = vec![0u8; w * h];
                let mut times = Vec::new();
                for _ in 0..20 {
                    let t = thread_cycles();
                    mask.fill(0);
                    let mut st = Stroke::new(1.5 * w as f32 / 900.0);
                    st.join(join);
                    Mask::new(&cmds[..])
                        .size(w as u32, h as u32)
                        .style(st)
                        .render_into(&mut mask, None);
                    times.push((thread_cycles() - t) as f64 / tsc_per_ms());
                }
                println!(
                    "| {} | {} | {jn} | {w}x{h} | {:.2} |",
                    if ds { "min/max per column" } else { "raw" },
                    verts.len(),
                    pct(&mut times, 0.5)
                );
            }
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn K32GetProcessMemoryInfo(
        process: isize,
        counters: *mut ProcessMemoryCounters,
        cb: u32,
    ) -> i32;
}

fn private_mb() -> f64 {
    let mut c = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        ..Default::default()
    };
    // SAFETY: plain Win32 call with a correctly sized PROCESS_MEMORY_COUNTERS_EX.
    unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
    }
    c.private_usage as f64 / 1048576.0
}

fn mem(mode: Mode, scale: f32) {
    let before = private_mb();
    let mut sc = Scenario {
        mode,
        plot_w: 900.0,
        plot_h: 260.0,
        scale,
        charts: 8,
        series: 8,
        points: 11520,
        action: Action::Pan,
    };
    // Data alone, to separate it from what the drawing approach adds.
    let data_only: Vec<Chart> = (0..8).map(|i| Chart::new(i, 8, 11520 * 2)).collect();
    let with_data = private_mb();
    drop(data_only);
    sc.action = Action::Pan;
    let mut h = Harness::new(sc);
    h.render();
    let first = private_mb();
    for f in 0..20 {
        h.step(f);
        h.render();
    }
    let after = private_mb();
    println!(
        "mode {} scale {}: before {:.1} MB, data of 8x8x23040 samples +{:.1} MB, after first frame {:.1} MB, after 20 pan frames {:.1} MB (window buffer {:.1} MB)",
        mode.name(),
        scale,
        before,
        with_data - before,
        first,
        after,
        (h.buffer.len() * 4) as f64 / 1048576.0
    );
}

fn input_check() {
    let sc = Scenario {
        mode: Mode::ImageOwn,
        plot_w: 900.0,
        plot_h: 260.0,
        scale: 1.5,
        charts: 2,
        series: 4,
        points: 5760,
        action: Action::Idle,
    };
    let h = Harness::new(sc);
    let hovered = Rc::new(RefCell::new(Vec::new()));
    let zoomed = Rc::new(RefCell::new(Vec::new()));
    let hv = hovered.clone();
    h.ui.on_hovered(move |i, x| hv.borrow_mut().push((i, x)));
    let zm = zoomed.clone();
    h.ui.on_zoomed(move |i, a, b| zm.borrow_mut().push((i, a, b)));
    let mut h = h;
    h.render();
    // Plot of chart 0 starts at window (8 + 50, 8 + 24) logical.
    let (ox, oy) = (58.0, 32.0);
    h.win.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(ox + 300.0, oy + 100.0),
    });
    let (_, _, hover_area) = h.render();
    h.win.dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(ox + 450.0, oy + 100.0),
        button: PointerEventButton::Left,
    });
    for x in [500.0, 550.0, 600.0] {
        h.win.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(ox + x, oy + 120.0),
        });
    }
    let (t_drag, _, drag_area) = h.render();
    h.win.dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(ox + 600.0, oy + 120.0),
        button: PointerEventButton::Left,
    });
    h.render();
    println!(
        "hovered callbacks: {:?}",
        &hovered.borrow()[..hovered.borrow().len().min(6)]
    );
    println!("dirty px after a hover move (no Rust read-out set): {hover_area}");
    println!(
        "drag band frame: {:.3} ms, dirty px {drag_area}",
        t_drag.as_secs_f64() * 1e3
    );
    for &(i, a, b) in zoomed.borrow().iter() {
        let ta = h.t0 + a as f64 / sc.plot_w as f64 * h.span;
        let tb = h.t0 + b as f64 / sc.plot_w as f64 * h.span;
        println!(
            "zoomed: chart {i}, x {a:.1}..{b:.1} px -> {} .. {} ({:.0} min); expected x 450..600",
            clock(ta),
            clock(tb),
            (tb - ta) / 60.0
        );
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn QueryThreadCycleTime(thread: isize, cycles: *mut u64) -> i32;
    fn GetCurrentThread() -> isize;
    fn SetThreadAffinityMask(thread: isize, mask: usize) -> usize;
}

fn main() {
    // SPIKE_CPU=n pins the benchmark thread to logical processor n (the i5-12450H mixes
    // performance and efficiency cores, which otherwise adds scheduler noise).
    if let Some(n) = std::env::var("SPIKE_CPU")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
    {
        // SAFETY: plain Win32 call on the current thread's pseudo handle.
        unsafe {
            SetThreadAffinityMask(GetCurrentThread(), 1usize << n);
        }
    }
    slint::platform::set_platform(Box::new(BenchPlatform {
        start: Instant::now(),
    }))
    .unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("suite") => suite(args.get(1).map(String::as_str).unwrap_or("all")),
        Some("run") => {
            let (w, h) = args[2].split_once('x').unwrap();
            let sc = Scenario {
                mode: Mode::parse(&args[1]),
                plot_w: w.parse().unwrap(),
                plot_h: h.parse().unwrap(),
                scale: args[3].parse().unwrap(),
                charts: args[4].parse().unwrap(),
                series: args[5].parse().unwrap(),
                points: args[6].parse().unwrap(),
                action: Action::parse(&args[7]),
            };
            header();
            run_print(sc);
        }
        Some("shot") => shot(args.get(1).map(String::as_str).unwrap_or("shots")),
        Some("mem") => mem(
            Mode::parse(&args[1]),
            args.get(2).map_or(1.0, |s| s.parse().unwrap()),
        ),
        Some("input") => input_check(),
        Some("downsample") => downsample_cost(),
        Some("zeno") => zeno_probe(),
        Some("raster") => raster_probe(),
        _ => eprintln!("usage: see the comment at the top of src/main.rs"),
    }
}
