//! Ribs: a wall grown from an open sketch contour to the body, read from the rib's own record
//! (as the Python `ribs.py`).
//!
//! The record keeps the wall's thickness as its dimension D1 and, 31 or 29 bytes past that value, the
//! dimension's two ends in the model (6 doubles, m): one on each face of the wall. Where they lie
//! against the sketch says on which side of it the thickness goes. The same two ends follow an
//! extrude's depth. See docs/clean-room.md, "Rib records".

use std::collections::BTreeSet;

use serde_json::{json, Value};

use super::sketch::param_value;
use crate::pyfmt::round;
use super::{f64s, find_in, u32_at, Feature, Frame, Sketch};

const D1: &[u8] = &[0xff, 0xfe, 0xff, 0x02, b'D', 0, b'1', 0];
/// From the thickness to the dimension's two ends; the second in files saved by 2016 or earlier.
const ENDS: [usize; 2] = [31, 29];
/// From the end of the feature's name to its sketch's id.
const PROFILE: usize = 163;
/// From the end of the feature's name to its sketch, where the record holds that itself.
const NESTED: usize = 24;
const NO_THICKNESS: &str = "rib: its thickness isn't read";
/// Whether design.rs writes a rib's `rib_walls`; without it such a rib is left out.
const WRITES_WALLS: bool = true;
/// mm
const TOL: f64 = 1e-4;

type V3 = [f64; 3];

fn dist(a: &[f64], c: &[f64]) -> f64 {
    a.iter().zip(c).map(|(p, q)| (p - q) * (p - q)).sum::<f64>().sqrt()
}

/// A rib's (thickness mm, the two ends of its dimension mm or None); None when unread.
fn read_wall(b: &[u8], start: usize, end: usize) -> Option<(f64, Option<[V3; 2]>)> {
    let end = end.min(b.len());
    let at = find_in(b, D1, start, end)?;
    let t = param_value(b, at)?;
    if !t.is_finite() || !(1e-7 < t.abs() && t.abs() < 10.0) {
        return None;
    }
    let t = t.abs();
    for sign in [1.0, -1.0] {
        let Some(v) = find_in(b, &(sign * t).to_le_bytes(), at, end.min(at + 80)) else { continue };
        for skip in ENDS {
            if v + skip + 48 > end {
                continue;
            }
            let p = f64s::<6>(b, v + skip);
            if p.iter().all(|c| c.is_finite() && c.abs() < 1e4) && (dist(&p[..3], &p[3..]) - t).abs() * 1000.0 < TOL {
                return Some((t * 1000.0, Some([[0, 1, 2].map(|k| p[k] * 1000.0), [3, 4, 5].map(|k| p[k] * 1000.0)])));
            }
        }
    }
    Some((t * 1000.0, None))
}

/// The curves a sketch's record says its feature uses, as (is an arc, index): each selection holds
/// the ids of the curve's two end points. None where there are no selections or one names no curve.
fn chosen_curves(sk: &Sketch, b: &[u8], start: usize, end: usize) -> Option<BTreeSet<(bool, usize)>> {
    const HEAD: &[u8] = &[1, 0, 0, 0, 0xff, 0xff, 0xff, 0xff];
    const TAIL: &[u8] = &[1, 0, 0, 0, 5, 0, 0, 0, 0xff, 0xfe, 0xff];
    let same = |a: u32, c: u32, p: u32, q: u32| (a, c) == (p, q) || (a, c) == (q, p);
    let mut out = BTreeSet::new();
    for w in b.get(start..end.min(b.len()))?.windows(27).filter(|w| w.starts_with(HEAD) && w.ends_with(TAIL)) {
        let (p, q) = (u32_at(w, 8), u32_at(w, 12));
        let arc = sk.arcs.iter().rposition(|a| same(a.0, a.1, p, q)).map(|n| (true, n));
        out.insert(arc.or_else(|| sk.lines.iter().rposition(|l| same(l.0, l.1, p, q)).map(|n| (false, n)))?);
    }
    (!out.is_empty()).then_some(out)
}

/// The ids of the lines a rib uses when no two of them meet: one wall each. `chosen`: the curves
/// its sketch's record selects (see `chosen_curves`).
fn separate_lines(sk: &Sketch, chosen: Option<&BTreeSet<(bool, usize)>>) -> Option<Vec<String>> {
    if !sk.spatial_lines.is_empty() || (0..sk.circles.len()).any(|n| !sk.construction_circles.contains(&n)) || !sk.ellipses.is_empty() || !sk.conics.is_empty() || !sk.splines.is_empty() {
        return None;
    }
    let arcs = match chosen {
        Some(chosen) => chosen.iter().any(|c| c.0),
        None => (0..sk.arcs.len()).any(|n| !sk.arc_construction.contains(&n) && !sk.construction_arcs.contains(&n)),
    };
    let used: Vec<usize> = (0..sk.lines.len()).filter(|n| chosen.map_or(!sk.construction.contains(n), |c| c.contains(&(false, *n)))).collect();
    if arcs || used.len() < 2 {
        return None;
    }
    let mut seen = BTreeSet::new();
    for p in used.iter().flat_map(|&n| [sk.lines[n].0, sk.lines[n].1]) {
        let (u, v) = sk.points.get(&p)?;
        if !seen.insert(((u * 1e7).round() as i64, (v * 1e7).round() as i64)) {
            return None;
        }
    }
    Some(used.into_iter().map(|n| format!("l{}", n + 1)).collect())
}

