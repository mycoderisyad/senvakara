//! The order of a sortable table: by a number or by name, either way round, with a missing
//! value always last. Pure, so the order can be tested without a window.

use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Direction {
    #[default]
    Ascending,
    Descending,
}

impl Direction {
    pub(super) fn flipped(self) -> Direction {
        match self {
            Direction::Ascending => Direction::Descending,
            Direction::Descending => Direction::Ascending,
        }
    }

    /// The word a screen reader gets, and the arrow the header draws.
    pub(super) fn word(self) -> &'static str {
        match self {
            Direction::Ascending => "ascending",
            Direction::Descending => "descending",
        }
    }

    fn apply(self, order: Ordering) -> Ordering {
        match self {
            Direction::Ascending => order,
            Direction::Descending => order.reverse(),
        }
    }
}

fn by_name(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

/// Sort `rows` by the number `value` gives, in `direction`. A row without a number (`None`, or
/// not a number) comes after every row with one, whichever the direction. Rows with the same
/// number, and the rows without one, are in name order; rows that tie on both keep the order
/// they came in.
pub(super) fn sort_by_number<T>(
    rows: &mut [T],
    direction: Direction,
    value: impl Fn(&T) -> Option<f64>,
    name: impl Fn(&T) -> &str,
) {
    let number = |row: &T| value(row).filter(|value| !value.is_nan());
    rows.sort_by(|a, b| {
        let order = match (number(a), number(b)) {
            (Some(a), Some(b)) => direction.apply(a.partial_cmp(&b).unwrap_or(Ordering::Equal)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        order.then_with(|| by_name(name(a), name(b)))
    });
}

/// Sort `rows` by name in `direction`, ignoring case.
pub(super) fn sort_by_name<T>(rows: &mut [T], direction: Direction, name: impl Fn(&T) -> &str) {
    rows.sort_by(|a, b| direction.apply(by_name(name(a), name(b))));
}

#[cfg(test)]
mod tests {
    use super::*;

    type Row = (&'static str, Option<f64>);

    fn names(rows: &[Row]) -> Vec<&'static str> {
        rows.iter().map(|row| row.0).collect()
    }

    fn sorted(mut rows: Vec<Row>, direction: Direction) -> Vec<&'static str> {
        sort_by_number(&mut rows, direction, |row| row.1, |row| row.0);
        names(&rows)
    }

    #[test]
    fn the_heaviest_app_comes_first_when_descending_as_in_docker_stats() {
        let rows = vec![
            ("blog", Some(3.5)),
            ("shop", Some(182.0)),
            ("api", Some(41.2)),
        ];
        assert_eq!(
            sorted(rows.clone(), Direction::Descending),
            ["shop", "api", "blog"]
        );
        assert_eq!(sorted(rows, Direction::Ascending), ["blog", "api", "shop"]);
    }

    #[test]
    fn a_missing_value_is_last_in_both_directions() {
        let rows = vec![
            ("hosted", None),
            ("shop", Some(2.0)),
            ("broken", Some(f64::NAN)),
            ("api", Some(9.0)),
        ];
        assert_eq!(
            sorted(rows.clone(), Direction::Descending),
            ["api", "shop", "broken", "hosted"]
        );
        assert_eq!(
            sorted(rows, Direction::Ascending),
            ["shop", "api", "broken", "hosted"]
        );
    }

    #[test]
    fn ties_are_in_name_order_whatever_the_direction() {
        let rows = vec![
            ("Zeta", Some(5.0)),
            ("alpha", Some(5.0)),
            ("Beta", Some(5.0)),
        ];
        assert_eq!(
            sorted(rows.clone(), Direction::Descending),
            ["alpha", "Beta", "Zeta"]
        );
        assert_eq!(
            sorted(rows, Direction::Ascending),
            ["alpha", "Beta", "Zeta"]
        );
    }

    #[test]
    fn a_zero_is_a_value_and_not_a_missing_one() {
        let rows = vec![("idle", Some(0.0)), ("none", None), ("busy", Some(1.0))];
        assert_eq!(sorted(rows, Direction::Ascending), ["idle", "busy", "none"]);
    }

    #[test]
    fn names_sort_without_regard_to_case_and_turn_around() {
        let mut rows: Vec<Row> = vec![("shop", None), ("API", None), ("blog", None)];
        sort_by_name(&mut rows, Direction::Ascending, |row| row.0);
        assert_eq!(names(&rows), ["API", "blog", "shop"]);
        sort_by_name(&mut rows, Direction::Descending, |row| row.0);
        assert_eq!(names(&rows), ["shop", "blog", "API"]);
    }

    #[test]
    fn an_empty_table_and_a_single_row_stay_as_they_are() {
        assert!(sorted(Vec::new(), Direction::Descending).is_empty());
        assert_eq!(sorted(vec![("only", None)], Direction::Ascending), ["only"]);
    }
}
