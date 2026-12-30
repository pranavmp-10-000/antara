//! Faces and edges in a form that can be compared within a tolerance.
//!
//! Writing the same body again changes its numbering, the order of its parts
//! and the last digits of its numbers. So bodies are compared as unordered
//! collections of faces and edges whose numbers may differ a little.

/// Difference that does not count. Coordinates are in millimetres; other
/// numbers are scaled to match before they get here.
pub const TOLERANCE: f64 = 1e-6;
/// Share of a large number that does not count: files keep a fixed number of
/// digits.
const SHARE: f64 = 1e-9;
/// How often a search may look at an item in vain, per item. Only a file made
/// for it gets there, and then items count as different.
const MAX_TRIES: usize = 1000;

/// A point or direction.
pub type Point = [f64; 3];

/// One face or edge.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Hash of everything that must be equal, such as the type of surface.
    pub tag: u64,
    /// How many points `values` starts with.
    pub points: usize,
    /// Coordinates of points, then other numbers.
    pub values: Box<[f64]>,
}

/// Whether two numbers are the same but for rounding.
pub fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= TOLERANCE.max(SHARE * a.abs())
}

/// Whether two points are the same but for rounding.
pub fn near_point(a: &Point, b: &Point) -> bool {
    a.iter().zip(b).all(|(a, b)| near(*a, *b))
}

impl Item {
    /// The numbers after moving the item.
    fn moved<'a>(&'a self, by: &'a Point) -> impl Iterator<Item = f64> + 'a {
        let points = self.points * 3;
        let shift = move |n: usize| if n < points { by[n % 3] } else { 0.0 };
        self.values
            .iter()
            .enumerate()
            .map(move |(n, v)| v + shift(n))
    }

    fn same(&self, new: &Item, shift: &Point) -> bool {
        self.tag == new.tag
            && self.points == new.points
            && self.values.len() == new.values.len()
            && self.moved(shift).zip(&new.values).all(|(a, b)| near(a, *b))
    }

    /// A number that is about the same for items that are, and by how much it
    /// can differ.
    fn key(&self, shift: &Point) -> (f64, f64) {
        let (mut key, mut slack) = (0.0, 0.0);
        for (n, value) in self.moved(shift).enumerate() {
            let weight = 0.5 + (n as f64 * 0.618_033_988_749_895).fract();
            key += weight * value;
            slack += weight * (TOLERANCE + 2.0 * SHARE * value.abs());
        }
        (key, slack)
    }
}

/// For each new item, the place of the old one that is the same after moving
/// the old ones by `shift`.
pub fn pair(old: &[Item], new: &[Item], shift: &Point) -> Vec<Option<usize>> {
    // Most programs keep the order, so try that first.
    let mut out: Vec<Option<usize>> = new
        .iter()
        .enumerate()
        .map(|(n, item)| old.get(n).filter(|o| o.same(item, shift)).map(|_| n))
        .collect();
    let mut used = vec![false; old.len()];
    for n in out.iter().flatten() {
        used[*n] = true;
    }
    let mut left: Vec<(u64, f64, usize)> = old
        .iter()
        .enumerate()
        .filter(|(n, _)| !used[*n])
        .map(|(n, item)| (item.tag, item.key(shift).0, n))
        .collect();
    left.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut tries = MAX_TRIES.saturating_mul(new.len());
    let none = [0.0; 3];
    for (item, found) in new.iter().zip(&mut out).filter(|(_, f)| f.is_none()) {
        let (key, slack) = item.key(&none);
        let start = left.partition_point(|(tag, k, _)| (*tag, *k) < (item.tag, key - slack));
        for (tag, k, n) in &left[start..] {
            if *tag != item.tag || *k > key + slack || tries == 0 {
                break;
            }
            tries -= 1;
            if !used[*n] && old[*n].same(item, shift) {
                used[*n] = true;
                *found = Some(*n);
                break;
            }
        }
    }
    out
}

pub fn add(a: Point, b: Point) -> Point {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn scale(a: Point, by: f64) -> Point {
    a.map(|n| n * by)
}

pub fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// A vector of length one; `None` if it has no direction.
pub fn unit(a: Point) -> Option<Point> {
    let length = dot(a, a).sqrt();
    (length.is_finite() && length > 1e-12).then(|| scale(a, 1.0 / length))
}

/// Numbers that describe a line through the origin, whichever way it points.
pub fn undirected(a: Point) -> [f64; 6] {
    let [x, y, z] = a;
    [x * x, y * y, z * z, x * y, y * z, z * x]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(tag: u64, x: f64, r: f64) -> Item {
        Item {
            tag,
            points: 1,
            values: Box::new([x, 0.0, 0.0, r]),
        }
    }

    const ORIGIN: Point = [0.0; 3];

    #[test]
    fn pairs_items_whatever_their_order_and_rounding() {
        let old: Vec<Item> = (0..500).map(|n| item(n % 3, n as f64, 1.0)).collect();
        let mut new = old.clone();
        new.reverse();
        new[7].values[0] += 5e-7;
        let found = pair(&old, &new, &ORIGIN);
        assert!(found.iter().rev().enumerate().all(|(n, f)| *f == Some(n)));
        new[7].values[0] += 1e-5;
        new[8].tag = 9;
        new[9].values[3] += 1e-5;
        let missing = pair(&old, &new, &ORIGIN)
            .iter()
            .filter(|f| f.is_none())
            .count();
        assert_eq!(missing, 3);
    }

    #[test]
    fn a_shift_moves_points_only() {
        let (old, new) = (vec![item(1, 0.0, 1.0)], vec![item(1, 5.0, 1.0)]);
        assert_eq!(pair(&old, &new, &ORIGIN), [None]);
        assert_eq!(pair(&old, &new, &[5.0, 0.0, 0.0]), [Some(0)]);
    }

    #[test]
    fn each_item_is_used_once() {
        let (one, two) = (vec![item(1, 0.0, 1.0)], vec![item(1, 0.0, 1.0); 2]);
        assert_eq!(pair(&one, &two, &ORIGIN), [Some(0), None]);
        assert_eq!(pair(&two, &one, &ORIGIN), [Some(0)]);
        // Many equal ones must not take forever.
        let many = vec![item(1, 0.0, 1.0); 50_000];
        let mut other = many.clone();
        other[0].tag = 2;
        assert_eq!(
            pair(&many, &other, &ORIGIN).iter().flatten().count(),
            49_999
        );
    }
}