/// A rib whose record holds its sketch: a second feature on a sketch gets a copy of it, written
/// inside the feature's own record, and the rest of the rib's data follows the copy.
fn read_nested(i: usize, b: &[u8], feats: &mut Vec<Feature>) {
    let start = feats[i].offset;
    let mut after: Vec<(usize, usize)> = feats.iter().enumerate().filter(|(_, g)| g.offset > start).map(|(k, g)| (g.offset, k)).collect();
    after.sort();
    let (Some(at), Some(&(from, k))) = (find_in(b, &[0xff, 0xfe, 0xff], start, b.len().min(start + 40)), after.first()) else { return };
    if feats[k].kind != "sketch" || from != at + 4 + 2 * b[at + 3] as usize + NESTED {
        return;
    }
    let end = after.get(1).map_or(b.len(), |a| a.0);
    let mut walls = Vec::new();
    let mut next = find_in(b, D1, from, end);
    while let Some(d) = next {
        if let Some((t, Some(sides))) = read_wall(b, d, end) {
            walls.push((t, sides));
        }
        next = find_in(b, D1, d + 1, end);
    }
    let ([(t, sides)], Some(sk)) = (walls.as_slice(), feats[k].sketch.as_mut()) else { return };
    if let Some(chosen) = chosen_curves(sk, b, from, end) {
        // the copy keeps the sketch's other curves, which this rib doesn't use
        sk.construction.extend((0..sk.lines.len()).filter(|&n| !chosen.contains(&(false, n))));
        sk.construction_arcs.extend((0..sk.arcs.len()).filter(|&n| !chosen.contains(&(true, n))));
    }
    if open_chain(sk).is_none() {
        feats[i].reason = "rib: its sketch isn't one open chain of curves".into();
        return;
    }
    sk.used = true;
    let name = feats[k].name.clone();
    let f = &mut feats[i];
    (f.kind, f.reason, f.profile) = ("rib".into(), String::new(), Some(name));
    (f.thin_mm, f.rib, f.rib_unnamed) = (Some(*t), Some(*sides), false);
    let prof = feats.remove(k);
    feats.insert(if k < i { i - 1 } else { i }, prof);
}

/// The id of the sketch a rib's record names.
fn profile_id(b: &[u8], start: usize, end: usize) -> Option<u32> {
    let end = end.min(b.len());
    let i = find_in(b, &[0xff, 0xfe, 0xff], start, end.min(start + 40))?;
    let at = i + 4 + 2 * *b.get(i + 3)? as usize + PROFILE;
    (at + 4 <= end).then(|| u32_at(b, at))
}

/// The sketch's drawn curves end to end, each as (its id, the point it starts at, the point it ends
/// at), when they make one open chain.
fn chain_ends(sk: &Sketch) -> Option<Vec<(String, u32, u32)>> {
    if !sk.spatial_lines.is_empty() || (0..sk.circles.len()).any(|n| !sk.construction_circles.contains(&n)) || !sk.ellipses.is_empty() || !sk.conics.is_empty() {
        return None;
    }
    let mut curves: Vec<(String, u32, u32)> = Vec::new();
    curves.extend(sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).map(|(n, l)| (format!("l{}", n + 1), l.0, l.1)));
    curves.extend(sk.arcs.iter().enumerate().filter(|(n, _)| !sk.arc_construction.contains(n) && !sk.construction_arcs.contains(n)).map(|(n, a)| (format!("a{}", n + 1), a.0, a.1)));
    curves.extend(sk.splines.iter().enumerate().filter(|(n, s)| !s.is_empty() && !sk.construction_splines.contains(n)).map(|(n, s)| (format!("s{}", n + 1), s[0], s[s.len() - 1])));
    if curves.is_empty() {
        return None;
    }
    let at = |p: u32| sk.points.get(&p).map(|(u, v)| ((u * 1e7).round() as i64, (v * 1e7).round() as i64));
    let ends: Vec<((i64, i64), (i64, i64))> = curves.iter().map(|(_, a, c)| Some((at(*a)?, at(*c)?))).collect::<Option<_>>()?;
    let meeting = |p: (i64, i64)| ends.iter().map(|e| (e.0 == p) as usize + (e.1 == p) as usize).sum::<usize>();
    let all: Vec<(i64, i64)> = ends.iter().flat_map(|e| [e.0, e.1]).collect();
    if all.iter().any(|&p| meeting(p) > 2) || all.iter().filter(|&&p| meeting(p) == 1).count() != 2 {
        return None;
    }
    let mut here = *all.iter().find(|&&p| meeting(p) == 1)?;
    let mut left: BTreeSet<usize> = (0..curves.len()).collect();
    let mut out = Vec::new();
    while !left.is_empty() {
        let n = *left.iter().find(|&&n| ends[n].0 == here || ends[n].1 == here)?;
        left.remove(&n);
        let (id, a, c) = curves[n].clone();
        let forward = ends[n].0 == here;
        out.push(if forward { (id, a, c) } else { (id, c, a) });
        here = if forward { ends[n].1 } else { ends[n].0 };
    }
    Some(out)
}

