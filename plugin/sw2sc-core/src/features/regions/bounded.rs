//! A region's record also holds its box: the centre, in model space, and the length of its
//! diagonal. A side the sketch has no curve record for (an edge of the body, or a curve drawn again
//! since) is drawn where the other sides and that box leave one place for it. A region the box does
//! not bear out stays unread.

use super::*;

type P = (f64, f64);

/// Draw the missing sides of each region whose recorded box shows where they are.
pub(super) fn close_by_bounds(sk: &mut Sketch, regions: &mut [Region], bounds: &[[f64; 4]]) {
    for (region, bound) in regions.iter_mut().zip(bounds) {
        if !region.iter().any(|(id, _)| id.starts_with('?')) {
            continue;
        }
        // the box's centre in the sketch, which has to lie in its plane
        let Some((centre, diagonal)) = sk.planes.first().and_then(|((axes, origin), _)| {
            let d = [bound[0] - origin[0], bound[1] - origin[1], bound[2] - origin[2]];
            let dot = |u: [f64; 3]| u[0] * d[0] + u[1] * d[1] + u[2] * d[2];
            (dot(axes[2]).abs() < 1e-7).then(|| ((dot(axes[0]), dot(axes[1])), bound[3]))
        }) else { continue };
        let tol = 1e-7 + diagonal * 1e-6;
        let known: Region = region.iter().filter(|(id, _)| !id.starts_with('?')).cloned().collect();
        if known.is_empty() {
            let mut unknown: Vec<&str> = region.iter().map(|x| x.0.as_str()).collect();
            unknown.dedup();
            // one closed curve alone, as wide as it is high: a circle
            if unknown.len() == 1 {
                let circle = circle_at(sk, centre, diagonal / (2.0 * std::f64::consts::SQRT_2), tol);
                *region = vec![(circle, Some("inside"))];
            }
            continue;
        }
        if let Some(closed) = with_chord(sk, &known, centre, diagonal, tol).or_else(|| as_parallelogram(sk, region, &known, centre, diagonal, tol)).or_else(|| trimmed(sk, region, &known, centre, diagonal, tol)) {
            *region = closed;
        }
    }
}

fn near(a: P, b: P, tol: f64) -> bool {
    dist(a, b) <= tol
}

/// The two ends of a line or an arc.
fn ends(sk: &Sketch, id: &str) -> Option<(P, P)> {
    match edge_regions::drawn(sk, id)? {
        edge_regions::Curve::Line(a, b) | edge_regions::Curve::Arc(a, b, _) => Some((a, b)),
        _ => None,
    }
}

fn fits(sk: &Sketch, region: &Region, centre: P, diagonal: f64, tol: f64) -> bool {
    let x = extent(sk, region);
    near(((x[0] + x[2]) / 2.0, (x[1] + x[3]) / 2.0), centre, tol) && ((x[2] - x[0]).hypot(x[3] - x[1]) - diagonal).abs() <= tol
}

/// The known sides, which run from one to the next, closed by a straight one.
fn with_chord(sk: &mut Sketch, known: &Region, centre: P, diagonal: f64, tol: f64) -> Option<Region> {
    let all: Vec<P> = known.iter().map(|(id, _)| ends(sk, id)).collect::<Option<Vec<_>>>()?.into_iter().flat_map(|(a, b)| [a, b]).collect();
    let open: Vec<P> = all.iter().enumerate().filter(|(n, p)| !all.iter().enumerate().any(|(m, q)| m != *n && near(**p, *q, tol)))
        .map(|(_, p)| *p).collect();
    let [a, c] = open[..] else { return None };
    let mut out = known.clone();
    let side = if (c.0 - a.0) * (centre.1 - a.1) - (c.1 - a.1) * (centre.0 - a.0) > 0.0 { "left" } else { "right" };
    let before = sk.lines.len();
    let line = line_at(sk, a, c, tol);
    // (an existing line may run the other way)
    let turned = edge_regions::drawn(sk, &line).is_some_and(|x| matches!(x, edge_regions::Curve::Line(p, _) if !near(p, a, tol)));
    out.push((line, Some(if turned == (side == "left") { "right" } else { "left" })));
    if fits(sk, &out, centre, diagonal, tol) {
        return Some(out);
    }
    sk.lines.truncate(before);
    None
}

