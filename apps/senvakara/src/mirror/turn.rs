//! The view rotation of a mirror pane: the phone's picture turned clockwise in quarter turns, and
//! points on the turned picture mapped back to the phone's screen.
//!
//! The phone itself is not rotated: many apps lock their orientation (the MIUI launcher is
//! portrait only), so asking the phone to rotate often changes nothing on screen.

use slint::{Rgba8Pixel, SharedPixelBuffer};

/// `frame` turned clockwise by `quarters` quarter turns (taken modulo 4). A frame that is not
/// turned is shared, not copied.
pub fn turn(frame: &SharedPixelBuffer<Rgba8Pixel>, quarters: u8) -> SharedPixelBuffer<Rgba8Pixel> {
    let quarters = quarters % 4;
    if quarters == 0 {
        return frame.clone();
    }
    let (width, height) = (frame.width() as usize, frame.height() as usize);
    let (out_width, out_height) = if quarters == 2 {
        (width, height)
    } else {
        (height, width)
    };
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(out_width as u32, out_height as u32);
    let target = out.make_mut_slice();
    for (y, row) in frame.as_slice().chunks_exact(width).enumerate() {
        for (x, pixel) in row.iter().enumerate() {
            let (to_x, to_y) = match quarters {
                1 => (height - 1 - y, x),
                2 => (width - 1 - x, height - 1 - y),
                _ => (y, width - 1 - x),
            };
            target[to_y * out_width + to_x] = *pixel;
        }
    }
    out
}

/// The point on the phone's screen under (`x`, `y`) on the picture turned by `quarters`. Both
/// points are fractions (0 to 1) of their picture's width and height.
pub fn to_device(x: f32, y: f32, quarters: u8) -> (f32, f32) {
    match quarters % 4 {
        0 => (x, y),
        1 => (y, 1.0 - x),
        2 => (1.0 - x, 1.0 - y),
        _ => (1.0 - y, x),
    }
}

/// A vertical scroll on the picture turned by `quarters` (`up` positive), as the phone's
/// (horizontal, vertical) scroll: the wheel follows the picture on screen, not the phone's sides.
/// Horizontal is positive to the right, as in Android's `AXIS_HSCROLL`.
pub fn scroll_to_device(up: f32, quarters: u8) -> (f32, f32) {
    match quarters % 4 {
        0 => (0.0, up),
        1 => (-up, 0.0),
        2 => (0.0, -up),
        _ => (up, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wheel_scrolls_along_the_picture_on_screen() {
        // Up on the picture is the direction from its bottom edge to its top edge; on the phone
        // that is the same step `to_device` gives, with vertical counted upwards.
        for quarters in 0..4 {
            let (from_x, from_y) = to_device(0.5, 1.0, quarters);
            let (to_x, to_y) = to_device(0.5, 0.0, quarters);
            assert_eq!(
                scroll_to_device(1.0, quarters),
                (to_x - from_x, from_y - to_y),
                "{quarters} quarter turns"
            );
        }
    }

    /// A 3 by 2 picture whose pixels are numbered 0 to 5 in reading order.
    fn numbered() -> SharedPixelBuffer<Rgba8Pixel> {
        let bytes: Vec<u8> = (0..6).flat_map(|n| [n, 0, 0, 255]).collect();
        SharedPixelBuffer::clone_from_slice(&bytes, 3, 2)
    }

    /// The picture as (width, height, pixel numbers in reading order).
    fn layout(frame: &SharedPixelBuffer<Rgba8Pixel>) -> (u32, u32, Vec<u8>) {
        let numbers = frame.as_slice().iter().map(|pixel| pixel.r).collect();
        (frame.width(), frame.height(), numbers)
    }

    #[test]
    fn each_quarter_turns_the_picture_clockwise() {
        // 0 1 2
        // 3 4 5
        let frame = numbered();
        assert_eq!(layout(&turn(&frame, 0)), (3, 2, vec![0, 1, 2, 3, 4, 5]));
        assert_eq!(layout(&turn(&frame, 1)), (2, 3, vec![3, 0, 4, 1, 5, 2]));
        assert_eq!(layout(&turn(&frame, 2)), (3, 2, vec![5, 4, 3, 2, 1, 0]));
        assert_eq!(layout(&turn(&frame, 3)), (2, 3, vec![2, 5, 1, 4, 0, 3]));
    }

    #[test]
    fn four_quarter_turns_are_no_turn_at_all() {
        let frame = numbered();
        assert_eq!(layout(&turn(&frame, 4)), layout(&frame));
        let mut turned = frame.clone();
        for _ in 0..4 {
            turned = turn(&turned, 1);
        }
        assert_eq!(layout(&turned), layout(&frame));
    }

    #[test]
    fn corners_of_the_turned_picture_land_on_the_right_corners_of_the_phone() {
        // The top-left corner of the view, for each turn.
        assert_eq!(to_device(0.0, 0.0, 0), (0.0, 0.0));
        assert_eq!(to_device(0.0, 0.0, 1), (0.0, 1.0));
        assert_eq!(to_device(0.0, 0.0, 2), (1.0, 1.0));
        assert_eq!(to_device(0.0, 0.0, 3), (1.0, 0.0));
        // The bottom-right corner of the view.
        assert_eq!(to_device(1.0, 1.0, 1), (1.0, 0.0));
        assert_eq!(to_device(1.0, 1.0, 3), (0.0, 1.0));
    }

    #[test]
    fn a_touch_on_any_pixel_of_the_turned_picture_reaches_that_pixel_on_the_phone() {
        let frame = numbered();
        let (width, height) = (frame.width() as f32, frame.height() as f32);
        for quarters in 0..4 {
            let turned = turn(&frame, quarters);
            let (shown_width, shown_height) = (turned.width() as usize, turned.height() as usize);
            for (index, pixel) in turned.as_slice().iter().enumerate() {
                // The centre of the pixel, as a fraction of the turned picture.
                let x = (index % shown_width) as f32 + 0.5;
                let y = (index / shown_width) as f32 + 0.5;
                let (device_x, device_y) =
                    to_device(x / shown_width as f32, y / shown_height as f32, quarters);
                let column = (device_x * width) as usize;
                let row = (device_y * height) as usize;
                assert_eq!(
                    frame.as_slice()[row * frame.width() as usize + column].r,
                    pixel.r,
                    "turn {quarters}, pixel {index}"
                );
            }
        }
    }
}
