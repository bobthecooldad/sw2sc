//! Picked sketch regions that end at edges of the body the sketch lies on. Python's `sw2sc.edge_regions`.
//!
//! SolidWorks closes a region of a sketch with the model edges in the sketch's plane too. The
//! region's record names such an edge by a number no curve record of the sketch has. A curve deleted
//! and drawn again after the region was picked leaves such a number too: the new one has another. The
//! rebuild looks for it among the curves of the sketch no region names, and among the edges the body
//! has at that point in the sketch's plane: one that meets each curve the record puts next to it. An
//! edge is then drawn in the sketch, and the region picked.
use std::collections::{BTreeMap, BTreeSet};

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
enum Curve {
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

/// Whether two curves meet, an arc taken as its whole circle.
fn meet(a: Curve, b: Curve) -> bool {
    let round = |c: Curve| match c { Curve::Circle(m, r) => Some((m, r)), Curve::Arc(p, _, m) => Some((m, dist(p, m))), Curve::Line(..) => None };
    match (a, b) {
        (Curve::Line(p, q), Curve::Line(u, v)) => {
            let side = |a: P, b: P, c: P| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
            side(p, q, u) * side(p, q, v) < 0.0 && side(u, v, p) * side(u, v, q) < 0.0
                || off_segment(p, u, v).min(off_segment(q, u, v)).min(off_segment(u, p, q)).min(off_segment(v, p, q)) < NEAR
        }
        (Curve::Line(p, q), other) | (other, Curve::Line(p, q)) => {
            let (m, r) = round(other).unwrap();
            off_segment(m, p, q) < r + NEAR && dist(m, p).max(dist(m, q)) > r - NEAR
        }
        _ => {
            let ((m, r), (n, s)) = (round(a).unwrap(), round(b).unwrap());
            let d = dist(m, n);
            d < r + s + NEAR && d > (r - s).abs() - NEAR
        }
    }
}

fn drawn(sk: &Sketch, id: &str) -> Option<Curve> {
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
/// edges. Each meets the curves next to it in its region.
pub fn ways(sk: &Sketch, regions: &[Region], edges: &Value, frame: &Frame) -> Vec<Value> {
    let mut pool: Vec<(Value, Curve)> = own_curves(sk, regions).into_iter().map(|(id, c)| (json!({"own": id}), c)).collect();
    // (an edge under a curve of the sketch is that curve)
    let known: Vec<Curve> = pool.iter().map(|x| x.1).chain(regions.iter().flatten().filter_map(|(id, _)| drawn(sk, id))).collect();
    pool.extend(in_plane(edges, frame).into_iter().filter(|c| !known.iter().any(|o| same(*o, *c))).map(|c| (written(c), c)));
    let mut used_in: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for (k, region) in regions.iter().enumerate() {
        for (id, _) in region.iter().filter(|x| x.0.starts_with('?')) {
            used_in.entry(id).or_default().insert(k);
        }
    }
    let mut steps = STEPS;
    let mut found: Vec<(Way, BTreeSet<BTreeSet<String>>)> = vec![(Way::new(), BTreeSet::new())];     // (and the regions so far)
    for region in regions {
        let mut beside: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for (n, (id, _)) in region.iter().enumerate().filter(|(_, x)| x.0.starts_with('?')) {
            let next = [&region[(n + 1) % region.len()].0, &region[(n + region.len() - 1) % region.len()].0];
            beside.entry(id).or_default().extend(next.into_iter().filter(|o| *o != id).map(String::as_str));
        }
        if beside.is_empty() {
            continue;
        }
        let mut next: Vec<(Way, BTreeSet<BTreeSet<String>>)> = Vec::new();
        let mut keys = BTreeSet::new();
        for (way, made) in &found {
            fill(way, &beside, &pool, sk, &mut steps, &mut |full| {
                let mut made = made.clone();
                made.insert(region.iter().map(|(id, _)| full.get(id.as_str()).map_or(id.clone(), usize::to_string)).collect());
                let shared: Vec<(&str, usize)> = full.iter().filter(|(id, _)| used_in[*id].len() > 1).map(|(id, n)| (*id, *n)).collect();
                if next.len() < KEPT && keys.insert((made.clone(), shared)) {
                    next.push((full.clone(), made));
                }
            });
        }
        found = next;
    }
    let mut seen = BTreeSet::new();
    found.into_iter().filter(|(full, made)| !full.is_empty() && seen.insert(made.clone())).take(WAYS)
        .map(|(full, _)| Value::Object(full.into_iter().map(|(id, n)| (id.to_string(), pool[n].0.clone())).collect::<Map<_, _>>())).collect()
}

/// Every way to go on from `way` with the unknown curves of one region; the one next to the most
/// curves already known goes first.
fn fill<'a>(way: &Way<'a>, beside: &BTreeMap<&'a str, BTreeSet<&'a str>>, pool: &[(Value, Curve)], sk: &Sketch, steps: &mut usize, out: &mut dyn FnMut(&Way<'a>)) {
    let known = |id: &&str| beside[id].iter().filter(|o| !o.starts_with('?') || way.contains_key(*o)).count();
    let mut next: Option<(&'a str, usize)> = None;       // (the first of the most)
    for id in beside.keys().filter(|id| !way.contains_key(*id)) {
        let n = known(id);
        if next.is_none_or(|x| n > x.1) {
            next = Some((id, n));
        }
    }
    let Some((id, _)) = next else { return out(way) };
    let near: Vec<Curve> = beside[id].iter().filter_map(|o| way.get(o).map(|n| pool[*n].1).or_else(|| drawn(sk, o))).collect();
    for (n, (_, curve)) in pool.iter().enumerate() {
        if *steps == 0 {
            return;
        }
        *steps -= 1;
        // (a curve that is a whole region's outline closes by itself)
        if way.values().any(|x| *x == n) || beside[id].is_empty() && !matches!(curve, Curve::Circle(..)) || !near.iter().all(|o| meet(*curve, *o)) {
            continue;
        }
        let mut full = way.clone();
        full.insert(id, n);
        fill(&full, beside, pool, sk, steps, out);
    }
}

/// The sketch with those edges drawn, and the regions by its curves.
pub fn apply(sk: &Sketch, regions: &[Region], way: &Value) -> Option<(Sketch, Vec<Region>)> {
    let mut sk = sk.clone();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for (id, c) in way.as_object()? {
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
    let regions = regions.iter().map(|r| r.iter().map(|(id, side)| {
        if id.starts_with('?') { names.get(id).map(|n| (n.clone(), None)) } else { Some((id.clone(), *side)) }
    }).collect::<Option<Region>>()).collect::<Option<Vec<_>>>()?;
    Some((sk, regions))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{PI, TAU};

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

    #[test]
    fn no_edge_no_way() {
        let (sk, regions) = strip();
        assert!(ways(&sk, &regions, &json!([]), &FRAME).is_empty());
        assert!(apply(&sk, &regions, &json!({})).is_none());
    }
}