/// Four sides of which the ones known are lines: the others are those turned half way round the
/// centre of the box.
fn as_parallelogram(sk: &mut Sketch, region: &Region, known: &Region, centre: P, diagonal: f64, tol: f64) -> Option<Region> {
    if region.len() != 4 || known.len() > 2 {
        return None;
    }
    let lines: Vec<(P, P)> = known.iter().map(|(id, _)| match edge_regions::drawn(sk, id)? {
        edge_regions::Curve::Line(a, b) => Some((a, b)),
        _ => None,
    }).collect::<Option<_>>()?;
    let turn = |p: P| (2.0 * centre.0 - p.0, 2.0 * centre.1 - p.1);
    let mut sides = lines.clone();
    sides.extend(lines.iter().map(|&(a, c)| (turn(a), turn(c))));
    // (one side known: the other two join its ends to its opposite's)
    if lines.len() == 1 {
        let (a, c) = lines[0];
        sides.extend([(c, turn(a)), (turn(c), a)]);
    }
    // each corner is where exactly two sides end
    let corners: Vec<P> = sides.iter().flat_map(|&(a, c)| [a, c]).collect();
    if sides.len() != 4 || corners.iter().any(|&p| corners.iter().filter(|&&q| near(p, q, tol)).count() != 2) {
        return None;
    }
    let before = sk.lines.len();
    let mut out = known.clone();
    for &(a, c) in &sides[lines.len()..] {
        let line = line_at(sk, a, c, tol);
        out.push((line, None));
    }
    if fits(sk, &out, centre, diagonal, tol) {
        return Some(out);
    }
    sk.lines.truncate(before);
    None
}

/// Straight sides that run past the box, cut off by one straight side along an edge of the box:
/// the one edge the box leaves them, as wide one way as they are.
fn trimmed(sk: &mut Sketch, region: &Region, known: &Region, centre: P, diagonal: f64, tol: f64) -> Option<Region> {
    let mut missing: Vec<&str> = region.iter().filter(|(id, _)| id.starts_with('?')).map(|x| x.0.as_str()).collect();
    missing.dedup();
    if missing.len() != 1 || known.len() < 3 {
        return None;
    }
    let lines: Vec<[P; 2]> = known.iter().map(|(id, _)| match edge_regions::drawn(sk, id)? {
        edge_regions::Curve::Line(a, b) => Some([a, b]),
        _ => None,
    }).collect::<Option<_>>()?;
    let ends: Vec<P> = lines.iter().flatten().copied().collect();
    let open: Vec<(usize, P)> = ends.iter().enumerate()
        .filter(|(n, p)| !ends.iter().enumerate().any(|(m, q)| m != *n && near(**p, *q, tol)))
        .map(|(n, p)| (n, *p)).collect();
    let [a, c] = open[..] else { return None };
    let at = |p: P, axis: usize| if axis == 0 { p.0 } else { p.1 };
    let mid = [centre.0, centre.1];
    let mut found: Option<[P; 2]> = None;
    for across in 0..2 {
        // the sides reach as far as the box the one way, which gives how far it reaches the other
        let along = 1 - across;
        let low = ends.iter().map(|&p| at(p, along)).fold(f64::INFINITY, f64::min);
        let high = ends.iter().map(|&p| at(p, along)).fold(f64::NEG_INFINITY, f64::max);
        let half = (high - low) / 2.0;
        if ((high + low) / 2.0 - mid[along]).abs() > tol || diagonal / 2.0 <= half + tol {
            continue;
        }
        let other = ((diagonal / 2.0).powi(2) - half * half).sqrt();
        for level in [mid[across] - other, mid[across] + other] {
            // where each open side crosses that edge of the box
            let cut = |(n, p): (usize, P)| {
                let q = lines[n / 2][1 - n % 2];
                let t = (level - at(q, across)) / (at(p, across) - at(q, across));
                (t > tol && t < 1.0 - tol).then(|| (q.0 + t * (p.0 - q.0), q.1 + t * (p.1 - q.1)))
            };
            let (Some(x), Some(y)) = (cut(a), cut(c)) else { continue };
            let mut corners = ends.clone();
            (corners[a.0], corners[c.0]) = (x, y);
            let reach = |axis: usize, sign: f64| corners.iter().map(|&p| sign * at(p, axis)).fold(f64::NEG_INFINITY, f64::max);
            let size = [reach(0, 1.0) + reach(0, -1.0), reach(1, 1.0) + reach(1, -1.0)];
            let place = [(reach(0, 1.0) - reach(0, -1.0)) / 2.0, (reach(1, 1.0) - reach(1, -1.0)) / 2.0];
            if near((place[0], place[1]), centre, tol) && (size[0].hypot(size[1]) - diagonal).abs() <= tol && !near(x, y, tol) {
                if found.replace([x, y]).is_some() {
                    return None;
                }
            }
        }
    }
    let [x, y] = found?;
    let side = if (y.0 - x.0) * (centre.1 - x.1) - (y.1 - x.1) * (centre.0 - x.0) > 0.0 { "left" } else { "right" };
    let mut out = known.clone();
    out.push((line_at(sk, x, y, tol), Some(side)));
    Some(out)
}

