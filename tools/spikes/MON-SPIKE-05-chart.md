# MON-SPIKE-05 — Time-series chart under the Slint software renderer

> The throw-away code of this spike (`tools/spikes/mon-NN-*`) was removed from the tree on 2026-12-11 to keep the repository clean. Paths below that point into it are in git history at commit `5bbeb79`. The Sentry envelope fixtures moved to `tools/test-fixtures/sentry-envelopes/`.

Date: 2026-12-11. Slint `=1.19.0` (sources read from the cargo registry), Rust 1.100.0 (MSVC), release build (`opt-level 3`, `lto = false`, `codegen-units 16`, as `own-canvas`). Machine: the owner's PC, 12th Gen Intel Core i5-12450H (8 cores, 12 logical processors, 4 performance + 4 efficiency cores), Windows 11 Pro 10.0.26300.

Question (TASKS.md MON-SPIKE-05): "a chart with several series over a day of samples pans and updates at the frame-rate gate of TESTING.md, or the limit (points, series) is recorded with the down-sampling that keeps it." It decides the design and limits of the chart component of MON-IMPL-16.

**Result: go for a Rust-drawn image (approach B) with min/max per pixel column; no-go for `Path` (A) and for one `Rectangle` per column (C) as the plot.** Points per series are not the limit once down-sampled; the repainted window area is. One chart pans at 60 fps at every size measured. A screen of 6 to 8 charts of 900x260 holds the proposed 30 fps gate at scale 1.0, and only up to about 4 million physical pixels of window at scale 1.5, provided the plot image is moved rather than redrawn while panning and every full redraw runs off the UI thread. A full-screen pan at 60 fps is not reachable with the software renderer on this PC.

## The frame-rate gate

`docs/TESTING.md` has **no explicit frame-rate gate**: §6 "Performance budgets" (lines 79-90) lists RAM, idle CPU, startup, monitoring interval and reconnect only, and `fps` appears there only in measurements. The gates that exist elsewhere:

- "full 120x40 redraw at 30 fps or better" (UI-MIG-02, `docs/TASKS.md:93`) and "30 fps at 1280 px" (UI-MIG-03, `docs/TASKS.md:94`); `docs/TECH_STACK.md:10` calls this "the 30 fps gate (TESTING §9)", whose row is `docs/TESTING.md:153`.
- "canvas idle 0 fps, dragging 50 nodes under 25 % of one core" (WF-IMPL-13, `docs/TASKS.md:186`), measured in `docs/TESTING.md` §10.6 (line 222; budget column at line 230: 25 % of one core while dragging one card).

Proposed for the charts (to be confirmed by the owner and written into TESTING.md by MON-IMPL-16), release build, software renderer, reference PC:

1. **Idle: 0 frames** when nothing changes.
2. **Pan, zoom and hover of the visible Metrics tab: UI-thread work per frame p95 ≤ 33.3 ms** (the 30 fps gate above), with no frame over 50 ms.
3. **A new sample (auto refresh): ≤ 33.3 ms of UI-thread work** on the frame it lands.
4. **One chart alone** (a stat or one panel): ≤ 4.2 ms per frame, which is the 25 % drag budget at 60 frames per second.

## What was run

Crate `tools/spikes/mon-05-chart/` (own empty `[workspace]`, Slint `=1.19.0` with default features, `zeno =0.3.3`, `image 0.25` for PNG output only). Not a workspace member.

