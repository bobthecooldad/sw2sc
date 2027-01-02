//! Picked sketch regions that end at edges of the body the sketch lies on. Python's `sw2sc.edge_regions`.
//!
//! SolidWorks closes a region of a sketch with the model edges in the sketch's plane too. The
//! region's record names such an edge by a number no curve record of the sketch has. A curve deleted
//! and drawn again after the region was picked leaves such a number too: the new one has another. The
//! rebuild looks for it among the curves of the sketch no region names, and among the edges the body
//! has at that point in the sketch's plane: one that meets each curve the record puts next to it. An
//! edge is then drawn in the sketch, and the region picked.
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::TAU;

use serde_json::{json, Map, Value};

use crate::features::regions::Region;
use crate::features::{Frame, Sketch};

/// How far (m) a curve can be from the edge it ends at.
const NEAR: f64 = 1e-6;
/// The most ways to take the edges that are tried.
const WAYS: usize = 8;
/// The most ways kept from one region to the next.
const KEPT: usize = 64;
/// The most curves looked at.
const STEPS: usize = 200_000;

type P = (f64, f64);

/// A curve in the sketch's plane, in metres; an arc runs anticlockwise from its first end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Curve {
    Line(P, P),
    Arc(P, P, P),
    Circle(P, f64),
}

fn dist(a: P, b: P) -> f64 { (a.0 - b.0).hypot(a.1 - b.1) }

fn off_segment(p: P, a: P, b: P) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    dist(p, (a.0 + t * dx, a.1 + t * dy))
}

fn round(c: Curve) -> Option<(P, f64)> {
    match c { Curve::Circle(m, r) => Some((m, r)), Curve::Arc(p, _, m) => Some((m, dist(p, m))), Curve::Line(..) => None }
}

/// Whether a place is on a curve, between its ends.
fn on(p: P, c: Curve) -> bool {
    match c {
        Curve::Line(a, b) => off_segment(p, a, b) < NEAR,
        Curve::Circle(m, r) => (dist(p, m) - r).abs() < NEAR,
        Curve::Arc(a, b, m) => {
            let turn = |q: P| ((q.1 - m.1).atan2(q.0 - m.0) - (a.1 - m.1).atan2(a.0 - m.0)).rem_euclid(TAU);
            (dist(p, m) - dist(a, m)).abs() < NEAR && (dist(p, a).min(dist(p, b)) < NEAR || turn(p) < turn(b))
        }
    }
}

/// Whether two curves meet, each between its ends.
pub(crate) fn meet(a: Curve, b: Curve) -> bool {
    if let (Curve::Line(p, q), Curve::Line(u, v)) = (a, b) {
        let side = |a: P, b: P, c: P| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        return side(p, q, u) * side(p, q, v) < 0.0 && side(u, v, p) * side(u, v, q) < 0.0
            || off_segment(p, u, v).min(off_segment(q, u, v)).min(off_segment(u, p, q)).min(off_segment(v, p, q)) < NEAR;
    }
    !places(a, b).is_empty()
}

/// The places where two curves meet, each between its ends, each place once.
fn places(a: Curve, b: Curve) -> Vec<P> {
    let mut at: Vec<P> = Vec::new();
    for c in [a, b] {
        if let Curve::Line(p, q) | Curve::Arc(p, q, _) = c { at.extend([p, q]); }
    }
    match (a, b) {
        (Curve::Line(p, q), Curve::Line(u, v)) => {
            let (d, e) = ((q.0 - p.0, q.1 - p.1), (v.0 - u.0, v.1 - u.1));
            let across = d.0 * e.1 - d.1 * e.0;
            if across.abs() > 1e-9 * d.0.hypot(d.1) * e.0.hypot(e.1) {
                let k = ((u.0 - p.0) * e.1 - (u.1 - p.1) * e.0) / across;
                at.push((p.0 + k * d.0, p.1 + k * d.1));
            }
        }
        (Curve::Line(p, q), other) | (other, Curve::Line(p, q)) => {
            let ((m, r), d) = (round(other).unwrap(), dist(p, q));
            if d > NEAR {
                let (ux, uy) = ((q.0 - p.0) / d, (q.1 - p.1) / d);
                let (t, off) = ((m.0 - p.0) * ux + (m.1 - p.1) * uy, (m.0 - p.0) * uy - (m.1 - p.1) * ux);
                let h = (r * r - off * off).max(0.0).sqrt();
                at.extend([t + h, t - h].map(|k| (p.0 + k * ux, p.1 + k * uy)));
            }
        }
        _ => {
            let ((m, r), (n, s)) = (round(a).unwrap(), round(b).unwrap());
            let d = dist(m, n);
            if d > NEAR {
                let (ux, uy) = ((n.0 - m.0) / d, (n.1 - m.1) / d);
                let along = (d * d + r * r - s * s) / (2.0 * d);
                let h = (r * r - along * along).max(0.0).sqrt();
                at.extend([h, -h].map(|k| (m.0 + along * ux - k * uy, m.1 + along * uy + k * ux)));
            }
        }
    }
    let mut out: Vec<P> = Vec::new();
    for p in at {
        if on(p, a) && on(p, b) && !out.iter().any(|q| dist(p, *q) < NEAR) {
            out.push(p);
        }
    }
    out
}

pub(crate) fn drawn(sk: &Sketch, id: &str) -> Option<Curve> {
    let n = id.get(1..)?.parse::<usize>().ok()?.checked_sub(1)?;
    let at = |pid: u32| sk.points.get(&pid).copied();
    Some(match id.as_bytes()[0] {
        b'l' => { let x = sk.lines.get(n)?; Curve::Line(at(x.0)?, at(x.1)?) }
        b'a' => { let x = sk.arcs.get(n)?; Curve::Arc(at(x.0)?, at(x.1)?, at(x.2)?) }
        b'c' => { let x = sk.circles.get(n)?; Curve::Circle(at(x.0)?, x.1) }
        _ => return None,
    })
}

