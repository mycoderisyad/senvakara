//! Canvas geometry: world units (as stored in the graph) to screen pixels, zoom steps, the
//! curve of a connection and what lies under the pointer. The software renderer cannot scale
//! elements (ADR-028), so every screen position and size is computed here.

/// Size of a node card at zoom 1, in world units.
pub const NODE_W: f32 = 220.0;
pub const NODE_H: f32 = 84.0;
/// Zoom levels the buttons and Ctrl+wheel step through.
pub const ZOOM_STEPS: [f32; 7] = [0.5, 0.67, 0.8, 1.0, 1.25, 1.5, 2.0];
/// Extra room around a curve's bounding box for the stroke.
const STROKE_PAD: f32 = 3.0;

/// Pan (screen pixels) and zoom of the canvas: `screen = pan + world * zoom`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub pan_x: f32,
    pub pan_y: f32,
    pub zoom: f32,
}

impl Default for View {
    fn default() -> Self {
        Self {
            pan_x: 40.0,
            pan_y: 40.0,
            zoom: 1.0,
        }
    }
}

impl View {
    pub fn to_screen(self, x: f32, y: f32) -> (f32, f32) {
        (self.pan_x + x * self.zoom, self.pan_y + y * self.zoom)
    }

    pub fn to_world(self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.pan_x) / self.zoom, (y - self.pan_y) / self.zoom)
    }

    /// Changes the zoom while the world point under (`x`, `y`) stays under it.
    pub fn zoom_at(&mut self, zoom: f32, x: f32, y: f32) {
        let zoom = zoom.clamp(ZOOM_STEPS[0], ZOOM_STEPS[ZOOM_STEPS.len() - 1]);
        let (wx, wy) = self.to_world(x, y);
        self.zoom = zoom;
        self.pan_x = x - wx * zoom;
        self.pan_y = y - wy * zoom;
    }
}

/// The next zoom step in or out from `zoom` (`dir` > 0 zooms in).
pub fn step_zoom(zoom: f32, dir: i32) -> f32 {
    if dir > 0 {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|z| *z > zoom + 0.001)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|z| *z < zoom - 0.001)
            .unwrap_or(ZOOM_STEPS[0])
    }
}

/// A screen rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

/// The screen rectangle of a node at world position (`x`, `y`).
pub fn node_rect(view: &View, x: f32, y: f32) -> Rect {
    let (sx, sy) = view.to_screen(x, y);
    Rect {
        x: sx,
        y: sy,
        w: NODE_W * view.zoom,
        h: NODE_H * view.zoom,
    }
}

/// Where connections leave a node (right edge) and arrive (left edge), in screen pixels.
pub fn out_port(r: &Rect) -> (f32, f32) {
    (r.x + r.w, r.y + r.h / 2.0)
}

pub fn in_port(r: &Rect) -> (f32, f32) {
    (r.x, r.y + r.h / 2.0)
}

/// A curve drawn by one `Path` sized to its own bounding box, so partial rendering can skip
/// curves away from what changed. `commands` are relative to (`x`, `y`) and drawn unscaled
/// (`fit: preserve`). `dash` is how far along the whole curve the drawn piece starts, so a
/// dashed line keeps its pattern when the piece changes.
#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub dash: f32,
    pub commands: String,
}

type Point = (f32, f32);

impl Curve {
    /// The cubic through `p` (start, two controls, end), boxed by its control points, the box
    /// cut to a canvas of `canvas` pixels when given (empty when it is all outside).
    fn cubic(p: [Point; 4], dash: f32, canvas: Option<(f32, f32)>) -> Curve {
        let mut left = p.iter().map(|q| q.0).fold(f32::MAX, f32::min) - STROKE_PAD;
        let mut right = p.iter().map(|q| q.0).fold(f32::MIN, f32::max) + STROKE_PAD;
        let mut top = p.iter().map(|q| q.1).fold(f32::MAX, f32::min) - STROKE_PAD;
        let mut bottom = p.iter().map(|q| q.1).fold(f32::MIN, f32::max) + STROKE_PAD;
        if let Some((w, h)) = canvas {
            (left, top) = (left.max(0.0), top.max(0.0));
            (right, bottom) = (right.min(w).max(left), bottom.min(h).max(top));
        }
        let [a, c1, c2, b] = p.map(|q| (q.0 - left, q.1 - top));
        Curve {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
            dash,
            commands: format!(
                "M {:.1} {:.1} C {:.1} {:.1} {:.1} {:.1} {:.1} {:.1}",
                a.0, a.1, c1.0, c1.1, c2.0, c2.1, b.0, b.1
            ),
        }
    }

    /// Nothing to draw.
    fn none() -> Curve {
        Curve {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            dash: 0.0,
            commands: String::new(),
        }
    }
}

