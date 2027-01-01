//! A cylinder band between two loops, one of which doubles back round the axis (a thread run out
//! into a shank: its edge climbs the cylinder in a long helical slit). SolidCraft can't import
//! such a band ("rulings from its vertices meet another loop first"), so it is written as two
//! bands, parted by a circle between the loops, with the ruling to the slit's far end as a seam.
//!
//! SolidCraft imports most such faces as they are, and flags some of those once parted. Which
//! can't be told from the face, so the parting is a second writing of the part (`parted`), used
//! only where it opens with more volume than the first.

use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

use crate::nurbs::{basis, find_span, Curve};
use crate::xtgeom::{CurveSpec, Edge, Face, Loop, SurfSpec, Vertex, V};

thread_local! {
    static PART: Cell<bool> = const { Cell::new(false) };
    static SEEN: Cell<bool> = const { Cell::new(false) };
}

/// What `write` gives with such bands written as they are, and whether it met one.
pub fn noting<T>(write: impl FnOnce() -> T) -> (T, bool) {
    SEEN.with(|s| s.set(false));
    let out = write();
    (out, SEEN.with(Cell::get))
}

/// What `write` gives with such bands parted.
pub fn parted<T>(write: impl FnOnce() -> T) -> T {
    PART.with(|p| p.set(true));
    let out = write();
    PART.with(|p| p.set(false));
    out
}

/// The faces to write for one: itself, or its parts inside `parted`.
pub fn written(f: &Face) -> Option<Vec<Face>> {
    let parts = split_folded(f)?;
    SEEN.with(|s| s.set(true));
    PART.with(Cell::get).then_some(parts)
}

/// Metres within which an end counts as the loop's furthest point.
const NEAR: f64 = 1e-7;

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dist2(a: V, b: V) -> f64 {
    dot(sub(a, b), sub(a, b))
}

fn unit(a: V) -> V {
    let n = dot(a, a).sqrt();
    a.map(|v| v / n)
}

fn spline_at(c: &Curve, t: f64) -> V {
    let span = find_span(c.pts.len() - 1, c.p, t, &c.u);
    let n = basis(span, t, c.p, &c.u);
    let (mut out, mut weight) = ([0.0; 3], 0.0);
    for (k, b) in n.iter().enumerate() {
        let i = span - c.p + k;
        let w = b * c.w.as_ref().map_or(1.0, |w| w[i]);
        weight += w;
        for d in 0..3 {
            out[d] += w * c.pts[i][d];
        }
    }
    out.map(|x| x / weight)
}

/// Points along an edge from its start to its end.
fn samples(e: &Edge) -> Option<Vec<V>> {
    let (a, b) = (e.start.as_ref()?.point, e.end.as_ref()?.point);
    match &e.curve {
        CurveSpec::Line(..) => Some(vec![a, b]),
        CurveSpec::Circle(c, n, x, r) => {
            let y = cross(*n, *x);
            let angle = |p: V| dot(sub(p, *c), y).atan2(dot(sub(p, *c), *x));
            let from = angle(a);
            let mut turn = (angle(b) - from).rem_euclid(2.0 * PI);
            if e.start.as_ref()?.id == e.end.as_ref()?.id || turn < 1e-9 {
                turn = 2.0 * PI;
            }
            if !e.same_sense && turn < 2.0 * PI {
                turn -= 2.0 * PI;
            } else if !e.same_sense {
                turn = -turn;
            }
            Some((0..=64).map(|k| {
                let s = from + turn * k as f64 / 64.0;
                [0, 1, 2].map(|d| c[d] + r * (s.cos() * x[d] + s.sin() * y[d]))
            }).collect())
        }
        CurveSpec::BSpline(c) => {
            if c.pts.len() <= c.p || c.u.len() < c.pts.len() + c.p + 1 {
                return None;
            }
            let (lo, hi) = (c.u[c.p], c.u[c.pts.len()]);
            let count = (c.pts.len() * 16).max(256);
            let all: Vec<V> = (0..=count).map(|k| spline_at(c, lo + (hi - lo) * k as f64 / count as f64)).collect();
            let nearest = |p: V| (0..all.len()).min_by(|&i, &j| dist2(all[i], p).total_cmp(&dist2(all[j], p)));
            let (i, j) = (nearest(a)?, nearest(b)?);
            let mut out: Vec<V> = if i <= j { all[i..=j].to_vec() } else { all[j..=i].iter().rev().copied().collect() };
            if let Some(first) = out.first_mut() {
                *first = a;
            }
            if let Some(last) = out.last_mut() {
                *last = b;
            }
            Some(out)
        }
        CurveSpec::Ellipse(..) => None,
    }
}