fn same(a: Curve, b: Curve) -> bool {
    match (a, b) {
        (Curve::Line(p, q), Curve::Line(u, v)) => dist(p, u).max(dist(q, v)) < NEAR || dist(p, v).max(dist(q, u)) < NEAR,
        (Curve::Arc(p, q, m), Curve::Arc(u, v, n)) => dist(p, u).max(dist(q, v)).max(dist(m, n)) < NEAR,
        (Curve::Circle(m, r), Curve::Circle(n, s)) => dist(m, n).max((r - s).abs()) < NEAR,
        _ => false,
    }
}

/// The edges (`model.edges`) that lie in the sketch's plane, as curves there, each once.
fn in_plane(edges: &Value, frame: &Frame) -> Vec<Curve> {
    let ([x, y, n], t) = frame;
    let mut out: Vec<Curve> = Vec::new();
    for e in edges.as_array().into_iter().flatten() {
        let at = |k: &str| -> Option<(P, f64)> {
            let p = e[k].as_array().filter(|p| p.len() == 3)?;
            let d: Vec<f64> = (0..3).map(|i| Some(p[i].as_f64()? / 1000.0 - t[i])).collect::<Option<_>>()?;
            let on = |v: &[f64; 3]| (0..3).map(|i| d[i] * v[i]).sum::<f64>();
            Some(((on(x), on(y)), on(n)))
        };
        let (Some((a, ha)), Some((b, hb)), Some((m, hm))) = (at("start"), at("end"), at("mid")) else { continue };
        if ha.abs().max(hb.abs()).max(hm.abs()) > NEAR {
            continue;
        }
        let length = e["length"].as_f64().unwrap_or(0.0) / 1000.0;
        let curve = if dist(a, b) < NEAR {
            let (c, r) = (((a.0 + m.0) / 2.0, (a.1 + m.1) / 2.0), dist(a, m) / 2.0);
            if r < NEAR || (length - std::f64::consts::TAU * r).abs() > 1e-3 * r { continue; }      // (a spline's loop)
            Curve::Circle(c, r)
        } else if (length - dist(a, b)).abs() < NEAR {
            Curve::Line(a, b)
        } else {
            let d = 2.0 * (a.0 * (m.1 - b.1) + m.0 * (b.1 - a.1) + b.0 * (a.1 - m.1));
            if d.abs() < 1e-15 { continue; }
            let q = |p: P| p.0 * p.0 + p.1 * p.1;
            let c = ((q(a) * (m.1 - b.1) + q(m) * (b.1 - a.1) + q(b) * (a.1 - m.1)) / d,
                     (q(a) * (b.0 - m.0) + q(m) * (a.0 - b.0) + q(b) * (m.0 - a.0)) / d);
            let r = dist(a, c);
            let turn = |p: P, q: P| ((q.1 - c.1).atan2(q.0 - c.0) - (p.1 - c.1).atan2(p.0 - c.0)).rem_euclid(std::f64::consts::TAU);
            let (from, to) = if turn(a, m) < turn(a, b) { (a, b) } else { (b, a) };
            if (length - turn(from, to) * r).abs() > 1e-3 * r { continue; }     // (no arc)
            Curve::Arc(from, to, c)
        };
        if !out.iter().any(|o| same(*o, curve)) {
            out.push(curve);
        }
    }
    out
}

fn written(c: Curve) -> Value {
    match c {
        Curve::Line(a, b) => json!({"line": [a.0, a.1, b.0, b.1]}),
        Curve::Arc(a, b, m) => json!({"arc": [a.0, a.1, b.0, b.1, m.0, m.1]}),
        Curve::Circle(m, r) => json!({"circle": [m.0, m.1, r]}),
    }
}

/// The curves of the sketch, construction aside, that the regions name nowhere.
fn own_curves(sk: &Sketch, regions: &[Region]) -> Vec<(String, Curve)> {
    let named: BTreeSet<&str> = regions.iter().flatten().map(|(id, _)| id.as_str()).collect();
    let lines = (0..sk.lines.len()).filter(|n| !sk.construction.contains(n)).map(|n| format!("l{}", n + 1));
    let arcs = (0..sk.arcs.len()).filter(|n| !sk.construction_arcs.contains(n) && !sk.arc_construction.contains(n)).map(|n| format!("a{}", n + 1));
    let circles = (0..sk.circles.len()).filter(|n| !sk.construction_circles.contains(n)).map(|n| format!("c{}", n + 1));
    lines.chain(arcs).chain(circles).filter(|id| !named.contains(id.as_str())).filter_map(|id| drawn(sk, &id).map(|c| (id, c))).collect()
}

/// What each `?n` is so far: a place in the pool.
type Way<'a> = BTreeMap<&'a str, usize>;

/// The ways to take each curve the regions name that the sketch has no record of (`?n`): for a curve
/// of the sketch they name nowhere (one drawn again has a new number), or for one of the body's
/// edges. Each meets the curves next to it in every region. An edge that is an arc may be what later
/// features left of a circle, which is taken where the arc does not reach them all. A region with no
/// such curve closes without them where its other curves meet (`closed`).
pub fn ways(sk: &Sketch, regions: &[Region], edges: &Value, frame: &Frame) -> Vec<Value> {
    find(sk, regions, edges, frame, WAYS).0
}