/// The ids of the sketch's drawn curves, end to end, when they make one open chain.
pub fn open_chain(sk: &Sketch) -> Option<Vec<String>> {
    chain_ends(sk).map(|chain| chain.into_iter().map(|c| c.0).collect())
}

/// Whether a point of the sketch plane (m) lies on one of its drawn lines or arcs' circles.
fn on_curve(sk: &Sketch, u: f64, v: f64) -> bool {
    let line = sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).any(|(_, (a, c))| {
        let (Some(p), Some(q)) = (sk.points.get(a), sk.points.get(c)) else { return false };
        let d = (q.0 - p.0, q.1 - p.1);
        let ll = d.0 * d.0 + d.1 * d.1;
        let k = if ll != 0.0 { (((u - p.0) * d.0 + (v - p.1) * d.1) / ll).clamp(0.0, 1.0) } else { 0.0 };
        dist(&[u, v], &[p.0 + k * d.0, p.1 + k * d.1]) * 1000.0 < TOL
    });
    line || sk.arcs.iter().enumerate().filter(|(n, _)| !sk.arc_construction.contains(n) && !sk.construction_arcs.contains(n)).any(|(_, (a, _c, m))| {
        let (Some(p), Some(m)) = (sk.points.get(a), sk.points.get(m)) else { return false };
        (dist(&[u, v], &[m.0, m.1]) - dist(&[p.0, p.1], &[m.0, m.1])).abs() * 1000.0 < TOL
    })
}

/// Which side of its contour a wall in the sketch plane lies on, one end of its thickness (m) on a
/// line of the contour and the other square to it: 1 to the left of the contour's run from its
/// first curve, -1 to the right.
fn beside(sk: &Sketch, p: (f64, f64), q: (f64, f64), t: f64) -> Option<i32> {
    for (cid, a, c) in chain_ends(sk)? {
        if !cid.starts_with('l') {
            continue;
        }
        let ((ax, ay), (cx, cy)) = (sk.points[&a], sk.points[&c]);
        let ln = dist(&[ax, ay], &[cx, cy]);
        if ln == 0.0 {
            continue;
        }
        let (ux, uy) = ((cx - ax) / ln, (cy - ay) / ln);
        for (near, far) in [(p, q), (q, p)] {
            let run = (near.0 - ax) * ux + (near.1 - ay) * uy;
            let off = |e: (f64, f64)| ux * (e.1 - ay) - uy * (e.0 - ax);
            if off(near).abs() * 1000.0 < TOL && -TOL < run * 1000.0 && run * 1000.0 < ln * 1000.0 + TOL && (off(far).abs() * 1000.0 - t).abs() < TOL {
                return Some(if off(far) > 0.0 { 1 } else { -1 });
            }
        }
    }
    None
}

/// How a rib's wall lies against its sketch: midway (0), or on one side (1 or -1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wall {
    /// Across the sketch plane; its side along or against x cross y.
    Across(i32),
    /// Grown along the normal, its thickness in the plane; its side of the contour (see `beside`).
    Along(i32),
}

