//! Drawing into a pixel buffer: lines, fills and marks for a plot, with no Slint type, so it
//! runs on a worker thread and in tests without a window.
//!
//! The buffer is RGBA with 8 bits per channel and the colour already multiplied by its alpha
//! (what `slint::Image::from_rgba8_premultiplied` takes); untouched pixels stay transparent.
//!
//! Anti-aliasing: a series line is anti-aliased along the direction it is cut in, that is by how
//! much of each pixel row its stretch covers in a column, and a line wider than one pixel
//! covers the columns beside a steep stretch in part. Grid, threshold and band edges sit on
//! whole pixels and are not anti-aliased, so they stay crisp.

use super::columns::Spans;

/// A colour with straight (not premultiplied) alpha: red, green, blue, alpha.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rgba(pub(crate) [u8; 4]);

impl Rgba {
    /// The same colour with its alpha scaled by `opacity` (0 to 1).
    pub(crate) fn faded(self, opacity: f32) -> Rgba {
        let [red, green, blue, alpha] = self.0;
        let alpha = (f32::from(alpha) * opacity.clamp(0.0, 1.0)).round() as u8;
        Rgba([red, green, blue, alpha])
    }
}

/// A pixel buffer being drawn into.
pub(crate) struct Canvas<'a> {
    pixels: &'a mut [u8],
    width: usize,
    height: usize,
}

impl<'a> Canvas<'a> {
    /// A canvas over `pixels`, which holds `width * height` RGBA pixels, row by row. A buffer of
    /// another length gives a canvas that draws nothing.
    pub(crate) fn new(pixels: &'a mut [u8], width: usize, height: usize) -> Canvas<'a> {
        let fits = pixels.len() == width * height * 4;
        Canvas {
            pixels,
            width: if fits { width } else { 0 },
            height: if fits { height } else { 0 },
        }
    }

    pub(crate) fn width(&self) -> usize {
        self.width
    }

    pub(crate) fn height(&self) -> usize {
        self.height
    }

    /// The pixel at (`x`, `y`) as it is stored: premultiplied RGBA.
    pub(crate) fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let at = (y * self.width + x) * 4;
        [
            self.pixels[at],
            self.pixels[at + 1],
            self.pixels[at + 2],
            self.pixels[at + 3],
        ]
    }

    /// Lay `colour` over the pixel at (`x`, `y`), covering `coverage` (0 to 1) of it.
    fn blend(&mut self, x: usize, y: usize, colour: Rgba, coverage: f32) {
        let alpha = (f32::from(colour.0[3]) * coverage.clamp(0.0, 1.0)).round() as u32;
        if alpha == 0 || x >= self.width || y >= self.height {
            return;
        }
        let at = (y * self.width + x) * 4;
        let keep = 255 - alpha;
        for channel in 0..3 {
            let over = u32::from(colour.0[channel]) * alpha;
            let under = u32::from(self.pixels[at + channel]) * keep;
            self.pixels[at + channel] = ((over + under + 127) / 255) as u8;
        }
        let under = u32::from(self.pixels[at + 3]) * keep;
        self.pixels[at + 3] = ((255 * alpha + under + 127) / 255) as u8;
    }

