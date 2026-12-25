//! Lengths and areas of what is drawn on a board, in nanometres.

use crate::schematic::Point;
use crate::sexpr::Node;

/// A drawn line or closed curve as a chain of points.
#[derive(Debug, Clone)]
pub struct Shape {
    points: Vec<Point>,
    closed: bool,
}

/// Straight pieces that stand for a full circle.
const STEPS: f64 = 144.0;

/// Ends of outline segments this close together count as joined: 0.01 mm.
const JOINED: i64 = 10_000;

fn float(p: Point) -> (f64, f64) {
    (p.0 as f64, p.1 as f64)
}

/// Centre, radius, start angle and signed sweep of the arc through three
/// points; `None` if they lie on a line.
fn arc(a: Point, middle: Point, b: Point) -> Option<((f64, f64), f64, f64, f64)> {
    let ((ax, ay), (mx, my), (bx, by)) = (float(a), float(middle), float(b));
    let d = 2.0 * (ax * (my - by) + mx * (by - ay) + bx * (ay - my));
    if d.abs() < 1.0 {
        return None;
    }
    let (sa, sm, sb) = (ax * ax + ay * ay, mx * mx + my * my, bx * bx + by * by);
    let x = (sa * (my - by) + sm * (by - ay) + sb * (ay - my)) / d;
    let y = (sa * (bx - mx) + sm * (ax - bx) + sb * (mx - ax)) / d;
    let angle = |px: f64, py: f64| (py - y).atan2(px - x);
    let (start, mid, end) = (angle(ax, ay), angle(mx, my), angle(bx, by));
    let turn = std::f64::consts::TAU;
    let forward = (end - start).rem_euclid(turn);
    let sweep = if (mid - start).rem_euclid(turn) <= forward {
        forward
    } else {
        forward - turn
    };
    Some(((x, y), (ax - x).hypot(ay - y), start, sweep))
}

