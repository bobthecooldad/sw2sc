//! Ribs: a wall grown from an open sketch contour to the body, read from the rib's own record
//! (as the Python `ribs.py`).
//!
//! The record keeps the wall's thickness as its dimension D1 and, 31 bytes past that value, the
//! dimension's two ends in the model (6 doubles, m): one on each face of the wall. Where they lie
//! against the sketch says on which side of it the thickness goes. The same two ends follow an
//! extrude's depth. See docs/clean-room.md, "Rib records".

use std::collections::BTreeSet;

use super::sketch::param_value;
use super::{f64s, find_in, u32_at, Feature, Frame, Sketch};

const D1: &[u8] = &[0xff, 0xfe, 0xff, 0x02, b'D', 0, b'1', 0];
/// From the thickness to the dimension's two ends.
const ENDS: usize = 31;
/// From the end of the feature's name to its sketch's id.
const PROFILE: usize = 163;
/// mm
const TOL: f64 = 1e-4;
const UNNAMED: &str = "rib: the sketch its record names isn't read, and its thickness isn't on the one before it";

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
        if v + ENDS + 48 > end {
            continue;
        }
        let p = f64s::<6>(b, v + ENDS);
        if p.iter().all(|c| c.is_finite() && c.abs() < 1e4) && (dist(&p[..3], &p[3..]) - t).abs() * 1000.0 < TOL {
            return Some((t * 1000.0, Some([[0, 1, 2].map(|k| p[k] * 1000.0), [3, 4, 5].map(|k| p[k] * 1000.0)])));
        }
    }
    Some((t * 1000.0, None))
}

/// The id of the sketch a rib's record names.
fn profile_id(b: &[u8], start: usize, end: usize) -> Option<u32> {
    let end = end.min(b.len());
    let i = find_in(b, &[0xff, 0xfe, 0xff], start, end.min(start + 40))?;
    let at = i + 4 + 2 * *b.get(i + 3)? as usize + PROFILE;
    (at + 4 <= end).then(|| u32_at(b, at))
}

/// The ids of the sketch's drawn curves, end to end, when they make one open chain.
pub fn open_chain(sk: &Sketch) -> Option<Vec<String>> {
    if !sk.spatial_lines.is_empty() || (0..sk.circles.len()).any(|n| !sk.construction_circles.contains(&n)) || !sk.ellipses.is_empty() || !sk.conics.is_empty() {
        return None;
    }
    let mut curves: Vec<(String, u32, u32)> = Vec::new();
    curves.extend(sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).map(|(n, l)| (format!("l{}", n + 1), l.0, l.1)));
    curves.extend(sk.arcs.iter().enumerate().filter(|(n, _)| !sk.arc_construction.contains(n) && !sk.construction_arcs.contains(n)).map(|(n, a)| (format!("a{}", n + 1), a.0, a.1)));
    curves.extend(sk.splines.iter().enumerate().filter(|(_, s)| !s.is_empty()).map(|(n, s)| (format!("s{}", n + 1), s[0], s[s.len() - 1])));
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
        out.push(curves[n].0.clone());
        here = if ends[n].0 == here { ends[n].1 } else { ends[n].0 };
    }
    Some(out)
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

/// How a rib's wall lies against its sketch's plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wall {
    /// Across the plane: midway (0), or on one side of it, along (1) or against (-1) x cross y.
    Across(i32),
    /// Grown along the normal, its thickness in the plane.
    Along,
}

/// How the wall lies against a sketch plane, from its dimension's two ends; None where they
/// don't fit the plane.
pub fn wall_side(sides: &[V3; 2], thickness: f64, plane: &Frame) -> Option<Wall> {
    let ([x, y, _n], o) = plane;
    let n = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    let [a, c] = [0, 1].map(|i| (0..3).map(|k| (sides[i][k] - o[k] * 1000.0) * n[k]).sum::<f64>());
    if ((a - c).abs() - thickness).abs() < TOL {
        return [0, 1, -1].into_iter().find(|&s| ((a + c) / 2.0 - s as f64 * thickness / 2.0).abs() < TOL).map(Wall::Across);
    }
    (a.abs() < TOL && c.abs() < TOL).then_some(Wall::Along)
}

/// Puts the sketch planes the rib's dimension fits first; the reason where none does, or where
/// the wall isn't one the design can hold.
fn settle(sides: &[V3; 2], thickness: f64, unnamed: bool, sk: &mut Sketch) -> Option<&'static str> {
    let mid: V3 = [0, 1, 2].map(|k| (sides[0][k] + sides[1][k]) / 2000.0);
    let score = |plane: &Frame, sk: &Sketch| {
        let Some(how) = wall_side(sides, thickness, plane) else { return 0 };
        let ([x, y, _n], o) = plane;
        let along = |v: &V3| (0..3).map(|k| (mid[k] - o[k]) * v[k]).sum::<f64>();
        match (on_curve(sk, along(x), along(y)), how) {
            (true, _) => 2,
            // in the plane but to one side of the contour: no wall to write
            (false, Wall::Along) => 0,
            _ => 1,
        }
    };
    let mut scored: Vec<(i32, (Frame, String))> = sk.planes.iter().map(|p| (score(&p.0, sk), p.clone())).collect();
    if scored.iter().all(|(s, _)| *s == 0) {
        return Some("rib: its thickness doesn't fit its sketch's plane");
    }
    if unnamed && scored.iter().all(|(s, _)| *s < 2) {
        return Some(UNNAMED);
    }
    scored.sort_by_key(|(s, _)| -s);
    sk.planes = scored.into_iter().map(|(_, p)| p).collect();
    None
}

