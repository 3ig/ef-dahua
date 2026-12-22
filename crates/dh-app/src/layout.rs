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

impl Place {
    pub fn is_around(&self, other: &Place) -> bool {
        self != other
            && other.x >= self.x
            && other.y >= self.y
            && other.x + other.width <= self.x + self.width
            && other.y + other.height <= self.y + self.height
    }
}

/// An arrow key, in the order in which the window counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

pub const DIRECTIONS: [Direction; 4] = [
    Direction::Up,
    Direction::Down,
    Direction::Left,
    Direction::Right,
];

/// The place that an arrow leads to from one of them. The nearest one wins, and
/// what is straight ahead is nearer than what is to the side. With nothing there,
/// right goes to what is inside this place, and left goes back out.
pub fn neighbour(places: &[Place], from: usize, to: Direction) -> Option<usize> {
    let here = places.get(from)?;
    let sideways = matches!(to, Direction::Left | Direction::Right);
    // Start and end along the way, then across it.
    let along = |p: &Place| match to {
        Direction::Up => (-p.y - p.height, -p.y),
        Direction::Down => (p.y, p.y + p.height),
        Direction::Left => (-p.x - p.width, -p.x),
        Direction::Right => (p.x, p.x + p.width),
    };
    let across = |p: &Place| {
        if sideways {
            (p.y, p.y + p.height)
        } else {
            (p.x, p.x + p.width)
        }
    };
    let ((_, end), (low, high)) = (along(here), across(here));
    // Rounding must not hide a neighbour.
    let slack = (end - along(here).0) * 0.02;
    let distance = |p: &Place| {
        let (start, (a, b)) = (along(p).0, across(p));
        let aside = (a - high).max(low - b).max(0.0);
        let ahead = start >= end - slack;
        // Left and right stay in their row.
        let reached = ahead && !(sideways && a.max(low) >= b.min(high));
        let middle = ((a + b) - (low + high)).abs() / 2.0;
        reached.then(|| (start - end).max(0.0) + 2.0 * aside + 0.1 * middle)
    };
    let nested = |p: &Place| match to {
        Direction::Right => here.is_around(p).then_some(p.x),
        Direction::Left => p.is_around(here).then_some(p.width),
        _ => None,
    };
    let nearest = |distance: &dyn Fn(&Place) -> Option<f32>| {
        let others = places.iter().enumerate().filter(|(i, _)| *i != from);
        others
            .filter_map(|(i, p)| Some((i, distance(p)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    nearest(&distance).or_else(|| nearest(&nested))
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

/// Columns of cameras that can be scrolled, for screens that are higher than wide.
/// `shape` is the height of the screen in parts of its width. Also returns the
/// height of all of them, in parts of the screen's.
pub fn scroll(
    layout: Layout,
    cameras: &[usize],
    small: bool,
    shape: f32,
) -> (Vec<(usize, Place)>, f32) {
    let columns = match layout {
        Layout::Grid(n) => n,
        Layout::Fit if cameras.len() <= 1 || (small && cameras.len() <= 4) => 1,
        _ => 2,
    };
    let rows = cameras.len().div_ceil(columns);
    let width = 1.0 / columns as f32;
    let height = width * 9.0 / 16.0 / shape.max(0.1);
    let all = height * rows as f32;
    let top = ((1.0 - all) / 2.0).max(0.0);
    let place = |(i, camera): (usize, &usize)| {
        let place = Place {
            x: (i % columns) as f32 * width,
            y: top + (i / columns) as f32 * height,
            width,
            height,
        };
        (*camera, place)
    };
    (
        cameras.iter().enumerate().map(place).collect(),
        all.max(1.0),
    )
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
    fn arrows_find_the_neighbour() {
        use Direction::{Down, Left, Right, Up};
        let grid = cells(Layout::Grid(3), 9);
        assert_eq!(neighbour(&grid, 4, Up), Some(1));
        assert_eq!(neighbour(&grid, 4, Down), Some(7));
        assert_eq!(neighbour(&grid, 4, Left), Some(3));
        assert_eq!(neighbour(&grid, 4, Right), Some(5));
        assert_eq!(neighbour(&grid, 0, Up), None);
        assert_eq!(neighbour(&grid, 2, Right), None);
        // Below an empty place is the nearest camera of that row.
        assert_eq!(neighbour(&grid[..7], 5, Down), Some(6));
        assert_eq!(neighbour(&grid[..7], 6, Right), None);
        assert_eq!(neighbour(&[], 0, Right), None);
        // A card with two buttons in it, and a card below.
        let card = [
            cell(0, 0, 8, 8, 8),
            cell(5, 2, 1, 8, 8),
            cell(6, 2, 1, 8, 8),
            cell(0, 8, 8, 8, 8),
        ];
        assert_eq!(neighbour(&card, 0, Right), Some(1));
        assert_eq!(neighbour(&card, 1, Right), Some(2));
        assert_eq!(neighbour(&card, 2, Right), None);
        assert_eq!(neighbour(&card, 1, Left), Some(0));
        assert_eq!(neighbour(&card, 1, Down), Some(3));
    }

    #[test]
    fn upright_screens_scroll() {
        let cameras = [0, 1, 2, 3, 4];
        let (places, height) = scroll(Layout::Fit, &cameras[..4], true, 1.5);
        assert!((height - 4.0 * 9.0 / 16.0 / 1.5).abs() < 1e-5);
        assert_eq!(
            (places[3].0, places[3].1.x, places[3].1.width),
            (3, 0.0, 1.0)
        );
        let (places, height) = scroll(Layout::Fit, &cameras, true, 2.0);
        assert_eq!((places[1].1.x, height), (0.5, 1.0));
        // Few cameras are in the middle.
        let (places, _) = scroll(Layout::Fit, &cameras[..1], false, 1.0);
        let place = places[0].1;
        assert!((place.y * 2.0 + place.height - 1.0).abs() < 1e-5);
        assert_eq!(scroll(Layout::Grid(3), &[], true, 0.0), (vec![], 1.0));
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