/// Length of a track, or of an arc if it has a point in the middle.
pub fn length(a: Point, middle: Option<Point>, b: Point) -> i64 {
    if let Some((_, radius, _, sweep)) = middle.and_then(|m| arc(a, m, b)) {
        return (radius * sweep.abs()).round() as i64;
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    (dx as f64).hypot(dy as f64).round() as i64
}

fn bend((x, y): (f64, f64), radius: f64, start: f64, sweep: f64) -> Vec<Point> {
    let steps = (sweep.abs() / std::f64::consts::TAU * STEPS)
        .ceil()
        .clamp(1.0, STEPS) as i32;
    let at = |n: i32| {
        let angle = start + sweep * f64::from(n) / f64::from(steps);
        (
            (x + radius * angle.cos()).round() as i64,
            (y + radius * angle.sin()).round() as i64,
        )
    };
    (0..=steps).map(at).collect()
}

/// The points of a `pts` list, arcs included.
pub fn points(pts: Node) -> Vec<Point> {
    let mut out = Vec::new();
    for node in pts.items().skip(1) {
        let named = |name: &str| node.get(name).map_or((0, 0), |n| (n.nm(1), n.nm(2)));
        match node.name() {
            "xy" => out.push((node.nm(1), node.nm(2))),
            "arc" => {
                let (a, m, b) = (named("start"), named("mid"), named("end"));
                match arc(a, m, b) {
                    Some((centre, radius, start, sweep)) => {
                        out.extend(bend(centre, radius, start, sweep));
                    }
                    None => out.extend([a, b]),
                }
            }
            _ => {}
        }
    }
    out
}

impl Shape {
    /// A closed chain of points.
    pub fn closed(points: Vec<Point>) -> Shape {
        Shape {
            points,
            closed: true,
        }
    }
    /// Its course to a hundredth of a millimetre, whichever end or corner it
    /// starts from. How KiCad stores an arc has changed twice, and converting
    /// one rounds.
    pub fn describe(&self) -> String {
        // Designs use multiples of 0.005 mm, so keep the limits between two
        // steps away from those.
        let round = |n: i64| (n + JOINED / 4).div_euclid(JOINED);
        let points = &self.points;
        let mut marks: Vec<Point> = points.clone();
        if !self.closed && points.len() > 2 {
            // The ends and the middle tell curves apart.
            let (a, b) = (points[(points.len() - 1) / 2], points[points.len() / 2]);
            let middle = ((a.0 + b.0) / 2, (a.1 + b.1) / 2);
            marks = vec![points[0], middle, points[points.len() - 1]];
        }
        for mark in &mut marks {
            *mark = (round(mark.0), round(mark.1));
        }
        marks.sort_unstable();
        let mut length: i64 = points.windows(2).map(|p| length(p[0], None, p[1])).sum();
        if let (true, [first, .., last]) = (self.closed, &points[..]) {
            length += self::length(*last, None, *first);
        }
        format!("{} {marks:?} {}", self.closed, round(length))
    }
}

/// The shape of a `gr_...` or `fp_...` item; `None` for texts and the like.
pub fn shape(node: Node) -> Option<Shape> {
    let at = |name: &str| node.get(name).map(|n| (n.nm(1), n.nm(2)));
    let open = |points| {
        Some(Shape {
            points,
            closed: false,
        })
    };
    let closed = |points| {
        Some(Shape {
            points,
            closed: true,
        })
    };
    let name = node.name();
    match name.split_once('_').map_or(name, |n| n.1) {
        "line" => open(vec![at("start")?, at("end")?]),
        "rect" => {
            let ((ax, ay), (bx, by)) = (at("start")?, at("end")?);
            closed(vec![(ax, ay), (bx, ay), (bx, by), (ax, by)])
        }
        "circle" => {
            let (centre, end) = (at("center")?, at("end")?);
            let radius = length(centre, None, end) as f64;
            closed(bend(float(centre), radius, 0.0, std::f64::consts::TAU))
        }
        "arc" => match (at("mid"), node.get("angle")) {
            (Some(middle), _) => {
                let (a, b) = (at("start")?, at("end")?);
                match arc(a, middle, b) {
                    Some((centre, radius, start, sweep)) => {
                        open(bend(centre, radius, start, sweep))
                    }
                    None => open(vec![a, b]),
                }
            }
            // Before KiCad 6: `start` is the centre, `end` where it begins.
            (None, Some(angle)) => {
                let (centre, from) = (at("start")?, at("end")?);
                let sweep = (angle.nm(1) as f64 / 1e6).to_radians();
                let (dx, dy) = ((from.0 - centre.0) as f64, (from.1 - centre.1) as f64);
                open(bend(float(centre), dx.hypot(dy), dy.atan2(dx), sweep))
            }
            _ => None,
        },
        "poly" => closed(points(node.get("pts")?)),
        "curve" => open(points(node.get("pts")?)),
        _ => None,
    }
}

/// Area of a closed chain of points in square nanometres.
pub fn area(points: &[Point]) -> i128 {
    let next = points.iter().cycle().skip(1);
    let cross = |(a, b): (&Point, &Point)| {
        i128::from(a.0) * i128::from(b.1) - i128::from(b.0) * i128::from(a.1)
    };
    points.iter().zip(next).map(cross).sum::<i128>().abs() / 2
}

/// Converts from square nanometres.
pub fn square_micrometres(area: i128) -> i64 {
    i64::try_from(area / 1_000_000).unwrap_or(i64::MAX)
}

/// Corner with the smallest coordinates, and size, of a set of points.
pub fn bounds(points: &[Point]) -> (Point, Point) {
    let range = |values: &mut dyn Iterator<Item = i64>| {
        let first = values.next().unwrap_or(0);
        values.fold((first, first), |(low, high), v| (low.min(v), high.max(v)))
    };
    let (left, right) = range(&mut points.iter().map(|p| p.0));
    let (top, bottom) = range(&mut points.iter().map(|p| p.1));
    ((left, top), (right - left, bottom - top))
}

/// Corner and size of everything on the outline layer of a board.
pub fn frame(board: Node) -> Option<(Point, Point)> {
    let drawn = |n: &Node| n.value("layer").is_some_and(|l| l == "Edge.Cuts");
    let shapes = board.items().filter(drawn).filter_map(shape);
    let all: Vec<Point> = shapes.flat_map(|s| s.points).collect();
    Some(bounds(&all)).filter(|(_, size)| size.0 > 0 && size.1 > 0)
}

/// Whether a point is inside a closed chain of points.
fn contains(outer: &[Point], (x, y): Point) -> bool {
    let next = outer.iter().cycle().skip(1);
    let crossings = outer.iter().zip(next).filter(|(a, b)| {
        let above = (a.1 > y) != (b.1 > y);
        let (ax, ay, bx, by) = (a.0 as f64, a.1 as f64, b.0 as f64, b.1 as f64);
        above && (x as f64) < (bx - ax) * (y as f64 - ay) / (by - ay) + ax
    });
    crossings.count() % 2 == 1
}

/// More closed loops than this are not sorted into boards and cut-outs.
const MAX_LOOPS: usize = 1000;

/// Area in square micrometres, less any cut-outs, and size of a board or of
/// several side by side.
pub fn outline(shapes: &[Shape]) -> (i64, Point) {
    let all: Vec<Point> = shapes
        .iter()
        .flat_map(|s| s.points.iter().copied())
        .collect();
    let (_, size) = bounds(&all);
    let mut loops: Vec<Vec<Point>> = shapes
        .iter()
        .filter(|s| s.closed)
        .map(|s| s.points.clone())
        .collect();
    // Chain the open pieces end to end.
    let mut open: Vec<Vec<Point>> = shapes
        .iter()
        .filter(|s| !s.closed && s.points.len() > 1)
        .map(|s| s.points.clone())
        .collect();
    let near = |a: Point, b: Point| (a.0 - b.0).abs() <= JOINED && (a.1 - b.1).abs() <= JOINED;
    while let Some(mut chain) = open.pop() {
        while let Some(&end) = chain.last().filter(|end| !near(**end, chain[0])) {
            let next = open
                .iter()
                .position(|p| near(p[0], end) || near(p[p.len() - 1], end));
            let Some(next) = next else { break };
            let mut piece = open.swap_remove(next);
            if !near(piece[0], end) {
                piece.reverse();
            }
            chain.extend(piece.into_iter().skip(1));
        }
        if chain.len() > 2 && near(chain[0], chain[chain.len() - 1]) {
            loops.push(chain);
        }
    }
    loops.truncate(MAX_LOOPS);
    let mut total = 0;
    for (n, inner) in loops.iter().enumerate() {
        let Some(&corner) = inner.first() else {
            continue;
        };
        let around = loops.iter().enumerate().filter(|(m, _)| *m != n);
        let depth = around.filter(|(_, outer)| contains(outer, corner)).count();
        // A cut-out lies in a board, and a board can lie in a cut-out.
        total += if depth % 2 == 0 {
            area(inner)
        } else {
            -area(inner)
        };
    }
    (square_micrometres(total.max(0)), size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sexpr::Document;

    const MM: i64 = 1_000_000;

    fn outline_of(items: &str) -> (i64, Point) {
        let text = format!("(x {items})");
        let doc = Document::parse(&text).unwrap();
        let shapes: Vec<Shape> = doc.root("x").unwrap().items().filter_map(shape).collect();
        outline(&shapes)
    }

    #[test]
    fn track_lengths() {
        assert_eq!(length((0, 0), None, (3 * MM, 4 * MM)), 5 * MM);
        // Half a circle of radius 1 mm, both ways round.
        let half = (std::f64::consts::PI * MM as f64).round() as i64;
        assert_eq!(length((-MM, 0), Some((0, MM)), (MM, 0)), half);
        assert_eq!(length((-MM, 0), Some((0, -MM)), (MM, 0)), half);
        // A point in the middle of a straight line.
        assert_eq!(length((0, 0), Some((MM, 0)), (2 * MM, 0)), 2 * MM);
    }

    #[test]
    fn outline_from_loose_pieces_with_a_hole() {
        let lines = "(gr_line (start 0 0) (end 10 0)) (gr_line (start 10 20) (end 10 0)) \
                     (gr_line (start 0 20) (end 10 20)) (gr_line (start 0 20) (end 0 0)) ";
        assert_eq!(outline_of(lines), (200_000_000, (10 * MM, 20 * MM)));
        let hole = "(gr_rect (start 1 1) (end 3 3))";
        assert_eq!(outline_of(&format!("{lines}{hole}")).0, 196_000_000);
        // Two boards side by side.
        let panel = "(gr_rect (start 0 0) (end 10 10)) (gr_rect (start 20 0) (end 30 10))";
        assert_eq!(outline_of(panel), (200_000_000, (30 * MM, 10 * MM)));
        // An outline that is not closed has no area.
        assert_eq!(outline_of("(gr_line (start 0 0) (end 10 0))").0, 0);
    }

    #[test]
    fn descriptions_tell_shapes_apart() {
        let describe = |item: &str| {
            let text = format!("(x {item})");
            let doc = Document::parse(&text).unwrap();
            let shape = shape(doc.root("x").unwrap().items().nth(1).unwrap());
            shape.unwrap().describe()
        };
        let arc = |y: i32| describe(&format!("(gr_arc (start 0 0) (mid 5 {y}) (end 10 0))"));
        assert_ne!(arc(5), arc(-5));
        assert_eq!(
            arc(5),
            describe("(gr_arc (start 10 0) (mid 5 5) (end 0 0))")
        );
        let polygon = |points: &str| describe(&format!("(gr_poly (pts {points}))"));
        let triangle = polygon("(xy 0 0) (xy 10 0) (xy 10 10)");
        assert_eq!(triangle, polygon("(xy 10 0) (xy 10 10) (xy 0 0)"));
        assert_ne!(triangle, polygon("(xy 0 10) (xy 0 0) (xy 10 0)"));
    }

    #[test]
    fn arcs_of_old_and_new_files_agree() {
        // A stadium: two half circles of radius 5 joined by lines of 10.
        let lines = "(gr_line (start 0 0) (end 10 0)) (gr_line (start 0 10) (end 10 10)) ";
        let new = "(gr_arc (start 10 0) (mid 15 5) (end 10 10)) \
                   (gr_arc (start 0 10) (mid -5 5) (end 0 0))";
        let old = "(gr_arc (start 10 5) (end 10 0) (angle 180)) \
                   (gr_arc (start 0 5) (end 0 10) (angle 180))";
        let exact = 100.0 + std::f64::consts::PI * 25.0;
        for arcs in [new, old] {
            let (area, size) = outline_of(&format!("{lines}{arcs}"));
            assert!((area as f64 / 1e6 - exact).abs() < 0.1, "{area}");
            assert_eq!(size, (20 * MM, 10 * MM));
        }
    }
}
