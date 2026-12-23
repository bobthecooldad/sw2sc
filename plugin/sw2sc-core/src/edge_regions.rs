//! Picked sketch regions that end at edges of the body the sketch lies on. Python's `sw2sc.edge_regions`.
//!
//! SolidWorks closes a region of a sketch with the model edges in the sketch's plane too. The
//! region's record names such an edge by a number no curve record of the sketch has. The rebuild
//! looks for it among the edges the body has at that point: the ones in the sketch's plane that meet
//! each curve the record puts next to it. The edge is then drawn in the sketch, and the region picked.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use crate::features::regions::Region;
use crate::features::{Frame, Sketch};

/// How far (m) a curve can be from the edge it ends at.
const NEAR: f64 = 1e-6;
/// The most ways to take the edges that are tried.
const WAYS: usize = 8;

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
        let same = |o: &Curve| match (*o, curve) {
            (Curve::Line(p, q), Curve::Line(u, v)) => dist(p, u).max(dist(q, v)) < NEAR || dist(p, v).max(dist(q, u)) < NEAR,
            (Curve::Arc(p, q, m), Curve::Arc(u, v, n)) => dist(p, u).max(dist(q, v)).max(dist(m, n)) < NEAR,
            (Curve::Circle(m, r), Curve::Circle(n, s)) => dist(m, n).max((r - s).abs()) < NEAR,
            _ => false,
        };
        if !out.iter().any(same) {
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

/// The ways to take each edge the regions name (`?n`) for one of the body's.
pub fn ways(sk: &Sketch, regions: &[Region], edges: &Value, frame: &Frame) -> Vec<Value> {
    let mut beside: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for region in regions {
        for (n, (id, _)) in region.iter().enumerate() {
            if id.starts_with('?') {
                let to = beside.entry(id).or_default();
                to.extend([region[(n + 1) % region.len()].0.as_str(), region[(n + region.len() - 1) % region.len()].0.as_str()].into_iter().filter(|o| *o != id));
            }
        }
    }
    let all = in_plane(edges, frame);
    // (not one the sketch has a curve on already: the record would name that)
    let own: Vec<Curve> = (0..sk.circles.len()).filter(|n| !sk.construction_circles.contains(n)).filter_map(|n| drawn(sk, &format!("c{}", n + 1))).collect();
    let mut out: Vec<Map<String, Value>> = vec![Map::new()];
    for (id, others) in &beside {
        let near: Vec<Curve> = others.iter().filter_map(|o| drawn(sk, o)).collect();
        let fit: Vec<Curve> = all.iter().copied().filter(|c| near.iter().all(|o| meet(*c, *o)))
            .filter(|c| !own.iter().any(|o| matches!((c, o), (Curve::Circle(m, r), Curve::Circle(n, s)) if dist(*m, *n).max((r - s).abs()) < NEAR))).collect();
        let mut next = Vec::new();
        for way in &out {
            for c in &fit {
                let v = written(*c);
                if !way.values().any(|o| *o == v) && next.len() < WAYS {
                    let mut w = way.clone();
                    w.insert(id.to_string(), v);
                    next.push(w);
                }
            }
        }
        out = next;
    }
    out.into_iter().filter(|w| !w.is_empty()).map(Value::Object).collect()
}

/// The sketch with those edges drawn, and the regions by its curves.
pub fn apply(sk: &Sketch, regions: &[Region], way: &Value) -> Option<(Sketch, Vec<Region>)> {
    let mut sk = sk.clone();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for (id, c) in way.as_object()? {
        let (kind, v) = c.as_object()?.iter().next()?;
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
    fn no_edge_no_way() {
        let (sk, regions) = strip();
        assert!(ways(&sk, &regions, &json!([]), &FRAME).is_empty());
        assert!(apply(&sk, &regions, &json!({})).is_none());
    }
}
