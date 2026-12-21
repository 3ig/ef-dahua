//! Where each camera goes in the window.

/// How the cameras are arranged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// The smallest grid that has room for all.
    Fit,
    /// So many columns and rows.
    Grid(usize),
    /// One large camera, with small ones at two sides, each this part of the
    /// width.
    Focus(usize),
}

/// In the order of their keys, from 0.
pub const LAYOUTS: [Layout; 7] = [
    Layout::Fit,
    Layout::Grid(1),
    Layout::Grid(2),
    Layout::Grid(3),
    Layout::Grid(4),
    Layout::Focus(3),
    Layout::Focus(4),
];

/// A place in the grid, in parts of its width and height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

fn cell(x: usize, y: usize, size: usize, columns: usize, rows: usize) -> Place {
    let (columns, rows) = (columns as f32, rows as f32);
    Place {
        x: x as f32 / columns,
        y: y as f32 / rows,
        width: size as f32 / columns,
        height: size as f32 / rows,
    }
}

fn cells(layout: Layout, cameras: usize) -> Vec<Place> {
    let grid = |columns: usize, rows: usize| {
        let at = move |i: usize| cell(i % columns, i / columns, 1, columns, rows);
        (0..columns * rows).map(at).collect()
    };
    match layout {
        Layout::Fit => {
            let columns = (1..).find(|c| c * c >= cameras).unwrap_or(1);
            grid(columns, cameras.div_ceil(columns).max(1))
        }
        Layout::Grid(n) => grid(n, n),
        Layout::Focus(n) => {
            let right = (0..n - 1).map(|y| cell(n - 1, y, 1, n, n));
            let below = (0..n).map(|x| cell(x, n - 1, 1, n, n));
            let large = std::iter::once(cell(0, 0, n - 1, n, n));
            large.chain(right).chain(below).collect()
        }
    }
}

/// Places for some cameras, of which `selected` is always among those shown.
/// Also returns the places that stay empty.
pub fn arrange(
    layout: Layout,
    cameras: &[usize],
    selected: usize,
) -> (Vec<(usize, Place)>, Vec<Place>) {
    let cells = cells(layout, cameras.len());
    let at = cameras.iter().position(|c| *c == selected).unwrap_or(0);
    let shown: Vec<usize> = match layout {
        // The large one, then the others in their order.
        Layout::Focus(_) => {
            let first = cameras.get(at).into_iter();
            let others = cameras.iter().enumerate().filter(|(i, _)| *i != at);
            first.chain(others.map(|(_, c)| c)).copied().collect()
        }
        // The page with the selected one.
        _ => cameras
            .iter()
            .skip(at / cells.len() * cells.len())
            .copied()
            .collect(),
    };
    let empty = cells.iter().skip(shown.len()).copied().collect();
    (shown.into_iter().zip(cells).collect(), empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(layout: Layout, count: usize, selected: usize) -> (Vec<usize>, usize) {
        let cameras: Vec<usize> = (0..count).collect();
        let (places, empty) = arrange(layout, &cameras, selected);
        (places.iter().map(|p| p.0).collect(), empty.len())
    }

    #[test]
    fn grids_have_pages() {
        assert_eq!(shown(Layout::Fit, 4, 0), (vec![0, 1, 2, 3], 0));
        assert_eq!(shown(Layout::Fit, 5, 0).1, 1);
        assert_eq!(shown(Layout::Grid(2), 6, 5), (vec![4, 5], 2));
        assert_eq!(shown(Layout::Grid(1), 6, 5), (vec![5], 0));
        assert_eq!(shown(Layout::Grid(3), 0, 0), (vec![], 9));
        // A selected camera that is not in the view does no harm.
        assert_eq!(arrange(Layout::Grid(1), &[2, 3], 0).0[0].0, 2);
    }

    #[test]
    fn one_large_camera_with_small_ones() {
        assert_eq!(shown(Layout::Focus(3), 8, 2), (vec![2, 0, 1, 3, 4, 5], 0));
        assert_eq!(shown(Layout::Focus(4), 4, 3), (vec![3, 0, 1, 2], 4));
        for (layout, count) in [
            (Layout::Focus(3), 6),
            (Layout::Focus(4), 8),
            (Layout::Fit, 3),
        ] {
            let cells = cells(layout, 3);
            // They cover the whole window once.
            let area: f32 = cells.iter().map(|c| c.width * c.height).sum();
            assert!((area - 1.0).abs() < 1e-5);
            assert!(layout == Layout::Fit || cells.len() == count);
        }
    }
}