- **Headless renderer.** A custom `Platform` gives Slint a `MinimalSoftwareWindow` with `RepaintBufferType::ReusedBuffer`, the type the winit software backend picks on Windows once a buffer has been presented (`i-slint-backend-winit-1.19.0/renderer/sw.rs:114-118` maps buffer age 1 to `ReusedBuffer`; softbuffer's Win32 backend reports age 1 after the first present, `softbuffer-0.4.8/src/backends/win32.rs:308-312`). Per frame: Rust updates the chart data, then `update_timers_and_animations()` and `draw_if_needed(|r| r.render(buffer, stride))` into a `PremultipliedRgbaColor` buffer. **This measures the chart code and Slint's renderer, not winit presentation** (`present_with_damage` / BitBlt) and not the event loop.
- **Times.** "UI-thread CPU" is `QueryThreadCycleTime` of the benchmark thread converted with the TSC rate (measured once against the wall clock), so time spent waiting for a core is not counted. Wall times are in the raw files. 20 warm-up frames (2 for variants slower than 50 ms per frame), then up to 300 frames or 6 s, at least 10. Median, p95 and max per scenario.
- **Data.** Synthetic, one unit per chart: CPU-like (AR(1) noise around a daily curve, busy hours at +45 %, one-sample spikes to 92-100 % with p = 0.003), memory-like (leak ramp, restart every 11 h), bursty network. Gaps: a 40-minute outage every 9 to 10 hours per series and lost single samples (p = 0.002). One sample per 15 s; each series holds twice the visible span (2 x 5,760 or 2 x 11,520) so the view can pan. Colours and sizes from `docs/DESIGN.md` (ground `#1d2033`, hairline `#31344a`, host hues for series), line width 1.5 logical px.
- **Actions.** *pan*: the shared time range moves 3 logical px per frame on every chart (150 frames back, then forward); *update*: one new sample on every series, the view follows "now", legend values change; *update-one*: only chart 0 of 8 gets a sample; *hover*: a `PointerMoved` event 3 px further each frame over chart 0, through the TouchArea and a Rust read-out of the values under the pointer; *idle*: nothing changes.
- **Machine load.** Other agents were building with cargo on the same PC during every run (load samples between 11 % and 94 %). Screen-level scenarios were therefore run three times; tables give the range of the three medians and p95s. Single-chart rows come from one run.

Reproduce (from `tools/spikes/mon-05-chart/`, Git Bash):

```sh
export CARGO_TARGET_DIR=D:/LAIN-LAIN/code/senvakara/target/mon-spikes CARGO_INCREMENTAL=0
cargo build --release
E=$CARGO_TARGET_DIR/release/spike-mon-05-chart.exe
$E suite all     > results/run1-suite.md     # every block below, about 35 min
$E suite screen  > results/run2-screen.md    # repeated twice (runs 2 and 3)
$E suite partial > results/run2-partial.md
$E mem img-own 1.5                            # also img-shift, img-par, path; scale 1.0 or 1.5
$E zeno; $E raster; $E input; $E shot <dir>   # probes, input check, PNGs of every approach
$E run img-shift 900x260 1.5 8 8 11520 pan    # one scenario
```

Raw output of every run is in `tools/spikes/mon-05-chart/results/`.

## Approaches

| Id | What | Notes |
|---|---|---|
| A `path` | One `Path` per series, `commands` string built in Rust from the min/max polyline, `fit: preserve` so commands are logical px of the plot | |
| A `path-raw` | Same with every sample in the string | shows what down-sampling saves |
| B1 `img-own` | Rust rasterises the plot into a `SharedPixelBuffer<Rgba8Pixel>` (premultiplied, transparent background), shown by one `Image`; two buffers used in turn so nothing is reallocated | own column-span rasteriser, no dependency |
| B1 `img-shift` | B1 drawn twice as wide as the plot with min/max columns on an absolute time grid; panning only moves the image inside the clipped plot (`x` of the `Image`), redraw when the view leaves the drawn range or data changes | |
| B1 `img-par` | B1 with each chart rasterised on its own worker thread (`std::thread::scope`); the UI thread only sets the finished images | `SharedPixelBuffer` is `Send` (`i-slint-core-1.19.0/sharedvector.rs:97`) |
| B2 `img-zeno` | Rust strokes the polyline with `zeno` (the rasteriser Slint's software renderer uses for `Path`) and blends the mask into the image | Apache-2.0 OR MIT, already in Slint's tree |
| C `rects` | One `Rectangle` per physical pixel column and series (min/max span), rows updated in place | the "third way" |
| `labels` | Title, axis labels, grid, legend, empty image; no plot | cost of the text and chrome |

Axes, grid lines, tick labels, legend, hover line and read-out, and the drag band are Slint elements in every variant (`ui/bench.slint`).

## Findings from source and docs

1. **The software renderer draws `Path` in 1.19.0, anti-aliased, with stroke width, joins, caps and dashes.** It needs the renderer's `path` feature (`i-slint-renderer-software-1.19.0/Cargo.toml:60`), which its `std` feature turns on (`:65`); `slint`'s `std` enables that (`slint-1.19.0/Cargo.toml:203-205`), and `software-renderer-path` exists for `no_std` (`:201`; docs: "`Path` elements in `no_std` environments requires enabling the `software-renderer-path` feature", <https://releases.slint.dev/1.19.0/docs/slint/guide/backends-and-renderers/backends_and_renderers/#software-renderer>). Without it `draw_path` is empty (`lib.rs:3322-3329`). Paths are rasterised by `zeno` into a coverage mask (always anti-aliased; the `anti-alias` property, `i-slint-compiler-1.19.0/builtin_elements.rs:3328`, is not read by the software renderer), stroke width scaled by the scale factor (`lib.rs:3415-3447`). Docs list one limit: "No `Path` elements with line-by-line rendering" (same page).
2. **A `Path` costs a full parse and a full-size rasterisation on every draw.** A `commands` string is parsed by lyon each time the path is iterated (`i-slint-core-1.19.0/graphics/path.rs:375-388`), and the mask "is always rendered at the full path size" (`i-slint-renderer-software-1.19.0/path.rs:91-97`), even when only part of it is dirty. `Path { for ... }` is not available: path elements are static children, so a model-driven polyline must go through `commands`.
3. **zeno's stroke cost grows faster than the vertex count** (`results/zeno-probe.md`): one min/max polyline of 2,613 vertices into a 900x260 mask takes 26-29 ms, 3,526 vertices into 1350x390 takes 55-63 ms; the same polyline cut into pieces of 32 vertices, each into its own small mask, takes 2.1 and 3.5 ms. Join style changes little.
4. **Images.** Premultiplied RGBA pixels with alpha 0 are skipped and alpha 255 is copied without blending (`draw_functions.rs:268-277`), so a mostly transparent plot image is cheap to compose. Images are drawn at 1:1 when the image has the plot's physical size.
5. **Partial rendering.** With `ReusedBuffer` only the dirty region is redrawn, but a frame keeps at most **3 dirty rectangles** (`i-slint-core-1.19.0/partial_renderer.rs:273`); more are merged. One chart changing repaints that chart only (11 % of an 8-chart window, below); a shared pan of 8 charts repaints 93 % of the window.
6. **Models.** A repeater keeps its instances when the new `ModelRc` is the same pointer (`i-slint-core-1.19.0/model/repeater.rs:940-960`), so a chart's struct row can be replaced (to change its image) without rebuilding its labels, as long as its nested models are kept.
7. **Hover and drag-to-zoom work through a `TouchArea` over the plot** (checked by `input`, `results/input-check.txt`): `changed mouse-x => hovered(mouse-x)` fires on plain pointer moves (no button); `pointer-event` down/up with `PointerEventButton.left` gives the zoom range; the band follows the pointer in pure Slint (`touch.pressed`, `press-x`, `mouse-x`), so Rust hears only the final range. Pointer at x 450 → 600 px of a 24 h view starting 00:00 mapped to 12:00-16:00 (240 min), as expected. A drag-band frame cost 1.1 ms and repainted only the band (87,750 px at scale 1.5).

## Results

All times: UI-thread CPU per frame in ms (median / p95 / max) unless marked.

### Down-sampling (min/max per pixel column)

Each pixel column keeps the first, minimum, maximum and last sample in time order; the line between columns joins last to first. Columns sit on an absolute time grid (column = floor(t / seconds per px)), so a panned image is identical to a fresh one. A NaN or more than 2.5 sample intervals without data breaks the line. From `results/run1-suite.md`:

| Visible samples | Plot px (physical) | ms per series | Vertices out | Vertices without down-sampling |
|---|---|---|---|---|
| 5,760 | 900 | 0.050 | 2,613 | 5,272 |
| 5,760 | 1,350 | 0.055 | 3,526 | 5,272 |
| 5,760 | 2,400 | 0.071 | 4,858 | 5,272 |
| 11,520 | 900 | 0.127 | 3,009 | 10,695 |
| 11,520 | 1,350 | 0.142 | 4,195 | 10,695 |
| 11,520 | 2,400 | 0.141 | 6,568 | 10,695 |

What it preserves: every sample's extreme reaches the image, so a one-sample spike is drawn at full height (screenshots: every spike of the raw `path-raw` image is present in `img-own`), gaps stay gaps, and isolated samples between gaps are drawn as a dot. What it drops: the order of samples inside one pixel column beyond first/min/max/last, which a 1-px column cannot show anyway. Cost: about 0.13-0.15 ms per series for 11,520 samples; the rasteriser after it, not the data, sets the cost.

### Own rasteriser alone (`results/raster-probe.md`, one series, 5,760 visible)

| Series | Plot (physical) | Polyline | Column spans | Spans + fill | New 2x buffer alloc |
|---|---|---|---|---|---|
| CPU (noisy) | 900x260 | 0.074 | 0.050 | 0.64 | 0.28 |
| CPU (noisy) | 1350x390 | 0.099 | 0.069 | 1.30 | 1.05 |
| CPU (noisy) | 2400x630 | 0.093 | 0.095 | 2.17 | 2.87 |
| Memory (smooth) | 1350x390 | 0.090 | 0.067 | 0.34 | 1.07 |

Fill cost follows the pixels the line covers: a noisy CPU series costs 3-4 times a smooth one.

### One chart, panning (`run1-suite.md`, 900x260 logical)

| Approach | Scale | 1 series x 5,760 | 8 series x 5,760 | 8 series x 11,520 |
|---|---|---|---|---|
| img-shift | 1.0 | 0.74 / 0.86 / 3.8 | 0.76 / 1.18 / 10.6 | 0.85 / 1.32 / 15.5 |
| img-own | 1.0 | 1.65 / 2.02 / 2.7 | 5.0 / 8.2 / 12.5 | 7.3 / 14.2 / 16.5 |
| rects | 1.0 | 2.0 / 3.1 / 3.6 | 10.5 / 15.6 / 19.5 | — |
| path | 1.0 | 28.1 / 35.0 / 41.1 | 172 / 233 / 248 | 389 / 731 / 731 |
| path-raw | 1.0 | 28.9 / 39.3 / 55.9 | 220 / 242 / 266 | 619 / 834 / 834 |
| img-zeno | 1.0 | 31.2 / 44.2 / 53.6 | 189 / 227 / 227 | 399 / 460 / 472 |
| img-shift | 1.5 | 1.85 / 2.67 / 12.0 | 1.98 / 2.92 / 29.5 | 1.36 / 1.52 / 23.6 |
| img-own | 1.5 | 5.4 / 7.0 / 7.8 | 12.7 / 25.6 / 32.3 | 11.4 / 16.5 / 22.9 |
| rects | 1.5 | 1.8 / 3.0 / 4.0 | 23.9 / 41.5 / 48.9 | — |
| path | 1.5 | 48.1 / 75.6 / 90.4 | 336 / 385 / 395 | 934 / 1015 / 1015 |
| img-zeno | 1.5 | 70.1 / 83.2 / 101 | 344 / 363 / 363 | 855 / 960 / 960 |

1600x420 logical, 8 series x 11,520: img-shift 1.61 / 2.44 / 3.1 at 1.0 and 5.15 / 7.33 / 8.8 at 1.5; img-own 12.8 / 18.7 / 27.0 and 24.5 / 38.6 / 56.3; path 1,116 ms and img-zeno 1,068 ms at 1.0; rects (5,760) 26.9 / 43.7 and 43.1 / 77.4. The max of img-shift is the frame that redraws its doubled image (every 150 frames in this pan). Labels only: 0.13-0.25 ms per frame.

### One chart: a new sample, and idle (8 series x 11,520)

| Approach | 900x260 @1.0 | 900x260 @1.5 | 1600x420 @1.0 | 1600x420 @1.5 |
|---|---|---|---|---|
| img-own, update | 13.1 / 21.1 | 12.0 / 17.2 | 24.9 / 35.6 | 41.1 / 56.4 |
| img-shift, update (redraws 2x width) | 15.2 / 22.1 | 20.2 / 29.8 | 62.1 / 72.5 | 98.8 / 127 |
| img-zeno, update | 424 | 904 | 2,165 | 2,976 |
| path, update | 484 | 981 | 1,611 | 4,563 |
| every approach, idle | 0 frames drawn of 300 | 0 of 300 | 0 of 300 | 0 of 300 |

### A screen of charts, shared pan (range of the medians and p95 of three runs)

| Screen | Window repainted | labels only | img-shift | img-par | img-own |
|---|---|---|---|---|---|
| 6 x 900x260, 8 series x 11,520, @1.0 | 1.82 Mpx (92 %) | 2.2-7.6 / 2.7-9.2 | 7.1-17.2 / 9.1-18.4, max 94-219 | 9.0-9.4 / 10.5-11.4 (2 runs) | 47-105 |
| 8 x 900x260, 4 series x 5,760, @1.0 | 2.46 Mpx (93 %) | — | 9.3-13.0 / 13.2-19.6, max 55-80 | — | 25-35 |
| 8 x 900x260, 8 series x 11,520, @1.0 | 2.46 Mpx (93 %) | 3.7-10.4 / 5.4-11.6 | 11.2-25.5 / 14.0-26.7, max 124-304 | 16.1 / 21.1 (2 runs) | 72-150 |
| 4 x 1600x420, 8 series x 11,520, @1.0 | 3.18 Mpx (95 %) | — | 9.9-24.4 / 12.3-25.8, max 16-27 | — | 56-158 |
| 6 x 900x260, 8 series x 11,520, @1.5 | 4.10 Mpx (92 %) | 3.7-10.2 / 4.4-11.1 | 14.0-16.5 / 16.6-24.4, max 175-218 | 18.3-31.3 / 25.3-45.1 (2 runs) | 59-120 |
| 8 x 900x260, 8 series x 11,520, @1.5 | 5.54 Mpx (93 %) | 7.1-14.1 / 9.8-15.5 | 20.3-25.0 / 24.4-30.2, max 252-291 | 24.2-29.1 / 32.6-36.9 (2 runs) | 92-154 |
| 8 x 900x260, 8 series x 5,760, @1.5 | 5.54 Mpx (93 %) | — | 21.6-31.9 / 26.9-40.1, max 157-367 | — | 67-105 |
| 4 x 1600x420, 8 series x 11,520, @1.5 | 7.17 Mpx (95 %) | — | 23.5-27.1 / 28.8-40.1, max 37-45 | — | 113-147 |
| 6 x 900x260, 4 series x 5,760, @1.0: `path` / `img-zeno` (2 runs) | 1.78 Mpx | — | path 455-512 per frame | img-zeno 441-539 | — |

img-par redraws every chart in full on worker threads each frame, so its UI-thread time is the steady cost of composing the screen without a redraw spike; img-shift is cheaper on ordinary frames but redraws all charts on the UI thread when the view leaves the drawn range.

**Rerun on a quiet machine** (`results/run4-screen-quiet.md`, same binary, after the other spikes' builds had ended; one run, by the orchestrator). img-shift, total per frame, median / p95, and the slowest single frame by UI-thread CPU time:

| Screen | img-shift | slowest frame |
|---|---|---|
| 6 x 900x260, 8 series x 11,520, @1.0 | 7.9 / 8.8 | 99 |
| 8 x 900x260, 8 series x 11,520, @1.0 | 8.4 / 11.8 | 99 |
| 4 x 1600x420, 8 series x 11,520, @1.0 | 8.9 / 11.8 | 15 |
| 6 x 900x260, 8 series x 11,520, @1.5 | 17.1 / 24.6 | 300 |
| 8 x 900x260, 8 series x 11,520, @1.5 | 18.0 / 20.9 | 166 |
| 4 x 1600x420, 8 series x 11,520, @1.5 | 21.7 / 23.4 | 27 |

Medians and p95 are at the low end of the loaded runs, so the load did inflate those. The slow single frames stayed (57 to 300 ms on the 900x260 screens), so they are not noise: they are the frames in which img-shift redraws every chart on the UI thread because the view left the drawn range. They break the proposed "no frame over 50 ms" rule, which is why the decision moves full redraws off the UI thread. img-par in this run was slower than before (8 charts @1.0: 41.1 / 70.9; 6 charts @1.0: 24.4 / 28.7), against 16.1 / 21.1 and 9.0-9.4 / 10.5-11.4 under load: its cost depends on how the worker threads are scheduled and was not stable across runs. The variant that combines the two (shift on ordinary frames, off-thread redraw when the range is left) is not built and is the first thing MON-IMPL-16 has to measure.

### One chart of eight changes, hover, idle (8 x 900x260, 8 series x 11,520, three runs)

| Action | @1.0 | Window repainted | @1.5 |
|---|---|---|---|
| update all charts, img-own (UI thread) | 51.6-92.0 / 62.4-107 | 96 % | 113-142 / 137-196 |
| update all charts, img-par (UI thread) | 17.8-25.0 / 21.1-27.7 | 96 % | 27.7-33.8 / 41.6-42.8 (2 runs) |
| update-one, img-own | 8.5-14.7 / 13.3-22.9 | 11 % (one chart) | 20.9-25.6 / 28.0-34.1 |
| update-one, img-shift | 16.8-25.5 / 23.5-33.6 | 11 % | 29.3-46.4 / 42.5-68.5 |
| hover read-out on chart 0 | 0.79-1.29 / 0.98-1.61 | 1 % | 1.23-2.13 / 1.81-2.89 |
| idle | 0 frames drawn of 300, every run | 0 | 0 frames |

### Memory (`results/memory.txt`, 8 charts x 8 series x 23,040 samples)

Process private bytes: 2.2 MB before; the series data adds 20.2 MB (f64 time + f32 value per sample). After 20 pan frames: img-own 47.9 MB at 1.0 and 78.5 MB at 1.5; img-shift 48.0 and 78.4 MB; img-par 43.4 and 64.0 MB; path 38.4 MB at 1.0. Taking away data, base and the window buffer of the harness (10.0 / 22.6 MB), approach B costs **about 1.9 MB per 900x260 chart at 1.0 and 4.2 MB at 1.5** (two plot-sized buffers, or one doubled buffer for img-shift); img-par holds one buffer per chart plus the one being drawn (about 1.4 MB per chart at 1.0). A 1600x420 chart at 1.5 would need 2 x 2400 x 630 x 4 B = 12.1 MB (computed, not measured).

### Quality

PNGs of every approach at 900x260, 4 CPU series, scales 1.0 and 1.5 (`shot` command; inspected, not committed). `path`, `img-zeno` and `img-own` look alike: same stroke weight, every spike at full height, gaps open. The first version of the own rasteriser drew steep segments 1 physical px wide (thinner than `Path`); it now also covers neighbouring columns within half the line width, which made spikes match `Path`. `rects` has no anti-aliasing on the ends and looks thinner on steep segments.

## Decision

**Drawing.** The plot area of a chart is one Slint `Image` whose pixels Rust draws (approach B1, the own column-span rasteriser in `src/raster.rs`, about 200 lines, no dependency). Not `Path`: with a day of samples it costs 28-50 ms for one series and hundreds of ms for a chart, because zeno's cost grows faster than the vertex count and the mask is redrawn in full on every frame the path is dirty. Not one `Rectangle` per column: 2-4 times slower than B1 per chart, no anti-aliasing, thousands of items in the tree (the per-item floor of TESTING §10.6 applies). Not zeno in Rust (B2): same cost as `Path`. `Path` stays fine for fixed decorations.

**Down-sampling rule.** Always reduce a series to min/max per **physical** pixel column (first, min, max, last per column, in time order) before drawing; columns on an absolute time grid; a gap (NaN, or more than 2.5 sample intervals) breaks the line; isolated samples drawn as a dot. When the view holds fewer samples than columns, draw the samples themselves. A spike of one sample is always visible.

**Panning and refresh.**
- Draw each chart image twice as wide as the plot, with the view in the middle, and pan by moving the image (`x` inside a `clip: true` plot). Ordinary pan frames then cost only composition (one chart 0.6-5 ms).
- Every full redraw (view outside the drawn range, zoom, new data) is rasterised **off the UI thread**, one job per chart (`SharedPixelBuffer` is `Send`), and the UI thread only swaps the finished images in. Measured: a full redraw of 8 charts x 8 series takes 52-142 ms on the UI thread but 18-34 ms of UI-thread time when rasterised in parallel. The combination (shift for ordinary frames plus off-thread redraws) was not measured as one variant; its ordinary frames are the img-shift rows and its redraw frames are bounded by the img-par rows.
- Auto refresh: one new sample redraws that chart only (partial rendering repaints 11 % of an 8-chart window).

**Limits that hold the proposed gate on this PC** (UI-thread p95 ≤ 33.3 ms with the design above; single run for one chart, three runs for screens):
- **Series per chart: 8.** **Points per series: not a limit** after down-sampling (11,520 visible samples cost 0.13-0.15 ms per series to reduce); hold the data of the visible range plus one view width on each side.
- **One chart alone** holds 60 fps and the 4.2 ms budget at 900x260 (both scales) and at 1600x420 @1.0 (p95 1.3-2.9 ms); 1600x420 @1.5 has a p95 of 7.3 ms (60 fps, but not the 4.2 ms budget).
- **Charts per screen:** at scale 1.0, **8 charts of 900x260** (p95 14-27 ms with img-shift, 21 ms with img-par) or 4 charts of 1600x420; at scale 1.5, **6 charts of 900x260** (p95 17-24 ms img-shift, 25-45 ms img-par). 8 charts of 900x260 at 1.5 (5.5 Mpx window) are at the edge (p95 24-40 ms across runs) and 4 charts of 1600x420 at 1.5 too (29-40 ms). As a rule: keep the window area repainted by a shared pan under about **4 million physical pixels** (beyond that, paginate or virtualise the Metrics tab), and do not promise 60 fps for a full-screen pan: the labels-and-backgrounds floor alone is 4-14 ms for 8 charts.

**Rust / Slint split of the component (MON-IMPL-16).**
- *Rust* (chart module next to the Metrics controller): series per chart for the visible range plus margins; the shared time range (one owner for every chart of the tab); time ↔ x mapping; min/max per column on the absolute grid; rasterising into a `SharedPixelBuffer<Rgba8Pixel>` on worker threads, with a doubled-width cache per chart and two buffers so none is reallocated per frame; nice ticks and their labels (positions in logical px); the hover read-out (binary search per series at the time under x); zoom from an x range to a time range; scheduling of refresh through the monitoring scheduler (MONITORING.md §5.3).
- *Slint* (`Chart` component): title, y labels, grid lines and x tick labels from small models of `{ pos, label }`; the plot `Rectangle` with `clip: true` holding the `Image` (`x` = shift, `width` = drawn width); legend; hover line and read-out box; the drag band in pure Slint; one `TouchArea` with `changed mouse-x => hovered(x)` and `pointer-event` for the zoom range. Data as one struct per chart whose nested models stay the same `ModelRc` (replacing the struct then keeps the label instances). "Stat with sparkline" and "state bar" (not measured): the sparkline through the same image path at small size, the state bar as a few `Rectangle`s (one per state run).

## Not checked here

- **A real window**: winit presentation (`present_with_damage`, BitBlt of the damaged area), the event loop and vsync. The optional check on a separate Windows desktop with `SLINT_DEBUG_PERFORMANCE=refresh_lazy,console` was not done. Real numbers in the app will be higher by the presentation cost.
- **The combined design** (shifted image plus off-thread redraws) as one variant; only its two halves were measured.
- **A quiet machine**: other agents built with cargo during all runs; medians moved by up to 2.5x between runs (for example 8 charts, labels only: 3.7-10.4 ms). Thread CPU time removes waiting for a core but not contention on a shared physical core or frequency changes. Pinning to one logical processor (`SPIKE_CPU`) did not reduce the noise and was not used for the tables.
- **Real series** from hosts (the data is synthetic), irregular sample times, and the coarser tiers (1 min, 15 min) of MONITORING.md §5.1.
- **Text-heavy variants**: more tick labels, long legends, other fonts and DPI scales than 1.0 and 1.5.
- **Stat with sparkline and the state bar**: not built.
- **The accessibility tree** of a chart drawn as an image (the plot has no per-point items; a text summary or table would be needed).
- **Memory of 1600x420 charts at 1.5** (computed above, not measured) and of the app's own caches.
- **Real mouse input**: hover and drag were driven by `WindowEvent`s dispatched to the headless window, never by the desktop's input.