fn point_at(sk: &mut Sketch, p: P, tol: f64) -> u32 {
    if let Some(id) = sk.points.iter().find(|x| near(*x.1, p, tol)).map(|x| *x.0) {
        return id;
    }
    let id = sk.points.keys().max().map_or(1, |n| n + 1);
    sk.points.insert(id, p);
    id
}

/// The sketch's line between two places, drawn where it has none.
fn line_at(sk: &mut Sketch, a: P, c: P, tol: f64) -> String {
    let (u, v) = (point_at(sk, a, tol), point_at(sk, c, tol));
    let found = sk.lines.iter().position(|&l| l == (u, v) || l == (v, u));
    let n = found.unwrap_or_else(|| {
        sk.lines.push((u, v));
        sk.lines.len() - 1
    });
    sk.construction.remove(&n);
    format!("l{}", n + 1)
}

fn circle_at(sk: &mut Sketch, centre: P, radius: f64, tol: f64) -> String {
    let found = sk.circles.iter().position(|x| near(sk.points[&x.0], centre, tol) && (x.1 - radius).abs() <= tol);
    let n = found.unwrap_or_else(|| {
        let id = point_at(sk, centre, tol);
        sk.circles.push((id, radius));
        sk.circles.len() - 1
    });
    sk.construction_circles.remove(&n);
    format!("c{}", n + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sketch(points: &[P], lines: &[(u32, u32)]) -> Sketch {
        let mut sk = Sketch::new("S", 0);
        sk.points = points.iter().enumerate().map(|(n, p)| (n as u32 + 1, *p)).collect();
        sk.lines = lines.to_vec();
        sk.planes.push((([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0, 0.0, 2.0]), "test".into()));
        sk
    }

    fn region(ids: &[&str]) -> Region {
        ids.iter().map(|id| (id.to_string(), None)).collect()
    }

    #[test]
    fn a_missing_side_is_drawn_where_the_box_bears_it_out() {
        let mut sk = sketch(&[(0.0, 0.0), (4.0, 0.0), (4.0, 3.0), (0.0, 3.0)], &[(1, 2), (2, 3), (3, 4)]);
        let mut regions = vec![region(&["l1", "l2", "l3", "?9"])];
        close_by_bounds(&mut sk, &mut regions, &[[2.0, 1.5, 2.0, 6.0]]);
        assert!(regions[0].iter().any(|x| x.0 == "?9"));
        close_by_bounds(&mut sk, &mut regions, &[[2.0, 1.5, 2.0, 5.0]]);
        assert_eq!(regions[0].iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["l1", "l2", "l3", "l4"]);
        assert_eq!(sk.lines[3], (1, 4));
    }

    #[test]
    fn sides_that_run_past_the_box_are_cut_off_at_its_edge() {
        let mut sk = sketch(&[(0.0, 0.0), (4.0, 0.0), (4.0, 10.0), (0.0, 10.0)], &[(4, 1), (1, 2), (2, 3)]);
        let mut regions = vec![region(&["l1", "l2", "l3", "?9"])];
        close_by_bounds(&mut sk, &mut regions, &[[2.0, 1.5, 2.0, 5.0]]);
        assert_eq!(regions[0].last().unwrap().0, "l4");
        let (a, b) = (sk.points[&sk.lines[3].0], sk.points[&sk.lines[3].1]);
        assert!(near(a, (0.0, 3.0), 1e-9) && near(b, (4.0, 3.0), 1e-9));
    }

    #[test]
    fn a_rectangle_from_one_side_and_a_disc_from_none() {
        let mut sk = sketch(&[(0.0, 0.0), (0.0, 3.0)], &[(1, 2)]);
        let mut regions = vec![region(&["l1", "?7", "?8", "?9"]), region(&["?5"])];
        let q = 2.0_f64.sqrt();
        close_by_bounds(&mut sk, &mut regions, &[[2.0, 1.5, 2.0, 5.0], [9.0, 9.0, 2.0, 2.0 * q]]);
        assert_eq!((sk.lines.len(), regions[0].len()), (4, 4));
        assert_eq!(regions[1], vec![("c1".to_string(), Some("inside"))]);
        assert!((sk.circles[0].1 - 1.0).abs() < 1e-12);
    }
}