    /// Fill the pixels from column `x0` up to `x1` and row `y0` up to `y1` (ends excluded).
    pub(crate) fn fill_rect(&mut self, x0: usize, x1: usize, y0: usize, y1: usize, colour: Rgba) {
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                self.blend(x, y, colour, 1.0);
            }
        }
    }

    /// A horizontal line one pixel high across the canvas at row `y`. With `dash` it is drawn
    /// for that many pixels and left out for as many.
    pub(crate) fn hline(&mut self, y: usize, colour: Rgba, dash: Option<usize>) {
        for x in 0..self.width {
            if dash.is_none_or(|dash| dash == 0 || (x / dash) % 2 == 0) {
                self.blend(x, y, colour, 1.0);
            }
        }
    }

    /// A vertical line one pixel wide down the canvas at column `x`.
    pub(crate) fn vline(&mut self, x: usize, colour: Rgba) {
        for y in 0..self.height {
            self.blend(x, y, colour, 1.0);
        }
    }

    /// The line of one series, `width` pixels thick.
    pub(crate) fn stroke(&mut self, spans: &Spans, width: f32, colour: Rgba) {
        let half = width.max(1.0) / 2.0;
        // What a steep stretch covers of the columns beside it: a 1.5 px line is one column at
        // full strength and a quarter of each neighbour.
        let side = ((width - 1.0) / 2.0).clamp(0.0, 1.0);
        let columns = spans.top.len().min(self.width);
        let stretch = |column: usize| {
            let (top, bottom) = (spans.top[column], spans.bottom[column]);
            (!top.is_nan()).then_some((top - half, bottom + half))
        };
        for x in 0..columns {
            let own = stretch(x);
            let (left, right) = if side > 0.0 {
                (
                    x.checked_sub(1).and_then(stretch),
                    (x + 1 < columns).then(|| stretch(x + 1)).flatten(),
                )
            } else {
                (None, None)
            };
            let bounds = [own, left, right].into_iter().flatten();
            let Some((top, bottom)) = bounds.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) else {
                continue;
            };
            let first = top.floor().max(0.0) as usize;
            let last = (bottom.ceil().max(0.0) as usize).min(self.height);
            for y in first..last {
                let covered = |part: Option<(f32, f32)>| {
                    part.map_or(0.0, |(top, bottom)| {
                        (bottom.min(y as f32 + 1.0) - top.max(y as f32)).clamp(0.0, 1.0)
                    })
                };
                let coverage = covered(own).max(side * covered(left).max(covered(right)));
                self.blend(x, y, colour, coverage);
            }
        }
    }

    /// Fill from the line of a series down to the bottom of the canvas.
    pub(crate) fn fill_under(&mut self, spans: &Spans, colour: Rgba) {
        for (x, bottom) in spans.bottom.iter().enumerate().take(self.width) {
            if bottom.is_nan() {
                continue;
            }
            for y in bottom.ceil().max(0.0) as usize..self.height {
                self.blend(x, y, colour, 1.0);
            }
        }
    }

    /// A filled dot of `radius` pixels around (`x`, `y`), for a sample with no neighbour.
    pub(crate) fn dot(&mut self, x: f32, y: f32, radius: f32, colour: Rgba) {
        let reach = radius.ceil() as i64 + 1;
        let (centre_x, centre_y) = (x.floor() as i64, y.floor() as i64);
        for row in centre_y - reach..=centre_y + reach {
            for column in centre_x - reach..=centre_x + reach {
                if row < 0 || column < 0 {
                    continue;
                }
                let (dx, dy) = (column as f32 + 0.5 - x, row as f32 + 0.5 - y);
                let coverage = radius + 0.5 - (dx * dx + dy * dy).sqrt();
                self.blend(column as usize, row as usize, colour, coverage);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Rgba = Rgba([255, 255, 255, 255]);

    fn spans_of(stretches: &[(f32, f32)]) -> Spans {
        Spans {
            top: stretches.iter().map(|(top, _)| *top).collect(),
            bottom: stretches.iter().map(|(_, bottom)| *bottom).collect(),
            dots: Vec::new(),
        }
    }

    #[test]
    fn an_untouched_canvas_is_transparent_and_a_wrong_buffer_draws_nothing() {
        let mut pixels = vec![0u8; 4 * 3 * 4];
        let canvas = Canvas::new(&mut pixels, 4, 3);
        assert_eq!((canvas.width(), canvas.height()), (4, 3));
        assert_eq!(canvas.pixel(2, 1), [0, 0, 0, 0]);

        let mut short = vec![0u8; 7];
        let mut broken = Canvas::new(&mut short, 4, 3);
        broken.vline(1, WHITE);
        broken.fill_rect(0, 4, 0, 3, WHITE);
        assert!(short.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn colours_are_stored_premultiplied_and_laid_over_what_is_there() {
        let mut pixels = vec![0u8; 4];
        let mut canvas = Canvas::new(&mut pixels, 1, 1);
        canvas.fill_rect(0, 1, 0, 1, Rgba([200, 100, 0, 128]));
        assert_eq!(canvas.pixel(0, 0), [100, 50, 0, 128]);
        canvas.fill_rect(0, 1, 0, 1, WHITE);
        assert_eq!(canvas.pixel(0, 0), [255, 255, 255, 255]);
        assert_eq!(Rgba([1, 2, 3, 200]).faded(0.5), Rgba([1, 2, 3, 100]));
    }

    #[test]
    fn a_flat_line_is_as_thick_as_asked_and_anti_aliased_at_its_edges() {
        let mut pixels = vec![0u8; 3 * 10 * 4];
        let mut canvas = Canvas::new(&mut pixels, 3, 10);
        // The centre of the line is the boundary between rows 4 and 5; 1.5 px thick.
        canvas.stroke(&spans_of(&[(5.0, 5.0); 3]), 1.5, WHITE);
        let alphas: Vec<u8> = (0..10).map(|y| canvas.pixel(1, y)[3]).collect();
        assert_eq!(alphas, [0, 0, 0, 0, 191, 191, 0, 0, 0, 0]);
    }

    #[test]
    fn a_spike_one_column_wide_is_drawn_solid_with_soft_neighbours() {
        let mut pixels = vec![0u8; 5 * 20 * 4];
        let mut canvas = Canvas::new(&mut pixels, 5, 20);
        let flat = (15.0, 15.0);
        canvas.stroke(
            &spans_of(&[flat, flat, (2.0, 15.0), flat, flat]),
            1.5,
            WHITE,
        );
        assert_eq!(canvas.pixel(2, 8)[3], 255, "the spike's own column");
        assert_eq!(
            canvas.pixel(1, 8)[3],
            64,
            "a quarter of the column beside it"
        );
        assert_eq!(canvas.pixel(3, 8)[3], 64);
        assert_eq!(canvas.pixel(0, 8)[3], 0, "and nothing further out");
    }

    #[test]
    fn columns_without_a_stretch_stay_empty() {
        let mut pixels = vec![0u8; 4 * 10 * 4];
        let mut canvas = Canvas::new(&mut pixels, 4, 10);
        let none = (f32::NAN, f32::NAN);
        canvas.stroke(&spans_of(&[(5.0, 5.0), none, none, (5.0, 5.0)]), 1.0, WHITE);
        canvas.fill_under(&spans_of(&[(5.0, 5.0), none, none, (5.0, 5.0)]), WHITE);
        for y in 0..10 {
            assert_eq!(canvas.pixel(1, y)[3], 0);
            assert_eq!(canvas.pixel(2, y)[3], 0);
        }
        assert_eq!(canvas.pixel(0, 9)[3], 255, "the fill reaches the bottom");
        assert_eq!(canvas.pixel(0, 2)[3], 0, "and stays under the line");
    }

    #[test]
    fn grid_lines_sit_on_whole_pixels_and_a_dash_leaves_gaps() {
        let mut pixels = vec![0u8; 8 * 4 * 4];
        let mut canvas = Canvas::new(&mut pixels, 8, 4);
        canvas.hline(1, WHITE, Some(2));
        canvas.vline(7, WHITE);
        let row: Vec<u8> = (0..7).map(|x| canvas.pixel(x, 1)[3]).collect();
        assert_eq!(row, [255, 255, 0, 0, 255, 255, 0]);
        assert!((0..4).all(|y| canvas.pixel(7, y)[3] == 255));
        canvas.hline(9, WHITE, None);
        canvas.vline(8, WHITE);
    }

    #[test]
    fn a_lone_sample_is_a_dot_that_can_be_seen() {
        let mut pixels = vec![0u8; 9 * 9 * 4];
        let mut canvas = Canvas::new(&mut pixels, 9, 9);
        canvas.dot(4.5, 4.5, 1.5, WHITE);
        assert_eq!(canvas.pixel(4, 4)[3], 255);
        assert!(canvas.pixel(5, 4)[3] > 200 && canvas.pixel(4, 3)[3] > 200);
        assert_eq!(canvas.pixel(8, 8)[3], 0);
        canvas.dot(-3.0, -3.0, 1.5, WHITE);
    }
}