/// How the wall lies against its sketch, from its dimension's two ends; None where they don't fit.
pub fn wall_side(sides: &[V3; 2], thickness: f64, plane: &Frame, sk: &Sketch) -> Option<Wall> {
    let ([x, y, _n], o) = plane;
    let n = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    let [a, c] = [0, 1].map(|i| (0..3).map(|k| (sides[i][k] - o[k] * 1000.0) * n[k]).sum::<f64>());
    if ((a - c).abs() - thickness).abs() < TOL {
        return [0, 1, -1].into_iter().find(|&s| ((a + c) / 2.0 - s as f64 * thickness / 2.0).abs() < TOL).map(Wall::Across);
    }
    if a.abs() >= TOL || c.abs() >= TOL {
        return None;
    }
    let [p, q] = [0, 1].map(|i| {
        let along = |v: &V3| (0..3).map(|k| (sides[i][k] / 1000.0 - o[k]) * v[k]).sum::<f64>();
        (along(x), along(y))
    });
    if on_curve(sk, (p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0) {
        return Some(Wall::Along(0));
    }
    beside(sk, p, q, thickness).map(Wall::Along)
}

/// How far a written contour stands from the line through its two ends, at its furthest point.
pub fn rise(sketch: &Value, chain: &[String]) -> f64 {
    let pts: Vec<Vec<f64>> = chain
        .iter()
        .filter_map(|id| sketch["curves"].as_array()?.iter().find(|c| c["id"] == json!(id)))
        .flat_map(|c| ["a", "b"].map(|k| c[k].as_u64()))
        .filter_map(|n| sketch["points"].get(n? as usize)?["pos"].as_array())
        .map(|p| p.iter().filter_map(Value::as_f64).collect())
        .collect();
    let ends: Vec<&Vec<f64>> = pts.iter().filter(|p| pts.iter().filter(|q| dist(p, q) < TOL).count() == 1).collect();
    let [a, b] = ends[..] else { return 0.0 };
    let length = dist(a, b);
    if length < TOL {
        return 0.0;
    }
    pts.iter().map(|p| ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])).abs()).fold(0.0, f64::max) / length
}

/// Adds to a written sketch its contour's lines set over to one side by half the wall (`param`,
/// `half` mm), which SolidCraft's wall is midway on; the new lines' ids. The contour itself stays
/// as construction. None where it isn't all lines.
pub fn write_beside(sketch: &mut Value, chain: &[String], side: i32, half: f64, param: &str, tag: &str) -> Option<Vec<String>> {
    let side = side as f64;
    let curves = sketch["curves"].as_array()?;
    let at: Vec<usize> = chain.iter().map(|cid| curves.iter().position(|c| c["id"] == json!(cid) && c["type"] == "line")).collect::<Option<_>>()?;
    let points: Vec<(f64, f64)> = sketch["points"].as_array()?.iter().map(|p| (p["pos"][0].as_f64().unwrap_or(0.0), p["pos"][1].as_f64().unwrap_or(0.0))).collect();
    let mut run: Vec<(usize, usize)> = at.iter().map(|&n| Some((curves[n]["a"].as_u64()? as usize, curves[n]["b"].as_u64()? as usize))).collect::<Option<_>>()?;
    let gap = |a: usize, c: usize| dist(&[points[a].0, points[a].1], &[points[c].0, points[c].1]);
    if run.len() > 1 && (gap(run[0].0, run[1].0) < TOL || gap(run[0].0, run[1].1) < TOL) {
        run[0] = (run[0].1, run[0].0);
    }
    for k in 1..run.len() {
        if gap(run[k].1, run[k - 1].1) < TOL {
            run[k] = (run[k].1, run[k].0);
        }
    }
    let mut normals = Vec::new();
    for &(a, c) in &run {
        let ln = gap(a, c);
        if ln < TOL {
            return None;
        }
        normals.push((-side * (points[c].1 - points[a].1) / ln, side * (points[c].0 - points[a].0) / ln));
    }
    let first = points.len();
    let mut added = Vec::new();
    for k in 0..=run.len() {
        let (p, q) = (normals[k.saturating_sub(1)], normals[k.min(run.len() - 1)]);
        let turn = 1.0 + p.0 * q.0 + p.1 * q.1;
        if turn < 1e-6 {
            return None; // it doubles back on itself
        }
        let o = points[if k < run.len() { run[k].0 } else { run[k - 1].1 }];
        added.push(json!({"fixed": false, "id": format!("{tag}{k}"),
                          "pos": [round(o.0 + half * (p.0 + q.0) / turn, 9), round(o.1 + half * (p.1 + q.1) / turn, 9)]}));
    }
    let held = sketch["constraints"].as_array().is_some_and(|cons| cons.iter().any(|c| c.get("param").is_some()));
    let count = |sketch: &mut Value, key: &str| {
        let n = sketch["counters"][key].as_u64().unwrap_or(0) + 1;
        sketch["counters"][key] = json!(n);
        n
    };
    if !held {
        // no dimension holds the contour: it stays put when the thickness changes
        for &(a, c) in &run {
            sketch["points"][a]["fixed"] = json!(true);
            sketch["points"][c]["fixed"] = json!(true);
        }
    }
    sketch["points"].as_array_mut()?.extend(added);
    let mut out = Vec::new();
    for (k, &n) in at.iter().enumerate() {
        let id = format!("l{}", count(sketch, "l"));
        let new = sketch["curves"].as_array()?.len();
        sketch["curves"].as_array_mut()?.push(json!({"a": first + k, "b": first + k + 1, "construction": false, "id": id, "type": "line"}));
        out.push(id);
        for mut con in [json!({"type": "parallel", "a": new, "b": n}),
                        json!({"type": "point_line_distance", "p": first + k, "l": n, "param": param, "value": round(half, 9)})] {
            con["id"] = json!(format!("k{}", count(sketch, "k")));
            sketch["constraints"].as_array_mut()?.push(con);
        }
        sketch["curves"][n]["construction"] = json!(true);
    }
    Some(out)
}