/// Start, controls and end of the S-curve from `a` to `b`.
fn controls(a: Point, b: Point, zoom: f32) -> [Point; 4] {
    let bend = ((b.0 - a.0).abs() / 2.0).max(48.0 * zoom);
    [a, (a.0 + bend, a.1), (b.0 - bend, b.1), b]
}

fn lerp(a: Point, b: Point, t: f32) -> Point {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

/// The two halves of the cubic `p` at `t` (de Casteljau); the point at `t` ends the first.
fn split(p: [Point; 4], t: f32) -> ([Point; 4], [Point; 4]) {
    let (ab, bc, cd) = (
        lerp(p[0], p[1], t),
        lerp(p[1], p[2], t),
        lerp(p[2], p[3], t),
    );
    let (abc, bcd) = (lerp(ab, bc, t), lerp(bc, cd, t));
    let mid = lerp(abc, bcd, t);
    ([p[0], ab, abc, mid], [mid, bcd, cd, p[3]])
}

/// A horizontal S-curve from `a` to `b`. When `b` is left of `a` the curve still leaves to the
/// right and arrives from the left, so the direction stays readable.
pub fn curve(a: Point, b: Point, zoom: f32) -> Curve {
    Curve::cubic(controls(a, b, zoom), 0.0, None)
}

/// `segments + 1` points along the whole curve [`curve`] draws from `a` to `b`, start and end
/// included: what a click is measured against (WF-PROD-11).
pub fn curve_points(a: Point, b: Point, zoom: f32, segments: usize) -> Vec<Point> {
    let p = controls(a, b, zoom);
    let segments = segments.max(1);
    (0..=segments)
        .map(|i| split(p, i as f32 / segments as f32).0[3])
        .collect()
}

/// [`curve`] reduced to the piece a canvas of `w`×`h` pixels shows; an unknown canvas size (0)
/// keeps the whole curve. The software renderer strokes a path's whole length on every
/// repaint that touches it, so a curve running far past the canvas edge would cost its full
/// length on each frame of a drag (WF-IMPL-13).
pub fn visible_curve(a: Point, b: Point, zoom: f32, (w, h): (f32, f32)) -> Curve {
    if w <= 0.0 || h <= 0.0 {
        return curve(a, b, zoom);
    }
    const STEPS: usize = 128;
    let p = controls(a, b, zoom);
    let pad = STROKE_PAD + 8.0;
    let samples: Vec<Point> = (0..=STEPS)
        .map(|i| split(p, i as f32 / STEPS as f32).0[3])
        .collect();
    let inside = |q: &Point| q.0 >= -pad && q.0 <= w + pad && q.1 >= -pad && q.1 <= h + pad;
    let (Some(first), Some(last)) = (
        samples.iter().position(inside),
        samples.iter().rposition(inside),
    ) else {
        return Curve::none();
    };
    let (i0, i1) = (first.saturating_sub(1), (last + 1).min(STEPS));
    let dash = samples[..=i0]
        .windows(2)
        .map(|s| ((s[1].0 - s[0].0).powi(2) + (s[1].1 - s[0].1).powi(2)).sqrt())
        .sum();
    let (t0, t1) = (i0 as f32 / STEPS as f32, i1 as f32 / STEPS as f32);
    let head = split(p, t1).0;
    let piece = if t1 > 0.0 {
        split(head, t0 / t1).1
    } else {
        head
    };
    Curve::cubic(piece, dash, Some((w, h)))
}

/// Grid lines every 96 world units across a canvas of `w`×`h` pixels: the x of each vertical
/// line and the y of each horizontal one. They are drawn as thin rectangles, which cost only
/// the pixels a repaint touches, where one path would be rasterized whole on every frame.
pub fn grid(view: &View, w: f32, h: f32) -> (Vec<f32>, Vec<f32>) {
    let step = 96.0 * view.zoom;
    if step < 8.0 || w <= 0.0 || h <= 0.0 {
        return (Vec::new(), Vec::new());
    }
    let lines = |start: f32, end: f32| {
        let mut at = start.rem_euclid(step);
        let mut out = Vec::new();
        while at < end {
            out.push(at.floor());
            at += step;
        }
        out
    };
    (lines(view.pan_x, w), lines(view.pan_y, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_and_world_coordinates_round_trip() {
        let view = View {
            pan_x: 30.0,
            pan_y: -10.0,
            zoom: 1.5,
        };
        let (sx, sy) = view.to_screen(100.0, 40.0);
        assert_eq!((sx, sy), (180.0, 50.0));
        assert_eq!(view.to_world(sx, sy), (100.0, 40.0));
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let mut view = View::default();
        let before = view.to_world(400.0, 300.0);
        view.zoom_at(1.5, 400.0, 300.0);
        let after = view.to_world(400.0, 300.0);
        assert!((before.0 - after.0).abs() < 0.01 && (before.1 - after.1).abs() < 0.01);
        view.zoom_at(9.0, 0.0, 0.0);
        assert_eq!(view.zoom, 2.0);
    }

    #[test]
    fn zoom_steps_stop_at_both_ends() {
        assert_eq!(step_zoom(1.0, 1), 1.25);
        assert_eq!(step_zoom(1.0, -1), 0.8);
        assert_eq!(step_zoom(2.0, 1), 2.0);
        assert_eq!(step_zoom(0.5, -1), 0.5);
        // A zoom between steps goes to the neighbouring step.
        assert_eq!(step_zoom(0.9, 1), 1.0);
    }

    #[test]
    fn nodes_scale_with_the_zoom_and_are_hit_where_drawn() {
        let view = View {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 0.5,
        };
        let r = node_rect(&view, 200.0, 100.0);
        assert_eq!((r.x, r.y, r.w, r.h), (100.0, 50.0, 110.0, 42.0));
        assert!(r.contains(105.0, 60.0));
        assert!(!r.contains(99.0, 60.0));
        assert_eq!(out_port(&r), (210.0, 71.0));
        assert_eq!(in_port(&r), (100.0, 71.0));
    }

    #[test]
    fn a_curve_sits_in_its_own_box() {
        let c = curve((100.0, 50.0), (300.0, 150.0), 1.0);
        assert_eq!((c.x, c.y), (97.0, 47.0));
        assert_eq!((c.w, c.h), (206.0, 106.0));
        assert!(c.commands.starts_with("M 3.0 3.0 C 103.0 3.0"));
        // Backwards: the box widens to hold the bends.
        let back = curve((300.0, 50.0), (100.0, 50.0), 1.0);
        assert!(back.x < 100.0 && back.x + back.w > 300.0);
    }

    #[test]
    fn the_grid_follows_pan_and_zoom() {
        let view = View {
            pan_x: 10.0,
            pan_y: 0.0,
            zoom: 1.0,
        };
        let (xs, ys) = grid(&view, 200.0, 100.0);
        assert_eq!(xs, [10.0, 106.0]);
        assert_eq!(ys, [0.0, 96.0]);
        let tiny = View { zoom: 0.05, ..view };
        assert_eq!(grid(&tiny, 200.0, 100.0), (vec![], vec![]));
    }

    #[test]
    fn a_curve_is_cut_to_the_piece_the_canvas_shows() {
        let canvas = (400.0, 300.0);
        let whole = curve((100.0, 50.0), (900.0, 250.0), 1.0);
        let cut = visible_curve((100.0, 50.0), (900.0, 250.0), 1.0, canvas);
        // Starts where the whole curve starts, and the box stays inside the canvas.
        assert_eq!((cut.x, cut.y, cut.dash), (whole.x, whole.y, 0.0));
        assert!(cut.commands.starts_with("M 3.0 3.0 C "));
        assert_eq!(cut.x + cut.w, 400.0);
        assert!(cut.h < whole.h);
        // Coming in from the left: the piece starts further along, and says how far.
        let left = visible_curve((-300.0, 50.0), (200.0, 60.0), 1.0, canvas);
        assert_eq!(left.x, 0.0);
        // Its commands are relative to the cut box: the end is at (200, 60) on the canvas.
        assert!(left
            .commands
            .ends_with(&format!("200.0 {:.1}", 60.0 - left.y)));
        assert!(left.dash > 280.0 && left.dash < 300.0, "{}", left.dash);
        assert!(left.w < 215.0);
        // All outside: nothing to draw; unknown canvas size: the whole curve.
        assert_eq!(
            visible_curve((500.0, 50.0), (900.0, 60.0), 1.0, canvas).w,
            0.0
        );
        assert_eq!(
            visible_curve((100.0, 50.0), (900.0, 250.0), 1.0, (0.0, 0.0)),
            whole
        );
    }

    #[test]
    fn a_piece_of_a_curve_lies_on_the_curve() {
        let p = controls((0.0, 0.0), (300.0, 120.0), 1.0);
        let piece = split(split(p, 0.75).0, 0.25 / 0.75).1;
        let on = |t: f32| split(p, t).0[3];
        let (a, b) = (on(0.25), on(0.75));
        assert!((piece[0].0 - a.0).abs() < 1e-3 && (piece[0].1 - a.1).abs() < 1e-3);
        assert!((piece[3].0 - b.0).abs() < 1e-3 && (piece[3].1 - b.1).abs() < 1e-3);
    }
}