struct Ring {
    /// the angle gone round the axis: net, and in all
    net: f64,
    travel: f64,
    low: f64,
    high: f64,
}

fn ring(l: &Loop, origin: V, axis: V, x: V) -> Option<Ring> {
    if l.vertex.is_some() || l.edges.is_empty() {
        return None;
    }
    let y = cross(axis, x);
    let mut out = Ring { net: 0.0, travel: 0.0, low: f64::MAX, high: f64::MIN };
    for (e, forward) in &l.edges {
        let mut pts = samples(e)?;
        if !forward {
            pts.reverse();
        }
        let mut last: Option<f64> = None;
        for p in pts {
            let d = sub(p, origin);
            let h = dot(d, axis);
            (out.low, out.high) = (out.low.min(h), out.high.max(h));
            let angle = dot(d, y).atan2(dot(d, x));
            if let Some(from) = last {
                let step = (angle - from + PI).rem_euclid(2.0 * PI) - PI;
                out.net += step;
                out.travel += step.abs();
            }
            last = Some(angle);
        }
    }
    Some(out)
}

/// The face as two or three, where it is such a band; None for any other face.
fn split_folded(f: &Face) -> Option<Vec<Face>> {
    let SurfSpec::Cylinder(origin, axis, x, radius) = &f.surface else { return None };
    let (origin, radius) = (*origin, *radius);
    let axis = unit(*axis);
    let along = dot(*x, axis);
    let x = unit([0, 1, 2].map(|d| x[d] - along * axis[d]));
    if f.loops.len() < 2 {
        return None;
    }
    // the two loops that go round the axis, and the holes that don't
    let (mut round, mut holes) = (Vec::new(), Vec::new());
    for l in &f.loops {
        let r = ring(l, origin, axis, x)?;
        if (r.net.abs() - 2.0 * PI).abs() < 1e-3 {
            round.push((l.clone(), r));
        } else if r.net.abs() < 1e-3 {
            holes.push((l.clone(), r));
        } else {
            return None;
        }
    }
    let [first, second]: [(Loop, Ring); 2] = round.try_into().ok()?;
    let (loops, rings) = ([first.0, second.0], [first.1, second.1]);
    let folded = |r: &Ring| r.travel > 3.0 * PI;
    if rings[0].net * rings[1].net > 0.0 || !rings.iter().any(folded) {
        return None;
    }
    let lower = usize::from(rings[1].low < rings[0].low);
    let (low, high) = (rings[lower].high, rings[1 - lower].low);
    if high - low < 10.0 * NEAR || holes.iter().any(|(_, h)| h.low <= low || h.high >= high) {
        return None;
    }
    // how far each loop's side is clear of holes
    let clear_low = holes.iter().map(|(_, h)| h.low).fold(high, f64::min);
    let clear_high = holes.iter().map(|(_, h)| h.high).fold(low, f64::max);
    // (ids of their own, out of the way of the file's: a few to a band)
    let base = usize::MAX - 8 * loops[0].edges.first()?.0.id % (usize::MAX / 2);
    let toward = |v: V| {
        let d = sub(v, origin);
        let h = dot(d, axis);
        unit([0, 1, 2].map(|k| d[k] - h * axis[k]))
    };
    // a folded loop's end at its furthest reach toward the other: the ruling from there to a
    // circle crosses nothing
    let reach = |i: usize| -> Option<(usize, Rc<Vertex>)> {
        let want = if i == lower { rings[i].high } else { rings[i].low };
        loops[i].edges.iter().enumerate().find_map(|(n, (e, forward))| {
            let v = if *forward { e.end.as_ref()? } else { e.start.as_ref()? };
            ((dot(sub(v.point, origin), axis) - want).abs() < NEAR).then(|| (n, v.clone()))
        })
    };
    let circle = |n: usize, height: f64, out: V| -> (Rc<Vertex>, Rc<Edge>) {
        let centre = [0, 1, 2].map(|k| origin[k] + height * axis[k]);
        let v = Rc::new(Vertex { id: base - n, point: [0, 1, 2].map(|k| centre[k] + radius * out[k]) });
        let e = Rc::new(Edge {
            id: base - n,
            start: Some(v.clone()),
            end: Some(v.clone()),
            curve: CurveSpec::Circle(centre, axis, out, radius),
            same_sense: true,
            approx: false,
            source: "band circle".into(),
        });
        (v, e)
    };
    // a circle for each folded loop, a third of the way from it to what comes next
    let mut parts: Vec<Face> = Vec::new();
    let mut circles: [Option<Rc<Edge>>; 2] = [None, None];
    for i in [lower, 1 - lower] {
        if !folded(&rings[i]) {
            continue;
        }
        let (at, end) = reach(i)?;
        let height = if i == lower { low + (clear_low - low) / 3.0 } else { high - (high - clear_high) / 3.0 };
        let (top, ring_edge) = circle(i, height, toward(end.point));
        let line = Rc::new(Edge {
            id: base - 2 - i,
            start: Some(end.clone()),
            end: Some(top.clone()),
            curve: CurveSpec::Line(end.point, unit(sub(top.point, end.point))),
            same_sense: true,
            approx: false,
            source: "band seam".into(),
        });
        let mut g = f.clone();
        g.loops = vec![loops[i].clone()];
        // (the circle goes round against the loop it bounds the band with)
        let seam = [(line.clone(), true), (ring_edge.clone(), rings[i].net < 0.0), (line, false)];
        g.loops[0].edges.splice(at + 1..at + 1, seam);
        parts.push(g);
        circles[i] = Some(ring_edge);
    }
    // what is left: between the two circles, or between the one and the other loop
    let mut g = f.clone();
    g.loops = (0..2)
        .map(|i| match &circles[i] {
            Some(c) => Loop { edges: vec![(c.clone(), rings[i].net > 0.0)], vertex: None },
            None => loops[i].clone(),
        })
        .chain(holes.into_iter().map(|(l, _)| l))
        .collect();
    parts.push(g);
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A closed loop of straight edges through (degrees round, height) on a unit cylinder.
    fn polygon(at: &[(f64, f64)], first: usize) -> Loop {
        let vertices: Vec<Rc<Vertex>> = at.iter().enumerate().map(|(k, &(a, z))| {
            let a = a.to_radians();
            Rc::new(Vertex { id: first + k, point: [a.cos(), a.sin(), z] })
        }).collect();
        let edges = (0..vertices.len()).map(|k| {
            let (a, b) = (vertices[k].clone(), vertices[(k + 1) % vertices.len()].clone());
            let curve = CurveSpec::Line(a.point, unit(sub(b.point, a.point)));
            (Rc::new(Edge { id: first + k, start: Some(a), end: Some(b), curve, same_sense: true, approx: false, source: String::new() }), true)
        }).collect();
        Loop { edges, vertex: None }
    }

    /// Once round at a height, the other way for `back`.
    fn round(z: f64, back: bool, first: usize) -> Loop {
        let sign = if back { -1.0 } else { 1.0 };
        polygon(&(0..4).map(|k| (sign * 90.0 * k as f64, z)).collect::<Vec<_>>(), first)
    }

    /// Once round, with a slit climbing two turns and back.
    fn slit(first: usize) -> Loop {
        let mut at: Vec<(f64, f64)> = (0..=8).map(|k| (90.0 * k as f64, 0.25 * k as f64)).collect();
        at.extend((0..=8).rev().map(|k| (90.0 * k as f64, 0.25 * k as f64 + 0.2)));
        at.extend((1..4).map(|k| (90.0 * k as f64, 0.1)));
        polygon(&at, first)
    }

    fn band(loops: Vec<Loop>) -> Face {
        let surface = SurfSpec::Cylinder([0.0; 3], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 1.0);
        Face { surface, same_sense: true, loops, approx: false, source: String::new(), colour: None }
    }

    #[test]
    fn a_band_with_a_slit_is_written_as_two() {
        let parts = split_folded(&band(vec![slit(100), round(5.0, true, 200)])).unwrap();
        assert_eq!(parts.len(), 2);
        // the slit's loop takes the seam up, the circle and the seam back
        assert_eq!(parts[0].loops.len(), 1);
        assert_eq!(parts[0].loops[0].edges.len(), slit(100).edges.len() + 3);
        assert_eq!(parts[1].loops.len(), 2);
        // the circle is gone round both ways, once by each part
        let circle = |f: &Face| f.loops.iter().flat_map(|l| &l.edges).find(|(e, _)| e.source == "band circle").map(|(e, o)| (e.id, *o)).unwrap();
        assert_eq!(circle(&parts[0]).0, circle(&parts[1]).0);
        assert_ne!(circle(&parts[0]).1, circle(&parts[1]).1);
        // its seam starts at the slit's top
        let seam = parts[0].loops[0].edges.iter().find(|(e, _)| e.source == "band seam").unwrap();
        assert!((seam.0.start.as_ref().unwrap().point[2] - 2.2).abs() < 1e-12);
    }

    #[test]
    fn a_plain_band_is_left_as_it_is() {
        assert!(split_folded(&band(vec![round(0.0, false, 100), round(5.0, true, 200)])).is_none());
        assert!(split_folded(&band(vec![slit(100)])).is_none());
        // no clear circle between two loops that reach past each other
        assert!(split_folded(&band(vec![slit(100), round(1.0, true, 200)])).is_none());
    }
}
