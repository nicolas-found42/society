//! The census looks up ward positions many times in a small rectangular area.

use std::collections::HashMap;

use super::Ward;

pub(super) enum WardLocations {
    Grid(Grid),
    Sparse(HashMap<(i32, i32), usize>),
}

impl WardLocations {
    pub(super) fn new(wards: &[Ward]) -> Self {
        Grid::from_wards(wards).map_or_else(
            || {
                Self::Sparse(
                    wards
                        .iter()
                        .enumerate()
                        .map(|(index, ward)| ((ward.x, ward.y), index))
                        .collect(),
                )
            },
            Self::Grid,
        )
    }

    pub(super) fn get(&self, x: i32, y: i32) -> Option<usize> {
        match self {
            Self::Grid(grid) => grid.cells[grid.offset(x, y)?]
                .checked_sub(1)
                .map(|index| index as usize),
            Self::Sparse(wards) => wards.get(&(x, y)).copied(),
        }
    }
}

pub(super) struct Grid {
    origin: (i32, i32),
    width: usize,
    height: usize,
    // Zero marks an empty plot. An occupied plot stores its ward index plus one.
    cells: Vec<u32>,
}

impl Grid {
    fn from_wards(wards: &[Ward]) -> Option<Self> {
        u32::try_from(wards.len()).ok()?;
        let (first, rest) = wards.split_first()?;
        let (mut min_x, mut min_y) = (first.x, first.y);
        let (mut max_x, mut max_y) = (first.x, first.y);
        for ward in rest {
            min_x = min_x.min(ward.x);
            min_y = min_y.min(ward.y);
            max_x = max_x.max(ward.x);
            max_y = max_y.max(ward.y);
        }
        let span = |low: i32, high: i32| usize::try_from(u64::from(low.abs_diff(high)) + 1).ok();
        let width = span(min_x, max_x)?;
        let height = span(min_y, max_y)?;
        let area = width.checked_mul(height)?;
        // Four bytes per cell, with at most four cells per ward. Distant
        // plots therefore cannot force a large mostly-empty allocation.
        if area > wards.len().saturating_mul(4) {
            return None;
        }
        let mut grid = Self {
            origin: (min_x, min_y),
            width,
            height,
            cells: vec![0; area],
        };
        for (index, ward) in wards.iter().enumerate() {
            let offset = grid.offset(ward.x, ward.y).expect("within ward bounds");
            grid.cells[offset] = index as u32 + 1;
        }
        Some(grid)
    }

    fn offset(&self, x: i32, y: i32) -> Option<usize> {
        let column = usize::try_from(i64::from(x) - i64::from(self.origin.0)).ok()?;
        let row = usize::try_from(i64::from(y) - i64::from(self.origin.1)).ok()?;
        (column < self.width && row < self.height).then(|| row * self.width + column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Place;

    fn ward(id: usize, x: i32, y: i32) -> Ward {
        Ward::new(id, None, None, Place::Hut, x, y)
    }

    #[test]
    fn dense_lookup_handles_negative_coordinates_gaps_and_repeated_plots() {
        let wards = [ward(7, -3, 2), ward(1, -1, 3), ward(9, -3, 2)];
        let map = WardLocations::new(&wards);
        assert!(matches!(map, WardLocations::Grid(_)));
        assert_eq!(map.get(-3, 2), Some(2));
        assert_eq!(map.get(-1, 3), Some(1));
        for (x, y) in [(-2, 2), (-4, 2), (-3, 1), (0, 2), (-3, 4)] {
            assert_eq!(map.get(x, y), None);
        }
    }

    #[test]
    fn sparse_lookup_handles_empty_and_full_coordinate_span() {
        assert_eq!(WardLocations::new(&[]).get(0, 0), None);
        let wards = [
            ward(1, i32::MIN, i32::MIN),
            ward(2, i32::MAX, i32::MAX),
            ward(3, i32::MIN, i32::MIN),
        ];
        let map = WardLocations::new(&wards);
        assert!(matches!(map, WardLocations::Sparse(_)));
        assert_eq!(map.get(i32::MIN, i32::MIN), Some(2));
        assert_eq!(map.get(i32::MAX, i32::MAX), Some(1));
        assert_eq!(map.get(0, 0), None);
    }
}