/// Puts the sketch planes the rib's dimension fits first; the reason where none does, or where
/// the wall isn't one the design can hold.
fn settle(sides: &[V3; 2], thickness: f64, sk: &mut Sketch, walls: bool) -> Option<&'static str> {
    if walls {
        // each wall midway on its line: one set over to a side isn't written
        let fits: Vec<bool> = sk.planes.iter().map(|p| matches!(wall_side(sides, thickness, &p.0, sk), Some(Wall::Across(0) | Wall::Along(0)))).collect();
        if !fits.contains(&true) {
            return Some("rib: separate walls beside their lines aren't written");
        }
        let (first, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut sk.planes).into_iter().zip(fits).partition(|p| p.1);
        sk.planes = first.into_iter().chain(rest).map(|p| p.0).collect();
        return None;
    }
    let mid: V3 = [0, 1, 2].map(|k| (sides[0][k] + sides[1][k]) / 2000.0);
    let score = |plane: &Frame, sk: &Sketch| {
        let Some(how) = wall_side(sides, thickness, plane, sk) else { return 0 };
        let ([x, y, _n], o) = plane;
        let along = |v: &V3| (0..3).map(|k| (mid[k] - o[k]) * v[k]).sum::<f64>();
        match (on_curve(sk, along(x), along(y)), how) {
            (true, _) | (_, Wall::Along(_)) => 2,
            _ => 1,
        }
    };
    let mut scored: Vec<(i32, (Frame, String))> = sk.planes.iter().map(|p| (score(&p.0, sk), p.clone())).collect();
    if scored.iter().all(|(s, _)| *s == 0) {
        return Some("rib: its thickness doesn't fit its sketch's plane");
    }
    scored.sort_by_key(|(s, _)| -s);
    sk.planes = scored.into_iter().map(|(_, p)| p).collect();
    None
}

/// Fills a rib's thickness, sides and profile, or makes it a TBD that says what is missing.
/// `dims`: the names of the rib's own dimensions in KeyWords; `last`: the sketch before it.
pub fn read_rib(f: &mut Feature, b: &[u8], start: usize, end: usize, dims: &[String], feats: &mut [Feature], last: Option<usize>) {
    read_rib_as(WRITES_WALLS, f, b, (start, end), dims, feats, last);
}

fn read_rib_as(writes_walls: bool, f: &mut Feature, b: &[u8], (start, end): (usize, usize), dims: &[String], feats: &mut [Feature], last: Option<usize>) {
    let id = profile_id(b, start, end).filter(|&id| id != 0);
    let named: Vec<usize> = (0..feats.len()).filter(|&i| feats[i].kind == "sketch" && feats[i].sketch.is_some() && Some(feats[i].fid) == id).collect();
    let prof = if named.len() == 1 { Some(named[0]) } else { last };
    let wall = read_wall(b, start, end);
    let apart = prof.filter(|_| matches!(wall, Some((_, Some(_))))).and_then(|i| {
        let sk = feats[i].sketch.as_ref()?;
        // to where the sketch's own record ends
        let stop = feats.iter().map(|g| g.offset).filter(|&o| o > feats[i].offset).chain([start]).min()?;
        separate_lines(sk, chosen_curves(sk, b, feats[i].offset, stop).as_ref()).filter(|_| open_chain(sk).is_none())
    });
    let chained = prof.filter(|&i| apart.is_some() || feats[i].sketch.as_ref().is_some_and(|sk| open_chain(sk).is_some()));
    let why = match (&wall, chained) {
        _ if dims.iter().any(|k| k != "D1" && !(k == "D3" && f.draft_deg.is_some())) => "rib: a dimension besides its thickness (a draft) isn't decoded",
        (None, _) => NO_THICKNESS,
        _ if apart.is_some() && !writes_walls => {
            f.rib_walls = apart.unwrap_or_default();
            "rib: its sketch has separate lines, one wall each, which aren't written yet"
        }
        (_, None) => "rib: its sketch isn't one open chain of curves",
        (Some((t, sides)), Some(i)) => {
            feats[i].sketch.as_mut().unwrap().used = true;
            f.profile = Some(feats[i].name.clone());
            f.thin_mm = Some(*t);
            f.rib = *sides;
            f.rib_unnamed = named.len() != 1;
            f.rib_walls = apart.unwrap_or_default();
            return;
        }
    };
    f.kind = "tbd".into();
    f.reason = why.into();
}

