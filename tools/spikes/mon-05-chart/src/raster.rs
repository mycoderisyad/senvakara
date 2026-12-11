//! Drawing a polyline into an RGBA (premultiplied) pixel buffer.
//!
//! - `spans` (variant B1, no dependency): the line is reduced to one vertical span per pixel
//!   column (the union of the segment pieces in that column, widened by half the line width)
//!   and each span is filled with anti-aliased ends. Cost is one pass over the columns plus
//!   the pixels actually covered.
//! - `zeno_stroke` (variant B2): zeno strokes the polyline into a coverage mask of the whole
//!   plot, which is then blended. The same rasteriser the software renderer uses for `Path`.

use crate::downsample::Vertex;

/// Calls `emit(column, top, bottom)` once per pixel column the line touches, left to right.
pub fn for_each_column_span(
    verts: &[Vertex],
    w: usize,
    line_width: f32,
    mut emit: impl FnMut(usize, f32, f32),
) {
    let hw = line_width * 0.5;
    let mut cur = i64::MIN;
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;
    let mut add = |c: i64, a: f32, b: f32, ext: f32| {
        if c != cur {
            if cur >= 0 && (cur as usize) < w && lo <= hi {
                emit(cur as usize, lo, hi);
            }
            cur = c;
            lo = f32::INFINITY;
            hi = f32::NEG_INFINITY;
        }
        lo = lo.min(a.min(b) - ext);
        hi = hi.max(a.max(b) + ext);
    };
    let wi = w as i64;
    let mut prev: Option<Vertex> = None;
    for &q in verts {
        if let (Some(p), true) = (prev, q.pen) {
            let dx = q.x - p.x;
            if dx <= 1e-4 {
                add(p.x.floor() as i64, p.y, q.y, hw);
            } else {
                let m = (q.y - p.y) / dx;
                // Thicker vertically where the line is slanted, capped so spikes keep their height.
                let ext = hw * (1.0 + m * m).sqrt().min(1.5);
                let c0 = (p.x.floor() as i64).max(-1);
                let c1 = (q.x.floor() as i64).min(wi);
                for c in c0..=c1 {
                    let xa = p.x.max(c as f32);
                    let xb = q.x.min(c as f32 + 1.0);
                    if xb < xa {
                        continue;
                    }
                    add(c, p.y + m * (xa - p.x), p.y + m * (xb - p.x), ext);
                }
            }
        }
        // The vertex itself, so isolated samples between gaps show as a dot.
        add(q.x.floor() as i64, q.y, q.y, hw);
        prev = Some(q);
    }
    add(i64::MAX, 0.0, 0.0, 0.0);
}

#[inline]
fn blend(px: &mut [u8], c: [u8; 4], cov: u32) {
    // Source-over with premultiplied colour scaled by coverage (0..=256).
    let sa = c[3] as u32 * cov >> 8;
    let inv = 255 - sa;
    for k in 0..3 {
        let s = c[k] as u32 * cov >> 8;
        px[k] = (s + (px[k] as u32 * inv + 127) / 255) as u8;
    }
    px[3] = (sa + (px[3] as u32 * inv + 127) / 255) as u8;
}

/// B1: column spans with anti-aliased ends. `buf` is `w * h * 4` bytes; `cols` is scratch.
///
/// A column is drawn with its own span at full coverage and the spans of its neighbours
/// within half the line width at partial coverage, so steep strokes are as wide as flat ones.
pub fn spans(
    buf: &mut [u8],
    cols: &mut Vec<(f32, f32)>,
    w: usize,
    h: usize,
    verts: &[Vertex],
    color: [u8; 4],
    lw: f32,
) {
    cols.clear();
    cols.resize(w, (f32::INFINITY, f32::NEG_INFINITY));
    for_each_column_span(verts, w, lw, |c, lo, hi| {
        let e = &mut cols[c];
        e.0 = e.0.min(lo);
        e.1 = e.1.max(hi);
    });
    let hw = lw * 0.5;
    let reach = (hw - 0.5).ceil().max(0.0) as usize;
    let hf = h as f32;
    // (weight, top, bottom) of the spans that touch the current column.
    let mut parts: [(f32, f32, f32); 5] = [(0.0, 0.0, 0.0); 5];
    for c in 0..w {
        let mut n = 0;
        let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
        for k in -(reach as isize)..=(reach as isize) {
            let j = c as isize + k;
            if j < 0 || j >= w as isize || n == parts.len() {
                continue;
            }
            let (lo, hi) = cols[j as usize];
            if lo > hi {
                continue;
            }
            let f = if k == 0 {
                1.0
            } else {
                (hw + 0.5 - k.unsigned_abs() as f32).clamp(0.0, 1.0)
            };
            if f <= 0.0 {
                continue;
            }
            parts[n] = (f, lo.max(0.0), hi.min(hf));
            n += 1;
            top = top.min(lo);
            bottom = bottom.max(hi);
        }
        if n == 0 {
            continue;
        }
        let r0 = top.max(0.0).floor() as usize;
        let r1 = (bottom.min(hf).ceil() as usize).min(h);
        for row in r0..r1 {
            let (ra, rb) = (row as f32, row as f32 + 1.0);
            let mut cov = 0.0f32;
            for &(f, a, b) in &parts[..n] {
                let o = (rb.min(b) - ra.max(a)).max(0.0) * f;
                cov = cov.max(o);
            }
            let cov = (cov * 256.0) as u32;
            let i = (row * w + c) * 4;
            if cov >= 256 && color[3] == 255 {
                // Fully covered by an opaque colour: a plain write.
                buf[i..i + 4].copy_from_slice(&color);
            } else if cov > 0 {
                blend(&mut buf[i..i + 4], color, cov);
            }
        }
    }
}

/// B2: zeno stroke into `mask` (scratch, `w * h`), then blended into `buf`.
pub fn zeno_stroke(
    buf: &mut [u8],
    mask: &mut Vec<u8>,
    cmds: &mut Vec<zeno::Command>,
    w: usize,
    h: usize,
    verts: &[Vertex],
    color: [u8; 4],
    lw: f32,
) {
    use zeno::{Command, Mask, Point, Stroke};
    cmds.clear();
    for v in verts {
        let p = Point::new(v.x, v.y);
        cmds.push(if v.pen {
            Command::LineTo(p)
        } else {
            Command::MoveTo(p)
        });
    }
    if cmds.is_empty() {
        return;
    }
    if let Command::LineTo(p) = cmds[0] {
        cmds[0] = Command::MoveTo(p);
    }
    mask.clear();
    mask.resize(w * h, 0);
    Mask::new(&cmds[..])
        .size(w as u32, h as u32)
        .style(Stroke::new(lw))
        .render_into(mask, None);
    for (i, &m) in mask.iter().enumerate() {
        if m != 0 {
            blend(
                &mut buf[i * 4..i * 4 + 4],
                color,
                m as u32 + (m as u32 >> 7),
            );
        }
    }
}