/// The ways (`ways`) the record leaves: those with an outline that has each region's recorded box
/// (`bounds`: its centre in model space and its diagonal), else all of them. A box can be of the
/// size the sketch had before it was last edited, so one that fits no way says nothing. And whether
/// every way was looked at: without that, one way alone is not known to be the only one.
pub fn recorded_ways(sk: &Sketch, regions: &[Region], bounds: &[[f64; 4]], edges: &Value, frame: &Frame) -> (Vec<Value>, bool) {
    let (ways, whole) = find(sk, regions, edges, frame, KEPT);
    let borne_out: Vec<Value> = ways.iter().filter(|way| {
        bounds.len() == regions.len() && apply(sk, regions, way).is_some_and(|(sk, regions)| {
            regions.iter().zip(bounds).all(|(region, bound)| has_box(&sk, region, bound, frame) == Some(true))
        })
    }).cloned().collect();
    (if borne_out.is_empty() { ways } else { borne_out }, whole)
}

/// The most outlines along one region's curves that are looked at.
const OUTLINES: usize = 4096;

/// Whether an outline along a region's curves, from one to the next, has the recorded box. None
/// where that can't be told: the box lies off the plane, or its curves don't each meet the next.
pub(crate) fn has_box(sk: &Sketch, region: &Region, bound: &[f64; 4], frame: &Frame) -> Option<bool> {
    let ([x, y, n], t) = frame;
    let d = [bound[0] - t[0], bound[1] - t[1], bound[2] - t[2]];
    let dot = |v: &[f64; 3]| (0..3).map(|i| d[i] * v[i]).sum::<f64>();
    if dot(n).abs() > NEAR {
        return None;
    }
    let (centre, diagonal) = ((dot(x), dot(y)), bound[3]);
    let fits = |b: [f64; 4]| {
        let tol = NEAR + diagonal * 1e-6;
        dist(((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0), centre) < tol && ((b[2] - b[0]).hypot(b[3] - b[1]) - diagonal).abs() < tol
    };
    let curves: Vec<Curve> = region.iter().map(|(id, _)| drawn(sk, id)).collect::<Option<_>>()?;
    if let [Curve::Circle(m, r)] = curves[..] {
        return Some(fits([m.0 - r, m.1 - r, m.0 + r, m.1 + r]));
    }
    if curves.len() < 2 {
        return None;
    }
    // where each curve can go on to the next, and the boxes of its parts from one such place to another
    let corners: Vec<Vec<P>> = (0..curves.len()).map(|k| places(curves[k], curves[(k + 1) % curves.len()])).collect();
    if corners.iter().any(Vec::is_empty) || corners.iter().try_fold(1usize, |n, c| n.checked_mul(2 * c.len())).is_none_or(|n| n > OUTLINES) {
        return None;
    }
    // (a half disc lies on one side of its line)
    let side = half(sk, region).and_then(|(line, _)| {
        let to = region.iter().find(|x| x.0 == line)?.1?;
        match drawn(sk, line)? { Curve::Line(a, b) => Some((a, b, to == "left")), _ => None }
    });
    let mut boxes: Vec<(Vec<usize>, [f64; 4])> = vec![(vec![], [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY])];
    for k in 0..corners.len() {
        // `boxes` holds the corners chosen so far; the curve between the last two adds its part
        let mut next = Vec::new();
        for (chosen, b) in &boxes {
            for (i, p) in corners[k].iter().enumerate() {
                let parts = match chosen.last() {
                    Some(&j) => parts(curves[k], corners[k - 1][j], *p, side),
                    None => vec![[p.0, p.1, p.0, p.1]],
                };
                next.extend(parts.into_iter().map(|q| ([&chosen[..], &[i]].concat(), joined(*b, q))));
            }
        }
        boxes = next;
    }
    Some(boxes.iter().any(|(chosen, b)| {
        let (first, last) = (corners[0][chosen[0]], corners[corners.len() - 1][chosen[chosen.len() - 1]]);
        parts(curves[0], last, first, side).into_iter().any(|q| fits(joined(*b, q)))
    }))
}

fn joined(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// The boxes of the parts of a curve from one place on it to another: a round one has two, less
/// what an arc leaves out. With `side` (a line, and whether to its left), those on that side of it.
fn parts(c: Curve, p: P, q: P, side: Option<(P, P, bool)>) -> Vec<[f64; 4]> {
    let Some((m, r)) = round(c) else { return vec![[p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1)]] };
    let angle = |z: P| (z.1 - m.1).atan2(z.0 - m.0);
    let at = |a: f64| (m.0 + r * a.cos(), m.1 + r * a.sin());
    let mut out = Vec::new();
    for (from, to) in [(p, q), (q, p)] {
        let (start, turn) = (angle(from), (angle(to) - angle(from)).rem_euclid(TAU));
        let middle = at(start + turn / 2.0);
        let off = side.is_some_and(|(a, b, left)| ((b.0 - a.0) * (middle.1 - a.1) - (b.1 - a.1) * (middle.0 - a.0) > 0.0) != left);
        if off || !on(middle, c) {
            continue;
        }
        let mut b = joined([p.0, p.1, p.0, p.1], [q.0, q.1, q.0, q.1]);
        for quarter in 0..4 {
            let a = f64::from(quarter) * TAU / 4.0;
            if (a - start).rem_euclid(TAU) < turn {
                let z = at(a);
                b = joined(b, [z.0, z.1, z.0, z.1]);
            }
        }
        out.push(b);
    }
    out
}

/// The ways (see `ways`), at most so many, and whether the search for them looked at everything.
fn find(sk: &Sketch, regions: &[Region], edges: &Value, frame: &Frame, most: usize) -> (Vec<Value>, bool) {
    let mut pool: Vec<(Value, Curve)> = own_curves(sk, regions).into_iter().map(|(id, c)| (json!({"own": id}), c)).collect();
    // (an edge under a curve of the sketch is that curve)
    let known: Vec<Curve> = pool.iter().map(|x| x.1).chain(regions.iter().flatten().filter_map(|(id, _)| drawn(sk, id))).collect();
    pool.extend(in_plane(edges, frame).into_iter().filter(|c| !known.iter().any(|o| same(*o, *c))).map(|c| (written(c), c)));
    for whole in (0..pool.len()).filter(|&n| is_arc_edge(&pool[n])).filter_map(|n| whole(pool[n].1)).collect::<Vec<_>>() {
        if !known.iter().chain(pool.iter().map(|x| &x.1)).any(|o| same(*o, whole)) {
            pool.push((written(whole), whole));
        }
    }
    let mut used_in: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    let mut around = Around { beside: BTreeMap::new(), alone: BTreeSet::new(), size: pool.len() };
    for (k, region) in regions.iter().enumerate() {
        for (n, (id, _)) in region.iter().enumerate().filter(|(_, x)| x.0.starts_with('?')) {
            used_in.entry(id).or_default().insert(k);
            let next = [&region[(n + 1) % region.len()].0, &region[(n + region.len() - 1) % region.len()].0];
            around.beside.entry(id).or_default().extend(next.into_iter().filter(|o| *o != id).map(String::as_str));
            if region.iter().all(|x| x.0 == *id) {
                around.alone.insert(id);
            }
        }
    }
    let mut steps = STEPS;
    let mut whole = true;
    let mut found: Vec<(Way, BTreeSet<BTreeSet<String>>)> = vec![(Way::new(), BTreeSet::new())];     // (and the regions so far)
    for region in regions {
        let unknown: BTreeSet<&str> = region.iter().map(|x| x.0.as_str()).filter(|id| id.starts_with('?')).collect();
        if unknown.is_empty() {
            continue;
        }
        let mut next: Vec<(Way, BTreeSet<BTreeSet<String>>)> = Vec::new();
        let mut keys = BTreeSet::new();
        for (way, made) in &found {
            fill(way, &unknown, &around, &pool, sk, &mut steps, &mut |full| {
                let mut made = made.clone();
                made.insert(region.iter().map(|(id, _)| full.get(id.as_str()).map_or(id.clone(), usize::to_string)).collect());
                let shared: Vec<(&str, usize)> = full.iter().filter(|(id, _)| used_in[*id].len() > 1).map(|(id, n)| (*id, *n)).collect();
                if keys.insert((made.clone(), shared)) {
                    if next.len() < KEPT { next.push((full.clone(), made)); } else { whole = false; }
                }
            });
        }
        if next.is_empty() && unknown.iter().all(|id| used_in[id].len() == 1) {
            if let Some(gaps) = closed(sk, region) {
                let names: BTreeSet<&str> = gaps.values().copied().collect();
                let at: BTreeMap<&str, usize> = names.iter().enumerate().map(|(n, id)| (*id, pool.len() + n)).collect();
                pool.extend(names.iter().filter_map(|id| Some((json!({"own": id}), drawn(sk, id)?))));
                for (mut way, mut made) in found {
                    way.extend(gaps.iter().map(|(id, o)| (*id, at[o])));
                    made.insert(region.iter().map(|x| x.0.clone()).collect());
                    next.push((way, made));
                }
            }
        }
        found = next;
    }
    // (tried first: a number that stands for the line on both sides of it)
    let split = split_line(sk, regions);
    let mut seen = BTreeSet::new();
    let found: Vec<Value> = found.into_iter().filter(|(full, made)| !full.is_empty() && seen.insert(made.clone())).take(most)
        .map(|(full, _)| Value::Object(full.into_iter().map(|(id, n)| (id.to_string(), pool[n].0.clone())).collect::<Map<_, _>>()))
        .flat_map(|way| if halved(sk, regions, &way) {
            ["left", "right"].map(|side| { let mut w = way.clone(); w[HALF] = json!(side); w }).to_vec()
        } else {
            vec![way]
        })
        .collect();
    (split.iter().cloned().chain(found.into_iter().filter(|w| Some(w) != split.as_ref())).collect(), whole && steps > 0)
}

/// A line cut in two can leave one part under a number no curve record has: where every `?n` has
/// the same line before and after it, each is that line.
fn split_line(sk: &Sketch, regions: &[Region]) -> Option<Value> {
    let mut out: Map<String, Value> = Map::new();
    for region in regions {
        for (n, (id, _)) in region.iter().enumerate().filter(|(_, x)| x.0.starts_with('?')) {
            let (before, after) = (&region[(n + region.len() - 1) % region.len()].0, &region[(n + 1) % region.len()].0);
            let line = json!({"own": before});
            if before != after || !matches!(drawn(sk, before), Some(Curve::Line(..))) || out.insert(id.clone(), line.clone()).is_some_and(|x| x != line) {
                return None;
            }
        }
    }
    (!out.is_empty()).then(|| Value::Object(out))
}

/// The key of a way that says which side of its line a half disc lies.
const HALF: &str = "half";

/// Whether a region is a circle and one line across it, which bound two regions alike: the record
/// that names the line by an old number says nothing of the side.
fn halved(sk: &Sketch, regions: &[Region], way: &Value) -> bool {
    apply(sk, regions, way).is_some_and(|(sk, regions)| regions.iter().any(|r| half(&sk, r).is_some()))
}

/// The line and the circle of such a region.
fn half<'a>(sk: &Sketch, region: &'a Region) -> Option<(&'a str, &'a str)> {
    let named: BTreeSet<&str> = region.iter().map(|x| x.0.as_str()).collect();
    let (circle, line) = (named.iter().find(|id| id.starts_with('c'))?, named.iter().find(|id| id.starts_with('l'))?);
    let (Curve::Circle(m, r), Curve::Line(a, b)) = (drawn(sk, circle)?, drawn(sk, line)?) else { return None };
    (named.len() == 2 && off_segment(m, a, b) < NEAR && dist(a, m) > r - NEAR && dist(b, m) > r - NEAR).then_some((line, circle))
}