/// Once every sketch is read and has its planes: reads the ribs that hold their own sketch, and
/// sets each rib against its sketch's planes.
pub fn finish(feats: &mut Vec<Feature>, b: &[u8]) {
    let bare: Vec<usize> = feats.iter().filter(|f| f.kind == "tbd" && f.reason == NO_THICKNESS).map(|f| f.offset).collect();
    for at in bare {
        if let Some(i) = feats.iter().position(|f| f.offset == at && f.reason == NO_THICKNESS) {
            read_nested(i, b, feats);
        }
    }
    for i in (0..feats.len()).filter(|&i| feats[i].kind == "rib").collect::<Vec<_>>() {
        let (Some(sides), Some(t)) = (feats[i].rib, feats[i].thin_mm) else { continue };
        let (profile, walls) = (feats[i].profile.clone(), !feats[i].rib_walls.is_empty());
        let Some(sk) = feats.iter_mut().find(|g| g.kind == "sketch" && Some(&g.name) == profile.as_ref()).and_then(|g| g.sketch.as_mut()) else { continue };
        if let Some(why) = settle(&sides, t, sk, walls) {
            feats[i].kind = "tbd".into();
            feats[i].reason = why.into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRONT: Frame = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);

    /// A made-up rib record: its name, sketch id, and D1 with its two ends (m).
    fn record(sketch: u32, t: f64, ends: [f64; 6]) -> Vec<u8> {
        let mut b = vec![0xff, 0xfe, 0xff, 4];
        b.extend("Rib1".encode_utf16().flat_map(u16::to_le_bytes));
        b.extend([0; PROFILE]);
        b.extend(sketch.to_le_bytes());
        b.extend([0; 40]);
        b.extend(D1);
        b.extend([0, 0, 0, 0, 0, 0, 0, 0x40, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0xff, 0xfe, 0xff, 0, 0, 0]);
        b.extend(t.to_le_bytes());
        b.extend(vec![0; ENDS[0] - 8]);
        b.extend(ends.iter().flat_map(|v| v.to_le_bytes()));
        b.extend([0; 20]);
        b
    }

    fn sketch(planes: &[Frame]) -> Feature {
        let mut sk = Sketch::new("Sketch1", 0);
        for (i, p) in [(0.0, 0.04), (0.04, 0.0), (0.04, -0.01)].into_iter().enumerate() {
            sk.points.insert(i as u32 + 1, p);
        }
        sk.lines = vec![(2, 3), (1, 2)];
        for p in planes {
            sk.add_plane(p, "test", false);
        }
        let mut f = Feature::new("sketch", "Sketch1", 0, "test");
        f.fid = 7;
        f.sketch = Some(sk);
        f
    }

    fn rib(planes: &[Frame], ends: [f64; 6], dims: &[&str]) -> (Feature, Vec<Feature>) {
        rib_naming(7, planes, ends, dims)
    }

    fn rib_naming(id: u32, planes: &[Frame], ends: [f64; 6], dims: &[&str]) -> (Feature, Vec<Feature>) {
        let b = record(id, 0.006, ends);
        let mut feats = vec![sketch(planes)];
        let mut f = Feature::new("rib", "Rib1", 0, "moRib_c");
        let dims: Vec<String> = dims.iter().map(|d| d.to_string()).collect();
        read_rib(&mut f, &b, 0, b.len(), &dims, &mut feats, Some(0));
        feats.push(f.clone());
        finish(&mut feats, &b);
        (feats.pop().unwrap(), feats)
    }

    #[test]
    fn a_rib_reads_its_sketch_thickness_and_side() {
        for (lo, hi, side) in [(-0.003, 0.003, 0), (0.0, 0.006, 1), (-0.006, 0.0, -1)] {
            let (f, feats) = rib(&[FRONT], [0.02, 0.02, lo, 0.02, 0.02, hi], &["D1"]);
            assert_eq!((f.kind.as_str(), f.profile.as_deref()), ("rib", Some("Sketch1")));
            assert!((f.thin_mm.unwrap() - 6.0).abs() < 1e-9);
            assert_eq!(wall_side(&f.rib.unwrap(), 6.0, &FRONT, feats[0].sketch.as_ref().unwrap()), Some(Wall::Across(side)));
            assert_eq!(open_chain(feats[0].sketch.as_ref().unwrap()), Some(vec!["l1".to_string(), "l2".to_string()]));
        }
    }

    #[test]
    fn a_wall_in_the_sketch_plane_reads_its_side_of_the_contour() {
        let d = 0.003 / 2f64.sqrt();
        for (a, c, side) in [(-d, d, 0), (0.0, 2.0 * d, -1), (0.0, -2.0 * d, 1), (2.0 * d, 0.0, -1)] {
            let (f, feats) = rib(&[FRONT], [0.02 + a, 0.02 + a, 0.0, 0.02 + c, 0.02 + c, 0.0], &["D1"]);
            assert_eq!(wall_side(&f.rib.unwrap(), 6.0, &FRONT, feats[0].sketch.as_ref().unwrap()), Some(Wall::Along(side)));
        }
    }

    #[test]
    fn a_contour_set_over_by_half_the_wall_keeps_its_corners() {
        let mut sk = json!({"constraints": [], "counters": {"l": 2, "k": 0},
            "points": [{"id": "p0", "pos": [0.0, 10.0]}, {"id": "p1", "pos": [0.0, 0.0]}, {"id": "p2", "pos": [10.0, 0.0]}],
            "curves": [{"a": 0, "b": 1, "id": "l1", "type": "line"}, {"a": 2, "b": 1, "id": "l2", "type": "line"}]});
        let ids = write_beside(&mut sk, &["l1".into(), "l2".into()], 1, 2.0, "Rib1_D1_half", "r").unwrap();
        assert_eq!(ids, ["l3", "l4"]);
        let at = |n: usize| (sk["points"][n]["pos"][0].as_f64().unwrap(), sk["points"][n]["pos"][1].as_f64().unwrap());
        assert_eq!((at(3), at(4), at(5)), ((2.0, 10.0), (2.0, 2.0), (10.0, 2.0)));
        assert_eq!(sk["constraints"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn a_rib_reads_the_ends_older_files_keep_two_bytes_earlier() {
        let mut b = record(7, 0.006, [0.02, 0.02, -0.003, 0.02, 0.02, 0.003]);
        let v = find_in(&b, &0.006f64.to_le_bytes(), 0, b.len()).unwrap();
        b.drain(v + 8..v + 10);
        assert_eq!(read_wall(&b, 0, b.len()).unwrap().1, Some([[20.0, 20.0, -3.0], [20.0, 20.0, 3.0]]));
    }

    #[test]
    fn a_rib_holding_its_own_sketch_reads_what_follows_it() {
        // the rib's name, its sketch 24 bytes on with the curves it uses, then the rib's D1
        let selected = |p: u32, q: u32| [&[1, 0, 0, 0, 0xff, 0xff, 0xff, 0xff][..], &p.to_le_bytes(), &q.to_le_bytes(), &[1, 0, 0, 0, 5, 0, 0, 0, 0xff, 0xfe, 0xff, 0]].concat();
        for (gap, pick, kind) in [(NESTED, (2, 1), "rib"), (NESTED + 1, (2, 1), "tbd"), (NESTED, (1, 4), "tbd")] {
            let mut b = vec![0xff, 0xfe, 0xff, 4];
            b.extend("Rib2".encode_utf16().flat_map(u16::to_le_bytes));
            b.extend(vec![0; gap]);
            let from = b.len();
            let mut f = Feature::new("rib", "Rib2", 0, "moRib_c");
            let mut feats = vec![];
            read_rib(&mut f, &b, 0, from, &["D1".to_string()], &mut feats, None);
            b.extend(selected(pick.0, pick.1));
            b.extend(record(0, 0.006, [0.02, 0.02, -0.003, 0.02, 0.02, 0.003]));
            let mut prof = sketch(&[FRONT]);
            (prof.name, prof.offset) = ("Sketch1<2>".into(), from);
            // a second line apart from the first
            let sk = prof.sketch.as_mut().unwrap();
            sk.lines = vec![(1, 2), (3, 4)];
            sk.points.insert(4, (0.1, 0.1));
            let mut feats = vec![f, prof];
            finish(&mut feats, &b);
            let rib = feats.iter().find(|f| f.cls == "moRib_c").unwrap();
            assert_eq!(rib.kind, kind);
            if kind == "rib" {
                assert_eq!((feats[0].name.as_str(), rib.profile.as_deref()), ("Sketch1<2>", Some("Sketch1<2>")));
                assert!((rib.thin_mm.unwrap() - 6.0).abs() < 1e-9);
                assert_eq!(open_chain(feats[0].sketch.as_ref().unwrap()), Some(vec!["l1".to_string()]));
            }
        }
    }

    #[test]
    fn separate_lines_are_one_wall_each() {
        // three lines apart, all used or the two its sketch's record selects; the ends' middle on
        // the second line, then off it
        let selected = |p: u32, q: u32| [&[1, 0, 0, 0, 0xff, 0xff, 0xff, 0xff][..], &p.to_le_bytes(), &q.to_le_bytes(), &[1, 0, 0, 0, 5, 0, 0, 0, 0xff, 0xfe, 0xff, 0]].concat();
        let two = [selected(2, 1), selected(3, 4)].concat();
        for (record_of_sketch, walls) in [(vec![0; 60], vec!["l1", "l2", "l3"]), (two, vec!["l1", "l2"])] {
            for (writes, x, kind, why) in [(false, 0.02, "tbd", "aren't written yet"), (true, 0.02, "rib", ""), (true, 0.023, "tbd", "beside their lines")] {
                let mut b = record_of_sketch.clone();
                let start = b.len();
                b.extend(record(7, 0.006, [x - 0.003, 0.02, 0.0, x + 0.003, 0.02, 0.0]));
                let mut prof = sketch(&[([[0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]], [0.0; 3]), FRONT]);
                let sk = prof.sketch.as_mut().unwrap();
                sk.points = (0..6).map(|i| (i + 1, (0.01 * (i / 2 + 1) as f64, 0.04 * (i % 2) as f64))).collect();
                sk.lines = vec![(1, 2), (3, 4), (5, 6)];
                let mut feats = vec![prof];
                let mut f = Feature::new("rib", "Rib1", start, "moRib_c");
                read_rib_as(writes, &mut f, &b, (start, b.len()), &["D1".to_string()], &mut feats, None);
                assert_eq!(f.rib_walls, walls);
                feats.push(f);
                finish(&mut feats, &b);
                assert_eq!(feats[1].kind, kind);
                assert!(feats[1].reason.contains(why));
                if kind == "rib" {
                    assert_eq!(feats[0].sketch.as_ref().unwrap().planes[0].0, FRONT);
                }
            }
        }
        // from the record to the written rib
        let two = [selected(2, 1), selected(3, 4)].concat();
        let start = two.len();
        let b = [two, record(7, 0.006, [0.017, 0.02, 0.0, 0.023, 0.02, 0.0])].concat();
        let mut prof = sketch(&[FRONT]);
        let sk = prof.sketch.as_mut().unwrap();
        sk.points = (0..6).map(|i| (i + 1, (0.01 * (i / 2 + 1) as f64, 0.04 * (i % 2) as f64))).collect();
        sk.lines = vec![(1, 2), (3, 4), (5, 6)];
        let mut feats = vec![prof];
        let mut f = Feature::new("rib", "Rib1", start, "moRib_c");
        read_rib(&mut f, &b, start, b.len(), &["D1".to_string()], &mut feats, None);
        feats.push(f);
        finish(&mut feats, &b);
        let d = crate::design::design("part", &mut feats, &Default::default(), &Default::default(), true, &Default::default(), None);
        let g = d["features"].as_array().unwrap().iter().find(|g| g["type"] == "rib").unwrap();
        assert_eq!((&g["curves"], &g["web"], &g["thickness"]), (&serde_json::json!(["l1", "l2"]), &serde_json::json!(true), &serde_json::json!("Rib1_D1")));
        // two lines that meet are a chain, not two walls
        assert_eq!(separate_lines(sketch(&[FRONT]).sketch.as_ref().unwrap(), None), None);
    }

    #[test]
    fn a_rib_puts_the_plane_its_thickness_fits_first() {
        let turned: Frame = ([[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]], [0.0; 3]);
        let (_f, feats) = rib(&[turned, FRONT], [0.02, 0.02, -0.003, 0.02, 0.02, 0.003], &["D1"]);
        assert_eq!(feats[0].sketch.as_ref().unwrap().planes[0].0, FRONT);
    }

    #[test]
    fn a_rib_naming_no_sketch_read_takes_the_one_before_where_its_thickness_fits_a_plane() {
        for (ends, kind) in [([0.02, 0.02, -0.003, 0.02, 0.02, 0.003], "rib"),
                             ([0.01, 0.01, -0.003, 0.01, 0.01, 0.003], "rib"),
                             ([0.02, 0.02, 0.01, 0.02, 0.02, 0.016], "tbd")] {
            let (f, _) = rib_naming(99, &[FRONT], ends, &["D1"]);
            assert_eq!((f.kind.as_str(), f.rib_unnamed), (kind, true));
        }
    }

    #[test]
    fn a_rib_it_cannot_write_is_left_out_with_the_reason() {
        let (f, _) = rib(&[FRONT], [0.02, 0.02, -0.003, 0.02, 0.02, 0.003], &["D1", "D2"]);
        assert!(f.kind == "tbd" && f.reason.contains("draft"));
        // the thickness clear of the sketch's plane
        let (f, _) = rib(&[FRONT], [0.02, 0.02, 0.01, 0.02, 0.02, 0.016], &["D1"]);
        assert!(f.kind == "tbd" && f.reason.contains("plane"));
    }
}
