//! Visible window of a series to a polyline in physical pixels of the plot.
//!
//! When the window holds more samples than the plot has pixel columns, each column keeps four
//! samples: the first, the minimum, the maximum and the last (min/max per column, "M4"). A
//! spike that lasts one sample is therefore always drawn at its full height, and the line
//! between columns joins last to first exactly as the raw data would.

use crate::data::{Series, STEP};

/// Two missing samples in a row (or a NaN) break the line.
const GAP: f64 = 2.5 * STEP;

#[derive(Clone, Copy, Debug)]
pub struct Vertex {
    pub x: f32,
    pub y: f32,
    /// Connected to the previous vertex.
    pub pen: bool,
}

pub struct View {
    pub t0: f64,
    pub t1: f64,
    /// Plot size in physical pixels.
    pub w: usize,
    pub h: usize,
    pub ymin: f32,
    pub ymax: f32,
}

#[derive(Default, Clone, Copy)]
struct Agg {
    col: i64,
    pen: bool,
    first: f32,
    last: f32,
    min: f32,
    max: f32,
    min_i: usize,
    max_i: usize,
}

/// Fills `out` with the polyline of `s` over `view`. `downsample = false` keeps every sample
/// (the "raw" variant used to show what down-sampling saves). Returns the samples read.
pub fn polyline(s: &Series, view: &View, downsample: bool, out: &mut Vec<Vertex>) -> usize {
    out.clear();
    let lo = s.index_at(view.t0).saturating_sub(1);
    let hi = (s.index_at(view.t1) + 1).min(s.t.len());
    let sx = view.w as f64 / (view.t1 - view.t0);
    let sy = (view.h as f32 - 1.0) / (view.ymax - view.ymin);
    let ymap = |v: f32| ((view.ymax - v) * sy + 0.5).clamp(0.0, view.h as f32);
    let mut prev_t = f64::NEG_INFINITY;
    let mut broken = true;

    if !downsample || hi - lo <= view.w {
        for i in lo..hi {
            let v = s.v[i];
            if v.is_nan() {
                broken = true;
                continue;
            }
            let t = s.t[i];
            if t - prev_t > GAP {
                broken = true;
            }
            out.push(Vertex {
                x: ((t - view.t0) * sx) as f32,
                y: ymap(v),
                pen: !broken,
            });
            broken = false;
            prev_t = t;
        }
        return hi - lo;
    }

    let mut agg: Option<Agg> = None;
    let flush = |a: &Agg, out: &mut Vec<Vertex>| {
        let x = a.col as f32 + 0.5;
        let push = |v: f32, pen: bool, out: &mut Vec<Vertex>| {
            let y = ymap(v);
            if let Some(last) = out.last() {
                if pen && last.x == x && last.y == y {
                    return;
                }
            }
            out.push(Vertex { x, y, pen });
        };
        push(a.first, a.pen, out);
        let (m1, m2) = if a.min_i <= a.max_i {
            (a.min, a.max)
        } else {
            (a.max, a.min)
        };
        push(m1, true, out);
        push(m2, true, out);
        push(a.last, true, out);
    };
    for i in lo..hi {
        let v = s.v[i];
        if v.is_nan() {
            broken = true;
            continue;
        }
        let t = s.t[i];
        if t - prev_t > GAP {
            broken = true;
        }
        let col = ((t - view.t0) * sx).floor() as i64;
        match agg.as_mut() {
            Some(a) if a.col == col && !broken => {
                a.last = v;
                if v < a.min {
                    a.min = v;
                    a.min_i = i;
                }
                if v > a.max {
                    a.max = v;
                    a.max_i = i;
                }
            }
            _ => {
                if let Some(a) = agg.as_ref() {
                    flush(a, out);
                }
                agg = Some(Agg {
                    col,
                    pen: !broken,
                    first: v,
                    last: v,
                    min: v,
                    max: v,
                    min_i: i,
                    max_i: i,
                });
            }
        }
        broken = false;
        prev_t = t;
    }
    if let Some(a) = agg.as_ref() {
        flush(a, out);
    }
    hi - lo
}