/// The curves next to each `?n` in any region, and those that are a whole region's outline.
struct Around<'a> {
    beside: BTreeMap<&'a str, BTreeSet<&'a str>>,
    alone: BTreeSet<&'a str>,
    /// How many of the pool's curves can be taken.
    size: usize,
}

/// The curve of the sketch to take for each `?n` of a region whose other curves meet across it: the
/// one before it. An old curve drawn over with the same curve bounds nothing.
fn closed<'a>(sk: &Sketch, region: &'a Region) -> Option<BTreeMap<&'a str, &'a str>> {
    let ring: Vec<&str> = region.iter().map(|x| x.0.as_str()).collect();
    let count = ring.len();
    let mut out = BTreeMap::new();
    for (n, id) in ring.iter().enumerate().filter(|(_, id)| id.starts_with('?')) {
        let before = (1..count).map(|k| ring[(n + count - k) % count]).find(|o| !o.starts_with('?'))?;
        let after = (1..count).map(|k| ring[(n + k) % count]).find(|o| !o.starts_with('?'))?;
        if ring.iter().filter(|o| *o == id).count() > 1 || before == after || !meet(drawn(sk, before)?, drawn(sk, after)?) {
            return None;
        }
        out.insert(*id, before);
    }
    Some(out)
}

fn is_arc_edge(x: &(Value, Curve)) -> bool { matches!(x.1, Curve::Arc(..)) && x.0.get("arc").is_some() }

