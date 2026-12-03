//! Where dropped cards land (WF-PROD-11): on the 16-unit world grid unless Alt is held. A drag of
//! several cards snaps the card that was grabbed and moves the others by the same amount, so the
//! layout between them stays as it was.

/// The grid cards snap to, in world units.
pub const GRID: f32 = 16.0;

/// How far every dragged card moves, in world units, when the card that was grabbed sat at
/// `anchor` and the pointer moved them by `offset`. With `free` (Alt held) the offset is taken
/// as it is; otherwise the grabbed card's new corner lands on the grid.
pub fn drop_offset(anchor: (f32, f32), offset: (f32, f32), free: bool) -> (f32, f32) {
    if free {
        return offset;
    }
    let on_grid = |start: f32, by: f32| (((start + by) / GRID).round() * GRID) - start;
    (on_grid(anchor.0, offset.0), on_grid(anchor.1, offset.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_card_lands_on_the_nearest_grid_point() {
        assert_eq!(drop_offset((0.0, 0.0), (20.0, 7.0), false), (16.0, 0.0));
        assert_eq!(drop_offset((0.0, 0.0), (25.0, 9.0), false), (32.0, 16.0));
        // A card that was off the grid lands on it too.
        assert_eq!(drop_offset((5.0, -3.0), (40.0, 0.0), false), (43.0, 3.0));
        // Negative positions round the same way.
        assert_eq!(
            drop_offset((0.0, 0.0), (-20.0, -30.0), false),
            (-16.0, -32.0)
        );
    }

    #[test]
    fn alt_drops_exactly_where_the_pointer_left_the_card() {
        assert_eq!(drop_offset((5.0, -3.0), (40.5, 7.25), true), (40.5, 7.25));
    }

    #[test]
    fn several_cards_keep_their_layout_and_only_the_grabbed_one_is_on_the_grid() {
        let grabbed = (10.0, 10.0);
        let other = (113.0, 250.0);
        let (dx, dy) = drop_offset(grabbed, (30.0, 30.0), false);
        let (gx, gy) = (grabbed.0 + dx, grabbed.1 + dy);
        assert_eq!((gx % GRID, gy % GRID), (0.0, 0.0));
        let (ox, oy) = (other.0 + dx, other.1 + dy);
        // Same distance between them as before.
        assert_eq!(
            (ox - gx, oy - gy),
            (other.0 - grabbed.0, other.1 - grabbed.1)
        );
    }
}