/// Fills a rib's thickness, sides and profile, or makes it a TBD that says what is missing.
/// `dims`: the names of the rib's own dimensions in KeyWords; `last`: the sketch before it.
pub fn read_rib(f: &mut Feature, b: &[u8], start: usize, end: usize, dims: &[String], feats: &mut [Feature], last: Option<usize>) {
    let id = profile_id(b, start, end).filter(|&id| id != 0);
    let named: Vec<usize> = (0..feats.len()).filter(|&i| feats[i].kind == "sketch" && feats[i].sketch.is_some() && Some(feats[i].fid) == id).collect();
    let prof = if named.len() == 1 { Some(named[0]) } else { last };
    let wall = read_wall(b, start, end);
    let chained = prof.filter(|&i| feats[i].sketch.as_ref().is_some_and(|sk| open_chain(sk).is_some()));
    let why = match (&wall, chained) {
        _ if dims.iter().any(|k| k != "D1") => "rib: a dimension besides its thickness (a draft) isn't decoded",
        (None, _) => "rib: its thickness isn't read",
        (_, None) => "rib: its sketch isn't one open chain of curves",
        (Some((_, None)), _) if named.len() != 1 => UNNAMED,
        (Some((t, sides)), Some(i)) => {
            feats[i].sketch.as_mut().unwrap().used = true;
            f.profile = Some(feats[i].name.clone());
            f.thin_mm = Some(*t);
            f.rib = *sides;
            f.rib_unnamed = named.len() != 1;
            return;
        }
    };
    f.kind = "tbd".into();
    f.reason = why.into();
}

/// Once every sketch has its planes: sets each rib against its sketch's.
pub fn finish(feats: &mut [Feature]) {
    for i in (0..feats.len()).filter(|&i| feats[i].kind == "rib").collect::<Vec<_>>() {
        let (Some(sides), Some(t)) = (feats[i].rib, feats[i].thin_mm) else { continue };
        let (profile, unnamed) = (feats[i].profile.clone(), feats[i].rib_unnamed);
        let Some(sk) = feats.iter_mut().find(|g| g.kind == "sketch" && Some(&g.name) == profile.as_ref()).and_then(|g| g.sketch.as_mut()) else { continue };
        if let Some(why) = settle(&sides, t, unnamed, sk) {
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
        b.extend([0; ENDS - 8]);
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
        finish(&mut feats);
        (feats.pop().unwrap(), feats)
    }

    #[test]
    fn a_rib_reads_its_sketch_thickness_and_side() {
        for (lo, hi, side) in [(-0.003, 0.003, 0), (0.0, 0.006, 1), (-0.006, 0.0, -1)] {
            let (f, feats) = rib(&[FRONT], [0.02, 0.02, lo, 0.02, 0.02, hi], &["D1"]);
            assert_eq!((f.kind.as_str(), f.profile.as_deref()), ("rib", Some("Sketch1")));
            assert!((f.thin_mm.unwrap() - 6.0).abs() < 1e-9);
            assert_eq!(wall_side(&f.rib.unwrap(), 6.0, &FRONT), Some(Wall::Across(side)));
            assert_eq!(open_chain(feats[0].sketch.as_ref().unwrap()), Some(vec!["l1".to_string(), "l2".to_string()]));
        }
    }

    #[test]
    fn a_rib_puts_the_plane_its_thickness_fits_first() {
        let turned: Frame = ([[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]], [0.0; 3]);
        let (_f, feats) = rib(&[turned, FRONT], [0.02, 0.02, -0.003, 0.02, 0.02, 0.003], &["D1"]);
        assert_eq!(feats[0].sketch.as_ref().unwrap().planes[0].0, FRONT);
    }

    #[test]
    fn a_rib_naming_no_sketch_read_takes_the_one_before_only_where_its_thickness_lies_on_it() {
        for (ends, kind) in [([0.02, 0.02, -0.003, 0.02, 0.02, 0.003], "rib"),
                             ([0.01, 0.01, -0.003, 0.01, 0.01, 0.003], "tbd"),
                             ([0.02, 0.02, -0.003, 0.02, 0.02, 0.004], "tbd")] {
            assert_eq!(rib_naming(99, &[FRONT], ends, &["D1"]).0.kind, kind);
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