fn whole(c: Curve) -> Option<Curve> { round(c).map(|(m, r)| Curve::Circle(m, r)) }

/// Every way to go on from `way` with the unknown curves of one region; the one next to the most
/// curves already known goes first.
fn fill<'a>(way: &Way<'a>, unknown: &BTreeSet<&'a str>, around: &Around<'a>, pool: &[(Value, Curve)], sk: &Sketch, steps: &mut usize, out: &mut dyn FnMut(&Way<'a>)) {
    let beside = &around.beside;
    let known = |id: &&str| beside[id].iter().filter(|o| !o.starts_with('?') || way.contains_key(*o)).count();
    let mut next: Option<(&'a str, usize)> = None;       // (the first of the most)
    for id in unknown.iter().filter(|id| !way.contains_key(*id)) {
        let n = known(id);
        if next.is_none_or(|x| n > x.1) {
            next = Some((id, n));
        }
    }
    let Some((id, _)) = next else { return out(way) };
    let near: Vec<Curve> = beside[id].iter().filter_map(|o| way.get(o).map(|n| pool[*n].1).or_else(|| drawn(sk, o))).collect();
    for (n, (_, curve)) in pool.iter().enumerate().take(around.size) {
        if *steps == 0 {
            return;
        }
        *steps -= 1;
        // (a curve that is a whole region's outline closes by itself)
        if way.values().any(|x| *x == n) || around.alone.contains(id) && !matches!(curve, Curve::Circle(..)) || !near.iter().all(|o| meet(*curve, *o)) {
            continue;
        }
        // (an edge's whole circle only where no edge on it does)
        if matches!(curve, Curve::Circle(..)) && !around.alone.contains(id) && pool.iter().any(|x| is_arc_edge(x)
            && whole(x.1).is_some_and(|c| same(c, *curve)) && near.iter().all(|o| meet(x.1, *o))) {
            continue;
        }
        let mut full = way.clone();
        full.insert(id, n);
        fill(&full, unknown, around, pool, sk, steps, out);
    }
}

/// The sketch with those edges drawn, and the regions by its curves.
pub fn apply(sk: &Sketch, regions: &[Region], way: &Value) -> Option<(Sketch, Vec<Region>)> {
    let mut sk = sk.clone();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for (id, c) in way.as_object()?.iter().filter(|(id, _)| *id != HALF) {
        let (kind, v) = c.as_object()?.iter().next()?;
        if kind == "own" {
            names.insert(id.clone(), v.as_str()?.to_string());
            continue;
        }
        let v: Vec<f64> = v.as_array()?.iter().filter_map(Value::as_f64).collect();
        let mut point = |x: f64, y: f64| {
            if let Some((id, _)) = sk.points.iter().find(|(_, p)| dist(**p, (x, y)) < 1e-9) { return *id; }
            let id = sk.points.keys().max().map_or(1, |m| m + 1);
            sk.points.insert(id, (x, y));
            id
        };
        let name = match (kind.as_str(), v.len()) {
            ("line", 4) => { let x = (point(v[0], v[1]), point(v[2], v[3])); sk.lines.push(x); format!("l{}", sk.lines.len()) }
            ("arc", 6) => {
                let x = (point(v[0], v[1]), point(v[2], v[3]), point(v[4], v[5]));
                sk.arcs.push(x);
                sk.arc_starts.insert(sk.arcs.len() - 1, x.0);
                format!("a{}", sk.arcs.len())
            }
            ("circle", 3) => { let m = point(v[0], v[1]); sk.circles.push((m, v[2])); format!("c{}", sk.circles.len()) }
            _ => return None,
        };
        names.insert(id.clone(), name);
    }
    let mut out = Vec::new();
    for region in regions {
        let mut run: Region = Vec::new();
        for (id, side) in region {
            // (one drawn over, after the curve it is taken as, is no other part of the outline)
            if !id.starts_with('?') {
                run.push((id.clone(), *side));
            } else {
                let name = names.get(id)?;
                if run.last().is_none_or(|x| x.0 != *name) {
                    run.push((name.clone(), None));
                }
            }
        }
        if run.len() > 1 && region[0].0.starts_with('?') && run[0].0 == run[run.len() - 1].0 {
            run.remove(0);
        }
        if let Some(side) = way[HALF].as_str() {
            if let Some((line, circle)) = half(&sk, &run).map(|(l, c)| (l.to_string(), c.to_string())) {
                let side = if side == "left" { "left" } else { "right" };
                run = vec![(line, Some(side)), (circle, Some("inside"))];
            }
        }
        out.push(run);
    }
    if let Some(sided) = told_apart(&sk, regions, &out, &names) {
        out = sided;
    }
    Some((sk, out))
}

/// The regions with the side of each circle taken for a `?n`, where two of them have the same curves
/// and only the sides tell which is which. The record's side of a `?n` is left or right of a curve
/// whose direction is not known, the same in every region. Nothing lies outside both of two circles
/// and is bounded by them alone, which rules a direction out. None where that leaves not just one.
fn told_apart(sk: &Sketch, regions: &[Region], taken: &[Region], names: &BTreeMap<String, String>) -> Option<Vec<Region>> {
    let sets: Vec<BTreeSet<&str>> = taken.iter().map(|r| r.iter().map(|x| x.0.as_str()).collect()).collect();
    if !sets.iter().enumerate().any(|(n, s)| sets[..n].contains(s)) {
        return None;
    }
    let circle = |id: &str| matches!(drawn(sk, id), Some(Curve::Circle(..)));
    // (one circle for two numbers has no one direction)
    let circles: BTreeMap<&str, &str> = names.iter().filter(|(_, c)| circle(c)).map(|(id, c)| (c.as_str(), id.as_str())).collect();
    if circles.is_empty() || circles.len() > 4 || circles.len() != names.len() {
        return None;
    }
    let mut kept: Option<Vec<Region>> = None;
    for turn in 0..1usize << circles.len() {
        let mut out = taken.to_vec();
        for (region, run) in regions.iter().zip(&mut out) {
            for (c, side) in run.iter_mut().filter(|x| x.1.is_none()) {
                let n = circles.keys().position(|k| *k == c.as_str())?;
                let of: BTreeSet<_> = region.iter().filter(|x| x.0 == circles[c.as_str()]).map(|x| x.1).collect();
                let left = match of.iter().next()? { Some(s) if of.len() == 1 => *s == "left", _ => return None };
                *side = Some(if left == (turn >> n & 1 == 0) { "inside" } else { "outside" });
            }
        }
        let unbounded = out.iter().zip(&sets).any(|(r, set)| set.len() <= 2 && r.iter().all(|x| x.1 == Some("outside")));
        if !unbounded && kept.replace(out).is_some() {
            return None;
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    const FRAME: Frame = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0, 0.0, 0.01]);     // 10 mm up

    fn edge(start: P, end: P, mid: P, length: f64, z: f64) -> Value {
        json!({"start": [start.0, start.1, z], "end": [end.0, end.1, z], "mid": [mid.0, mid.1, z], "length": length})
    }

    fn ring(x: f64, y: f64, r: f64, z: f64) -> Value { edge((x + r, y), (x + r, y), (x - r, y), TAU * r, z) }

    /// Two upright lines 2 mm apart, 10 mm long, and the region between them that an edge closes.
    fn strip() -> (Sketch, Vec<Region>) {
        let mut sk = Sketch::default();
        sk.points.extend([(1, (-0.001, -0.005)), (2, (-0.001, 0.005)), (3, (0.001, -0.005)), (4, (0.001, 0.005))]);
        sk.lines = vec![(1, 2), (3, 4)];
        let side = |c: &str, s| (c.to_string(), s);
        (sk, vec![vec![side("l1", Some("right")), side("?4", None), side("l2", Some("left")), side("?4", None)]])
    }

    fn numbers(v: &Value) -> Vec<f64> { v.as_array().unwrap().iter().map(|x| (x.as_f64().unwrap() * 1e12).round() / 1e12).collect() }

    #[test]
    fn a_box_is_that_of_the_outline_and_not_of_its_whole_curves() {
        // a disc of radius 5 and the line x = 3 across it, longer than the chord: two parts
        let mut sk = Sketch::default();
        sk.points.extend([(1, (0.0, 0.0)), (2, (3.0, -9.0)), (3, (3.0, 9.0))]);
        sk.circles = vec![(1, 5.0)];
        sk.lines = vec![(2, 3)];
        let region: Region = vec![("c1".into(), None), ("l1".into(), None)];
        let has = |x: f64, y: f64, d: f64| has_box(&sk, &region, &[x, y, 0.01, d], &FRAME);
        assert_eq!(has(4.0, 0.0, 2.0_f64.hypot(8.0)), Some(true)); // (right of the line)
        assert_eq!(has(-1.0, 0.0, 8.0_f64.hypot(10.0)), Some(true)); // (left of it)
        assert_eq!(has(0.0, 0.0, 10.0_f64.hypot(18.0)), Some(false));
        assert_eq!(has_box(&sk, &region, &[4.0, 0.0, 0.5, 8.0], &FRAME), None); // (off the plane)
        assert_eq!(has_box(&sk, &vec![("c1".into(), None)], &[0.0, 0.0, 0.01, 10.0 * 2.0_f64.sqrt()], &FRAME), Some(true));
        // a half disc is on the side its line says
        sk.points.insert(2, (0.0, -9.0));
        sk.points.insert(3, (0.0, 9.0));
        let sided = |side| has_box(&sk, &vec![("l1".into(), Some(side)), ("c1".into(), Some("inside"))], &[2.5, 0.0, 0.01, 5.0_f64.hypot(10.0)], &FRAME);
        assert_eq!((sided("right"), sided("left")), (Some(true), Some(false)));
    }

    #[test]
    fn a_number_between_two_parts_of_one_line_is_that_line() {
        let (sk, _) = strip();
        let side = |c: &str, s| (c.to_string(), s);
        let regions = vec![vec![side("l1", Some("right")), side("l2", Some("inside")), side("l1", Some("right")), side("?4", None)]];
        let got = ways(&sk, &regions, &json!([]), &FRAME);
        assert_eq!(got[0], json!({"?4": {"own": "l1"}}));
        let (_, by) = apply(&sk, &regions, &got[0]).unwrap();
        assert_eq!(by[0].iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["l1", "l2", "l1"]);
    }

    #[test]
    fn the_edge_in_the_plane_that_meets_the_curves_beside_it() {
        let (sk, regions) = strip();
        let edges = json!([ring(0.0, 0.0, 2.0, 10.0), ring(0.0, 0.0, 2.0, 10.0), ring(0.0, 0.0, 3.0, 0.0), ring(20.0, 0.0, 2.0, 10.0), ring(0.0, 0.0, 0.5, 10.0)]);
        let got = ways(&sk, &regions, &edges, &FRAME);
        assert_eq!(got.len(), 1); // (once; not the one lower down, nor those that reach neither line)
        assert_eq!(numbers(&got[0]["?4"]["circle"]), [0.0, 0.0, 0.002]);
        let (with, by) = apply(&sk, &regions, &got[0]).unwrap();
        assert_eq!(by[0].iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["l1", "c1", "l2", "c1"]);
        assert_eq!((with.circles.len(), sk.circles.len()), (1, 0));
    }

    #[test]
    fn lines_and_arcs_and_no_splines() {
        let (sk, regions) = strip();
        let h = 2.0 * 0.5f64.sqrt();
        let line = edge((-5.0, 1.0), (5.0, 1.0), (0.0, 1.0), 10.0, 10.0);
        let edges = json!([line, edge((2.0, 0.0), (0.0, 2.0), (h, h), PI, 10.0), edge((0.0, 0.0), (4.0, 0.0), (2.0, 1.0), 9.0, 10.0)]);
        let curves = in_plane(&edges, &FRAME);
        assert_eq!(curves.len(), 2);
        assert!(matches!(curves[0], Curve::Line(..)));
        assert_eq!(numbers(&written(curves[1])["arc"]), [0.002, 0.0, 0.0, 0.002, 0.0, 0.0]);
        let got = ways(&sk, &regions, &json!([line]), &FRAME);
        let (with, by) = apply(&sk, &regions, &got[0]).unwrap();
        assert_eq!((by[0][1].0.as_str(), with.lines.len()), ("l3", 3));
    }

    #[test]
    fn a_curve_drawn_again_has_another_number() {
        // the strip closed by a line at the top and one at the bottom, named by the numbers of old ones
        let (mut sk, mut regions) = strip();
        regions[0][1].0 = "?7".into();
        regions[0][3].0 = "?8".into();
        sk.lines.extend([(2, 4), (1, 3), (1, 4)]);
        sk.construction.insert(4);
        let got = ways(&sk, &regions, &Value::Null, &FRAME);
        assert_eq!(got, [json!({"?7": {"own": "l3"}, "?8": {"own": "l4"}})]);      // (the other way round is the same region)
        let (with, by) = apply(&sk, &regions, &got[0]).unwrap();
        assert_eq!(by[0].iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["l1", "l3", "l2", "l4"]);
        assert_eq!(with.lines, sk.lines);
        // an edge of the body under one of them is no other way
        assert_eq!(ways(&sk, &regions, &json!([edge((-1.0, 5.0), (1.0, 5.0), (0.0, 5.0), 2.0, 10.0)]), &FRAME), got);
        // with one line gone, the body's edge there closes it
        sk.lines.truncate(3);
        sk.construction.clear();
        let got = ways(&sk, &regions, &json!([edge((-1.0, -5.0), (1.0, -5.0), (0.0, -5.0), 2.0, 10.0)]), &FRAME);
        assert_eq!((got.len(), &got[0]["?7"], got[0]["?8"].get("line").is_some()), (1, &json!({"own": "l3"}), true));
    }

    #[test]
    fn a_curve_alone_is_a_circle() {
        let (mut sk, _) = strip();
        sk.points.insert(5, (0.02, 0.0));
        sk.circles.push((5, 0.003));
        assert_eq!(ways(&sk, &[vec![("?9".into(), None)]], &Value::Null, &FRAME), [json!({"?9": {"own": "c1"}})]);
    }

    fn kinds(way: &Value) -> BTreeSet<String> { way.as_object().unwrap().values().flat_map(|v| v.as_object().unwrap().keys().cloned()).collect() }

    #[test]
    fn an_arc_is_taken_where_it_reaches_and_its_circle_where_not() {
        // two arcs of one circle left on the body: over the strip's top, and off to its side
        let h = 3f64.sqrt();
        let (top, side) = (edge((h, 1.0), (-h, 1.0), (0.0, 2.0), 4.0 * PI / 3.0, 10.0), edge((h, -1.0), (h, 1.0), (2.0, 0.0), 2.0 * PI / 3.0, 10.0));
        let (mut sk, _) = strip();
        sk.lines.push((1, 3));
        let region = [vec![("l1".to_string(), Some("right")), ("?7".into(), None), ("l2".into(), Some("left")), ("?8".into(), None)]];
        let got = ways(&sk, &region, &json!([top, side]), &FRAME);
        assert_eq!((got.len(), kinds(&got[0])), (1, ["arc".to_string(), "own".into()].into()));
        let got = ways(&sk, &region, &json!([side]), &FRAME);
        assert_eq!((got.len(), kinds(&got[0])), (1, ["circle".to_string(), "own".into()].into()));
    }

    #[test]
    fn one_number_meets_its_neighbours_in_every_region() {
        // two strips that end at one circle; an arc over the first alone is not that number
        let (mut sk, mut regions) = strip();
        sk.points.extend([(5, (0.010, -0.008)), (6, (0.010, 0.008)), (7, (0.012, -0.008)), (8, (0.012, 0.008)),
                          (9, (0.001, 0.004)), (10, (-0.001, 0.004)), (11, (0.0, 0.0)), (12, (0.0, 0.0))]);
        sk.lines.extend([(5, 6), (7, 8)]);
        sk.arcs.push((9, 10, 11));
        sk.circles.push((12, 0.0122));
        regions.push(regions[0].iter().map(|(id, side)| (match id.as_str() { "l1" => "l3".into(), "l2" => "l4".into(), _ => id.clone() }, *side)).collect());
        assert!(ways(&sk, &regions, &Value::Null, &FRAME).is_empty());      // (the circle passes over the first strip)
        sk.points.insert(1, (-0.001, -0.013));
        sk.points.insert(3, (0.001, -0.013));
        assert_eq!(ways(&sk, &regions, &Value::Null, &FRAME), [json!({"?4": {"own": "c1"}})]);
    }

    #[test]
    fn a_region_closes_without_curves_drawn_over() {
        // a triangle whose record names two old curves between sides that meet
        let mut sk = Sketch::default();
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.004, 0.0)), (3, (0.0, 0.003))]);
        sk.lines = vec![(1, 2), (2, 3), (3, 1)];
        let sides: Region = ["l1", "l2", "l3"].map(|l| (l.to_string(), Some("left"))).to_vec();
        let region = [[vec![("?8".to_string(), None)], sides.clone(), vec![("?7".into(), None)]].concat()];
        let got = ways(&sk, &region, &Value::Null, &FRAME);
        assert_eq!(got, [json!({"?7": {"own": "l3"}, "?8": {"own": "l3"}})]);
        assert_eq!(apply(&sk, &region, &got[0]).unwrap().1, [sides]);
        // not where they do not
        sk.points.insert(4, (0.0, 0.001));
        sk.lines[2] = (3, 4);
        assert!(ways(&sk, &region, &Value::Null, &FRAME).is_empty());
    }

    #[test]
    fn a_circle_cut_by_a_line_is_taken_on_either_side() {
        let mut sk = Sketch::default();
        sk.points.extend([(1, (-0.004, 0.0)), (2, (0.004, 0.0)), (3, (0.0, 0.0))]);
        sk.lines = vec![(1, 2)];
        sk.circles = vec![(3, 0.003)];
        let regions = [vec![("?2".to_string(), None), ("c1".into(), None)]];
        let got = ways(&sk, &regions, &Value::Null, &FRAME);
        assert_eq!(got, [json!({"?2": {"own": "l1"}, "half": "left"}), json!({"?2": {"own": "l1"}, "half": "right"})]);
        assert_eq!(apply(&sk, &regions, &got[1]).unwrap().1, [vec![("l1".to_string(), Some("right")), ("c1".into(), Some("inside"))]]);
    }

    #[test]
    fn regions_of_the_same_circles_are_told_apart_by_the_side_of_the_record() {
        let mut sk = Sketch::default();
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.006, 0.0))]);
        sk.circles = vec![(1, 0.015), (2, 0.015)];
        let way = json!({"?3": {"own": "c2"}});
        let region = |r: &[(&str, Option<&'static str>)]| -> Region { r.iter().map(|(c, s)| (c.to_string(), *s)).collect() };
        let (inside, outside) = (Some("inside"), Some("outside"));
        for (one, other) in [("left", "right"), ("right", "left")] {       // (whichever way the record runs)
            let regions = [region(&[("c1", outside), ("?3", Some(one))]), region(&[("c1", inside), ("?3", Some(one))]),
                           region(&[("?3", Some(other)), ("c1", inside)])];
            assert_eq!(apply(&sk, &regions, &way).unwrap().1, [region(&[("c1", outside), ("c2", inside)]),
                region(&[("c1", inside), ("c2", inside)]), region(&[("c2", outside), ("c1", inside)])]);
        }
        // left alone where no two regions are alike, where a side is not known, or where either way would do
        for regions in [vec![region(&[("c1", outside), ("?3", Some("left"))])],
                        vec![region(&[("c1", outside), ("?3", Some("left"))]), region(&[("c1", inside), ("?3", None)])],
                        vec![region(&[("c1", inside), ("?3", Some("left"))]), region(&[("c1", inside), ("?3", Some("right"))])]] {
            let got = apply(&sk, &regions, &way).unwrap().1;
            assert!(got.iter().flatten().filter(|x| x.0 == "c2").all(|x| x.1.is_none()));
        }
    }

    #[test]
    fn no_edge_no_way() {
        let (sk, regions) = strip();
        assert!(ways(&sk, &regions, &json!([]), &FRAME).is_empty());
        assert!(apply(&sk, &regions, &json!({})).is_none());
    }
}
