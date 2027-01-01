//! A fillet's edges in the rebuilt SolidCraft design (port of `sw2sc/fillets.py`).
//!
//! SolidWorks names a fillet's edges by the faces meeting there: a face swept by a sketch entity
//! of a feature, or a feature's end face (0 start, 1 end). SolidCraft names an edge the same way
//! (`F5:side:l3|F5:top`, `model.edges`). Which of our sketch curves an entity number is, and which
//! end face is SolidCraft's start or top, are solved for: an assignment is kept when every edge
//! SolidWorks names is an edge of the rebuilt body.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::features::{Edge, FaceRef, Feature};
use crate::verify::Evaluator;

pub const MAX_SOLUTIONS: usize = 40;
pub const BUDGET: usize = 200_000;
/// How many steps of the edge search go by before it asks the clock again.
const STEPS_PER_LOOK: usize = 32;

/// A SolidCraft face: (side | end | blend, design feature id, curve / start|top|bottom|end / edge).
pub type ScFace = (&'static str, i64, String);
pub type ScPair = (ScFace, ScFace);
/// An edge of the body: its two faces, its mid point, its name.
pub type ScEdge = (ScPair, Value, String);
/// SolidWorks face -> SolidCraft face.
pub type Amap = HashMap<FaceRef, ScFace>;

/// Save the direction and body bounds of each named edge, as SolidCraft does when picking it.
/// An incomplete or ambiguous list is left unchanged by this helper.
pub fn saved_edge_refs(names: &[Value], edges: &[Value], bounds: [f64; 6]) -> Option<Vec<Value>> {
    let point = |v: &Value| -> Option<[f64; 3]> {
        let a = v.as_array()?;
        Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
    };
    if names.is_empty() || bounds.iter().any(|x| !x.is_finite())
        || (0..3).any(|i| bounds[i] > bounds[i + 3]) { return None; }
    names.iter().map(|name| {
        let name = name.as_str().filter(|s| !s.is_empty())?;
        let mut matching = edges.iter().filter(|e| e["name"] == name);
        let edge = matching.next()?;
        if matching.next().is_some() { return None; }
        let (a, b) = (point(&edge["start"])?, point(&edge["end"])?);
        let v = [0, 1, 2].map(|i| b[i] - a[i]);
        let chord = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        let length = edge["length"].as_f64()?;
        if !chord.is_finite() || !length.is_finite() || length <= 0.0 { return None; }
        // A curved edge has no single direction. SolidCraft stores zero for it.
        let dir = if chord > 1e-9 && (length - chord).abs() <= 1e-8 * length.max(1.0) {
            v.map(|x| x / chord)
        } else { [0.0; 3] };
        Some(json!({"dir": dir, "min": &bounds[..3], "max": &bounds[3..]}))
    }).collect()
}

#[cfg(test)]
mod saved_edge_refs_tests {
    use super::*;

    #[test]
    fn references_keep_line_directions_and_leave_curves_directionless() {
        let edges = vec![
            json!({"name":"line", "start":[1,2,3], "end":[1,5,3], "length":3}),
            json!({"name":"arc", "start":[0,0,0], "end":[1,0,0], "length":1.2}),
        ];
        let refs = saved_edge_refs(&[json!("line"), json!("arc")], &edges, [0., 0., 0., 5., 5., 5.]).unwrap();
        assert_eq!(refs[0]["dir"], json!([0., 1., 0.]));
        assert_eq!(refs[1]["dir"], json!([0., 0., 0.]));
        assert_eq!(refs[0]["max"], json!([5., 5., 5.]));
        assert!(saved_edge_refs(&[json!("missing")], &edges, [0.; 6]).is_none());
        assert!(saved_edge_refs(&[json!("line")], &[edges[0].clone(), edges[0].clone()], [0.; 6]).is_none());
        assert!(saved_edge_refs(&[json!("line")], &edges, [1., 0., 0., 0., 0., 0.]).is_none());
    }
}

/// Offer inherited sides at the end of a cut when the ordinary face mapping
/// collapses distinct selected edges. The prefix's vertices bound the choices.
fn inherited_edge_sets(
    fillet: &Feature, design_id: &HashMap<u32, i64>, sc: &[ScEdge], records: &[Value], selected: &[(Value, String)],
) -> Vec<Solution> {
    if fillet.edges.len() != fillet.edge_ends.len() || selected.len() != fillet.edges.len() {
        return vec![];
    }
    let mut special = Vec::new();
    for (i, ((a, b), (c, d))) in fillet.edges.iter().zip(&fillet.edge_ends).enumerate() {
        if a.side == b.side || a.fid != b.fid || !c.side || !d.side || c.fid != d.fid || c.fid == a.fid {
            continue;
        }
        if let (Some(&target), Some(&older)) = (design_id.get(&a.fid), design_id.get(&c.fid)) {
            if older < target { special.push((i, target, older)); }
        }
    }
    let Some(&(_, target, older)) = special.first() else { return vec![] };
    if special.iter().any(|(_, a, b)| *a != target || *b != older) { return vec![]; }
    let indices: HashSet<usize> = special.iter().map(|x| x.0).collect();
    let regular: Vec<&(Value, String)> = selected.iter().enumerate().filter(|(i, _)| !indices.contains(i)).map(|(_, x)| x).collect();
    let names: HashSet<&str> = selected.iter().map(|x| x.1.as_str()).collect();
    let regular_names: HashSet<&str> = regular.iter().map(|x| x.1.as_str()).collect();
    if regular.is_empty() || regular_names.len() != regular.len() || names.len() == selected.len() { return vec![]; }
    let by_name: HashMap<&str, &ScPair> = sc.iter().map(|(fc, _, n)| (n.as_str(), fc)).collect();
    let mut ends: HashSet<ScFace> = HashSet::new();
    for &i in &indices {
        if let Some(fc) = by_name.get(selected[i].1.as_str()) {
            for face in [&fc.0, &fc.1] {
                if face.0 == "end" && face.1 == target { ends.insert(face.clone()); }
            }
        }
    }
    if ends.len() != 1 { return vec![]; }
    let end = ends.into_iter().next().unwrap();
    let by_record: HashMap<&str, &Value> = records.iter().filter_map(|e| Some((e["name"].as_str()?, e))).collect();
    let point = |v: &Value| -> Option<[f64; 3]> { Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?]) };
    let vertices: Vec<[f64; 3]> = regular.iter().filter_map(|x| by_record.get(x.1.as_str()))
        .flat_map(|e| [point(&e["start"]), point(&e["end"])]).flatten().collect();
    if vertices.is_empty() { return vec![]; }
    let near = |p: [f64; 3], q: [f64; 3]| (0..3).map(|k| (p[k] - q[k]).powi(2)).sum::<f64>() <= 1e-10;
    let mut candidates = Vec::new();
    for (fc, mid, name) in sc {
        if !(fc.0 == end || fc.1 == end) || ![&fc.0, &fc.1].iter().any(|f| f.0 == "side" && f.1 == older) { continue; }
        let Some(e) = by_record.get(name.as_str()) else { continue };
        let hits = [point(&e["start"]), point(&e["end"])].into_iter().flatten()
            .filter(|p| vertices.iter().any(|v| near(*p, *v))).count();
        if hits > 0 { candidates.push((hits, e["length"].as_f64().unwrap_or(f64::INFINITY), name.clone(), mid.clone())); }
    }
    candidates.sort_by(|a, b| (a.0 != 1).cmp(&(b.0 != 1)).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
    candidates.truncate(24);
    let n = special.len();
    if candidates.len() < n { return vec![]; }
    let mut pos: Vec<usize> = (0..n).collect();
    let mut out = Vec::new();
    loop {
        let mut replacement = pos.iter().map(|&i| (candidates[i].3.clone(), candidates[i].2.clone()));
        let edges: Vec<(Value, String)> = selected.iter().enumerate()
            .map(|(i, v)| if indices.contains(&i) { replacement.next().unwrap() } else { v.clone() }).collect();
        if edges.iter().map(|x| x.1.as_str()).collect::<HashSet<_>>().len() == edges.len() { out.push((edges, vec![])); }
        if out.len() >= 8 { break; }
        let Some(i) = (0..n).rev().find(|&i| pos[i] < candidates.len() - n + i) else { break };
        pos[i] += 1;
        for j in i + 1..n { pos[j] = pos[j - 1] + 1; }
    }
    out
}

fn face_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^F(\d+):(?:side:([A-Za-z]+\d+)|(start|top|bottom|end)|blend\((.*)\)|(wall:[A-Za-z]+\d+:(?:left|right)))(?:#\[.*\])?$").unwrap())
}

/// An edge's name without the number that tells edges with the same two faces apart
/// (`F9:side:l5|F9:top~2`).
fn unnumbered(name: &str) -> &str {
    match name.rsplit_once('~') {
        Some((pair, n)) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => pair,
        _ => name,
    }
}

/// `edges` and the other pieces of each circle's rim among them, out of `all` (every edge as
/// (mid point, name)): SolidWorks names a rim once where SolidCraft may have it in pieces
/// (`F2:side:c5|F2:start~2`), each of them to pick where the tangent chain is off.
fn with_pieces(edges: &[(Value, String)], all: &[(Value, String)]) -> Vec<(Value, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let circle = R.get_or_init(|| Regex::new(r":side:c\d+(?:[#|)~]|$)").unwrap());
    let mut out = edges.to_vec();
    for (mid, name) in all {
        let pair = unnumbered(name);
        if pair != name && circle.is_match(pair) && !out.iter().any(|e| &e.1 == name) && edges.iter().any(|e| unnumbered(&e.1) == pair) {
            out.push((mid.clone(), name.clone()));
        }
    }
    out
}

/// `edges` with every piece of each circle's rim among them, in the design `prefix`.
pub fn whole_circles(prefix: &Value, edges: &[(Value, String)], ev: &mut dyn Evaluator) -> Vec<(Value, String)> {
    body_edges_raw(prefix, ev).map_or_else(|| edges.to_vec(), |(_, raw)| with_pieces(edges, &raw))
}

/// A sheet metal flange's face: `F3:top:l1`, `F3:end0:l1#[F8:side:a1]`, `F3:bend.outer:l3`.
fn sheet_face_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    // (an edge flange's faces name the edge it stands on: `F7:top:F6:side:l1`)
    // (or nothing, where the flange stands on an edge of a plate: `F11:far`)
    R.get_or_init(|| Regex::new(r"^F(\d+):(top|bottom|end0|end1|far|near|bend\.[a-z0-9]+)(?::([A-Za-z]+\d+|F\d+:[^#|]+))?(?:#\[[^\]]*\])?(?:#\d+)?$").unwrap())
}

/// An edge name's two faces: split at the `|` outside parentheses.
pub(crate) fn split(name: &str) -> Vec<String> {
    let (mut parts, mut depth, mut cur) = (Vec::new(), 0i32, String::new());
    for ch in name.chars() {
        if ch == '|' && depth == 0 {
            parts.push(std::mem::take(&mut cur));
            continue;
        }
        depth += (ch == '(') as i32 - (ch == ')') as i32;
        cur.push(ch);
    }
    parts.push(cur);
    parts
}

/// (kind, feature id, which) for each of an edge's two faces.
pub fn faces(name: &str) -> Option<ScPair> {
    faces_typed(name, &|_| None)
}

/// `faces`, with the design's type of each feature (`None` where unknown).
fn faces_typed(name: &str, type_of: &dyn Fn(i64) -> Option<String>) -> Option<ScPair> {
    let mut out = Vec::new();
    for part in split(unnumbered(name)) {
        static NUMBERED: OnceLock<Regex> = OnceLock::new();
        let numbered = NUMBERED.get_or_init(|| Regex::new(r"^F(\d+):face:(\d+)(?:#\[[^\]]*\])?(?:#\d+)?$").unwrap());
        if let Some(m) = numbered.captures(&part) {
            // a sheet metal plate's faces that no curve names (its arcs, its holes): numbered
            out.push(("side", m[1].parse().ok()?, format!("face:{}", &m[2])));
            continue;
        }
        static INNER: OnceLock<Regex> = OnceLock::new();
        let inner = INNER.get_or_init(|| Regex::new(r"^F(\d+):(inner\([^|]*\))(?:#\d+)?$").unwrap());
        if let Some(m) = inner.captures(&part) {
            // a shell's inside faces (`F3:inner(F2:side:l4)`): SolidWorks names each as a side of the
            // shell
            out.push(("side", m[1].parse().ok()?, m[2].to_string()));
            continue;
        }
        static PAST: OnceLock<Regex> = OnceLock::new();
        let past = PAST.get_or_init(|| Regex::new(r"^F(\d+):(past\d+)(?::[^#|]*)?(?:#\[[^\]]*\])?(?:#\d+)?$").unwrap());
        if let Some(m) = past.captures(&part) {
            // a tab's face past the end of the flange it lies on (`F20:past1:F10:bend.end1:…`): a
            // side of its outline
            out.push(("side", m[1].parse().ok()?, m[2].to_string()));
            continue;
        }
        if let Some(m) = sheet_face_re().captures(&part) {
            // a sheet metal flange's faces, named per panel (the sketch curve it runs along): its
            // two faces are the curve's side faces, its ends the flange's ends, and its bends
            // none of SolidWorks' kinds
            let fid: i64 = m[1].parse().ok()?;
            let what = &m[2];
            let curve = m.get(3).map_or("", |c| c.as_str());
            // a flange's end that a later cut has replaced keeps the end's name, with the cut's face
            // after it (`F3:end0:l1#[F8:side:a1]`): it is that cut's side face
            static BY: OnceLock<Regex> = OnceLock::new();
            let by = BY.get_or_init(|| Regex::new(r"#\[F(\d+):side:([A-Za-z]+\d+)\]").unwrap());
            if what.starts_with("end") {
                if let Some(c) = by.captures(&part) {
                    let other: i64 = c[1].parse().ok()?;
                    if other != fid {
                        out.push(("side", other, c[2].to_string()));
                        continue;
                    }
                }
                // one a tab carries on past the flange's end (`F10:end1:…#[F20:past1:…]`): a side of
                // the tab's outline, the one beside its face past the end
                static BY_TAB: OnceLock<Regex> = OnceLock::new();
                let by_tab = BY_TAB.get_or_init(|| Regex::new(r"#\[F(\d+):past\d+:[^\],]*\]$").unwrap());
                if let Some(c) = by_tab.captures(&part) {
                    let other: i64 = c[1].parse().ok()?;
                    if other != fid {
                        out.push(("side", other, what.to_string()));
                        continue;
                    }
                }
            }
            let nested = curve.is_empty() || curve.starts_with('F');
            let kind = type_of(fid);
            let edge_flange = nested && kind.as_deref() == Some("sheet_flange");
            out.push(match what {
                // an edge flange's faces: SolidWorks draws its outline and gives it the sheet's
                // thickness, so its two sheet faces are its start and end and the faces at its ends
                // and far edge its outline's sides, each named once for all its panels (a round on
                // the corners of its far edges names those short edges as two sides, from start
                // to end)
                "top" | "bottom" if edge_flange => ("end", fid, what.to_string()),
                "end0" | "end1" | "far" | "near" if edge_flange => ("side", fid, what.to_string()),
                // a face named so alone where the feature is no sheet metal: an extrude's end face
                // (`F2:side:l9|F2:top`)
                "top" | "bottom" if curve.is_empty() && kind.as_deref().is_some_and(|t| !t.starts_with("sheet_")) => ("end", fid, what.to_string()),
                // any other sheet's faces without a curve: each its own
                "top" | "bottom" | "far" | "near" if nested => ("side", fid, format!("{what}:{curve}")),
                "top" | "bottom" => ("side", fid, curve.to_string()),
                "far" | "near" => ("side", fid, format!("{what}:{curve}")),
                // SolidWorks names a flange's ends once for all its panels (its fillet lists an
                // edge on each panel with the same two faces): the panel is left out here too
                "end0" | "end1" => ("end", fid, what.to_string()),
                _ => ("bend", fid, format!("{what}:{curve}")),
            });
            continue;
        }
        // a face a mirror or pattern copied (`F8:side:l4@F9.1`): SolidWorks names it as a side of the
        // mirror or pattern, whichever kind of face it copies
        static COPIED: OnceLock<Regex> = OnceLock::new();
        let copied = COPIED.get_or_init(|| Regex::new(r"^(F\d+:.+)@F(\d+)\.(\d+)(?:#\[.*\])?(?:#\d+)?$").unwrap());
        if let Some(c) = copied.captures(&part).filter(|c| c[1].matches('[').count() == c[1].matches(']').count()) {
            out.push(("side", c[2].parse().ok()?, format!("{}@{}", &c[1], &c[3])));
            continue;
        }
        let m = face_re().captures(&part)?;
        let fid: i64 = m[1].parse().ok()?;
        // (a thin extrude's walls, `F12:wall:l6:left`: sides of the feature to SolidWorks)
        out.push(if let Some(c) = m.get(2).or_else(|| m.get(5)) {
            ("side", fid, c.as_str().to_string())
        } else if let Some(c) = m.get(3) {
            ("end", fid, c.as_str().to_string())
        } else {
            ("blend", fid, m.get(4).map_or(String::new(), |c| c.as_str().to_string()))
        });
    }
    if out.len() == 2 {
        let b = out.pop().unwrap();
        Some((out.pop().unwrap(), b))
    } else {
        None
    }
}

/// `faces`, for a face of the design: an edge flange's faces as SolidWorks counts them, and a face
/// named `F<n>:top` or `F<n>:bottom` alone an end face where feature n is no sheet metal (an
/// extrude's, `F2:side:l9|F2:top`); a base plate's keep their own names. A chamfer's
/// face is named after the two faces of its edge, `A#[B]` for `A|B`: where a chamfer of the
/// design has that edge, the face is that chamfer's (a blend, as a fillet's, named by its edge).
pub fn faces_in(name: &str, design: &Value) -> Option<ScPair> {
    let type_of = |id: i64| {
        design["features"].as_array().into_iter().flatten().find(|g| g["id"].as_i64() == Some(id)).and_then(|g| g["type"].as_str()).map(String::from)
    };
    let (a, b) = faces_typed(name, &type_of)?;
    let parts = split(unnumbered(name));
    if parts.len() != 2 || !parts.iter().any(|p| p.ends_with(']')) {
        return Some((a, b));
    }
    let chamfers: Vec<(i64, Vec<String>)> = design["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|g| g["type"] == "chamfer")
        .map(|g| (g["id"].as_i64().unwrap_or(0), g["edge_names"].as_array().map_or(vec![], |e| e.iter().filter_map(|x| x.as_str().map(String::from)).collect())))
        .collect();
    let of = |p: &str, f: ScFace| -> ScFace {
        for (id, names) in &chamfers {
            for e in names {
                let ab = split(unnumbered(e));
                if ab.len() == 2 && (p == format!("{}#[{}]", ab[0], ab[1]) || p == format!("{}#[{}]", ab[1], ab[0])) {
                    return ("blend", *id, e.clone());
                }
            }
        }
        f
    };
    Some((of(&parts[0], a), of(&parts[1], b)))
}

/// Every edge of the design's bodies: (faces, mid point, name).
pub fn body_edges(design: &Value, ev: &mut dyn Evaluator) -> Option<Vec<ScEdge>> {
    body_edges_raw(design, ev).map(|x| x.0)
}

/// The same, and every edge as (mid point, name), those whose faces aren't read too (a hole's
/// bore); see the Python.
pub fn body_edges_raw(design: &Value, ev: &mut dyn Evaluator) -> Option<(Vec<ScEdge>, Vec<(Value, String)>)> {
    body_edges_records(design, ev).map(|(edges, raw, _)| (edges, raw))
}

fn body_edges_records(design: &Value, ev: &mut dyn Evaluator) -> Option<(Vec<ScEdge>, Vec<(Value, String)>, Vec<Value>)> {
    let Value::Array(all) = ev.edges(design)? else { return None };
    let mut out = Vec::new();
    let mut raw = Vec::new();
    for e in &all {
        let name = e.get("name").and_then(Value::as_str).unwrap_or("");
        if !e["mid"].is_null() {
            raw.push((e["mid"].clone(), name.to_string()));
        }
        if let Some(fc) = faces_in(name, design) {
            out.push((fc, e["mid"].clone(), name.to_string()));
        }
    }
    Some((out, raw, all))
}

/// Every face of the design's bodies as `model.faces` gives it.
pub fn body_faces(design: &Value, ev: &mut dyn Evaluator) -> Vec<Value> {
    ev.faces(design).and_then(|v| v.as_array().cloned()).unwrap_or_default()
}

/// `from` and all that meets it, or what meets it, and so on.
fn reached<T: Copy + Eq + std::hash::Hash>(from: T, meets: &HashMap<T, HashSet<T>>) -> HashSet<T> {
    let (mut all, mut left) = (HashSet::from([from]), vec![from]);
    while let Some(x) = left.pop() {
        left.extend(meets.get(&x).into_iter().flatten().filter(|y| all.insert(**y)));
    }
    all
}

fn key_pair(a: &ScFace, b: &ScFace) -> (ScFace, ScFace) {
    if a <= b { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) }
}

/// One answer: the SolidCraft edges (mid point, name) in SolidWorks' order, with every
/// assignment that reaches them.
pub type Solution = (Vec<(Value, String)>, Vec<Amap>);

/// Assignments of SolidWorks faces to SolidCraft's that make every edge in `sw_edges` an edge of
/// `sc_edges` (see the Python for the search).
#[allow(clippy::too_many_arguments)]
pub fn solve(
    sw_edges: &[Edge], sc_edges: &[ScEdge], design_id: &HashMap<u32, Vec<i64>>, sketch_curves: &HashMap<i64, Vec<String>>,
    known: Option<&[Amap]>, blends: &HashMap<i64, Vec<String>>, ends: &[Edge], all_edges: &[ScEdge],
) -> Vec<Solution> {
    solve_skipping(sw_edges, sc_edges, design_id, sketch_curves, known, blends, ends, all_edges, 0, false, &|| false)
}

/// `solve`, leaving out up to `max_skip` of SolidWorks' edges that no assignment can name at all
/// (each answer then has fewer edges; those with more come first). It stops once `late`, with what it
/// has: a search over many edges can take minutes, and nothing is built after that.
#[allow(clippy::too_many_arguments)]
fn solve_skipping(
    sw_edges: &[Edge], sc_edges: &[ScEdge], design_id: &HashMap<u32, Vec<i64>>, sketch_curves: &HashMap<i64, Vec<String>>,
    known: Option<&[Amap]>, blends: &HashMap<i64, Vec<String>>, ends: &[Edge], all_edges: &[ScEdge], max_skip: usize, distinct: bool, late: &dyn Fn() -> bool,
) -> Vec<Solution> {
    if late() {
        return vec![];
    }
    let kinds_fit = |r: &FaceRef, face: &ScFace| -> bool {
        if !design_id.get(&r.fid).is_some_and(|ds| ds.contains(&face.1)) {
            return false;
        }
        let d = face.1;
        if !r.side {
            return face.0 == "end";
        }
        face.0 == if blends.contains_key(&d) { "blend" } else { "side" }
    };
    // SolidWorks gives the faces a mirror or pattern copied one number for all of them or several, so
    // such a reference can be any of its copies and is bound to none. Beside one, a face can be a
    // copy of its own (`F8:side:l1@1` for a side of F8)
    let copy_of = |r: &FaceRef, face: &ScFace, beside_copy: bool| -> bool {
        r.side && face.2.contains('@') && design_id.get(&r.fid).is_some_and(|ds| ds.contains(&face.1)
            || beside_copy && ds.iter().any(|d| face.2.starts_with(&format!("F{d}:side:"))))
    };
    let copied_ref = |r: &FaceRef| r.side && design_id.get(&r.fid)
        .is_some_and(|ds| sc_edges.iter().flat_map(|e| [&e.0 .0, &e.0 .1]).any(|f| ds.contains(&f.1) && f.2.contains('@')));
    let copied: HashSet<FaceRef> = sw_edges.iter().flat_map(|e| [e.0, e.1]).collect::<HashSet<_>>().into_iter().filter(copied_ref).collect();
    let pair_fits = |a: &FaceRef, f1: &ScFace, b: &FaceRef, f2: &ScFace| (kinds_fit(a, f1) || copy_of(a, f1, copied.contains(b))) && (kinds_fit(b, f2) || copy_of(b, f2, copied.contains(a)));
    let can_be = |(a, b): &Edge, (f1, f2): &ScPair| pair_fits(a, f1, b, f2)
        || pair_fits(a, f2, b, f1)
        || (a == b && !copied.contains(a) && (kinds_fit(a, f1) || kinds_fit(a, f2)));
    // (an edge no edge of the body can be, by kind and feature alone: more than may be left out end
    // it here. `candidates_less_one` asks once for each edge and face, hundreds of times)
    if sw_edges.iter().filter(|e| !sc_edges.iter().any(|x| can_be(e, &x.0))).nth(max_skip).is_some() {
        return vec![];
    }
    let all_edges = if all_edges.is_empty() { sc_edges } else { all_edges };
    let touching: HashSet<(ScFace, ScFace)> = all_edges.iter().map(|(fc, _, _)| key_pair(&fc.0, &fc.1)).collect();
    // (face ref, face ref) pairs that must touch: an edge's end faces border its faces
    let mut borders: HashMap<FaceRef, HashSet<FaceRef>> = HashMap::new();
    for ((a, b), e2) in sw_edges.iter().zip(ends.iter()) {
        for x in [e2.0, e2.1] {
            for y in [*a, *b] {
                if x != y && x.side && y.side {
                    borders.entry(x).or_default().insert(y);
                    borders.entry(y).or_default().insert(x);
                }
            }
        }
    }
    // the outline a side is of, as the number of the feature's sides that meet one after another (1:
    // a closed curve's, a hole's or a disc's), and in SolidWorks whether its edges name all of it
    let mut meets: HashMap<&ScFace, HashSet<&ScFace>> = HashMap::new();
    for (a, b) in all_edges.iter().map(|e| (&e.0 .0, &e.0 .1)).filter(|(a, b)| a != b && a.0 == "side" && b.0 == "side" && a.1 == b.1) {
        meets.entry(a).or_default().insert(b);
        meets.entry(b).or_default().insert(a);
    }
    let own: HashMap<FaceRef, HashSet<FaceRef>> = borders.iter().map(|(r, bs)| (*r, bs.iter().filter(|b| b.fid == r.fid).copied().collect())).collect();
    let outline: HashMap<FaceRef, (usize, bool)> = if ends.is_empty() { HashMap::new() } else {
        sw_edges.iter().flat_map(|e| [e.0, e.1]).filter(|r| r.side).map(|r| {
            let all = reached(r, &own);
            let whole = if all.len() == 1 { !borders.contains_key(&r) } else { all.iter().all(|x| own[x].len() > 1) };
            (r, (all.len(), whole))
        }).collect()
    };
    // a curve whose face comes in pieces can be several SolidWorks entities
    static PIECE: OnceLock<Regex> = OnceLock::new();
    let piece = PIECE.get_or_init(|| Regex::new(r"F(\d+):side:([A-Za-z]+\d+)(#\[[^\]]*\])").unwrap());
    let mut pieces: HashMap<(i64, String), HashSet<String>> = HashMap::new();
    for (_fc, _m, name) in all_edges {
        for m in piece.captures_iter(name) {
            pieces.entry((m[1].parse().unwrap_or(0), m[2].to_string())).or_default().insert(m[3].to_string());
        }
    }
    let split_n: HashMap<(i64, String), usize> = pieces.into_iter().map(|(k, v)| (k, v.len())).collect();
    // Faces and edge names as numbers: the search below looks at each a great many times.
    struct Face<'a> {
        face: &'a ScFace,
        /// A side face that a side reference to its feature can be.
        in_pool: bool,
        /// How many SolidWorks entities it can stand for.
        hosts: usize,
        /// How many of its feature's sides are of the same outline.
        outline: usize,
    }
    struct PoolEdge<'a> {
        edge: &'a ScEdge,
        name: usize,
        faces: (usize, usize),
        end_pieces: usize,
    }
    /// The faces bound so far, in the order they were bound.
    type Bound = Vec<(FaceRef, usize)>;
    let known_faces = known.into_iter().flatten().flat_map(|m| m.values());
    let mut number: HashMap<&ScFace, usize> = HashMap::new();
    let mut faces: Vec<Face> = Vec::new();
    for f in sc_edges.iter().flat_map(|e| [&e.0 .0, &e.0 .1]).chain(known_faces) {
        number.entry(f).or_insert_with(|| {
            let blend = blends.get(&f.1);
            let pool = blend.or_else(|| sketch_curves.get(&f.1)).map_or(&[][..], |v| v.as_slice());
            faces.push(Face {
                face: f,
                in_pool: f.0 == (if blend.is_some() { "blend" } else { "side" }) && pool.contains(&f.2),
                hosts: split_n.get(&(f.1, f.2.clone())).copied().unwrap_or(1),
                outline: reached(f, &meets).len(),
            });
            faces.len() - 1
        });
    }
    let touching: HashSet<(usize, usize)> = touching.iter()
        .filter_map(|(a, b)| Some((*number.get(a)?, *number.get(b)?))).flat_map(|(a, b)| [(a, b), (b, a)]).collect();
    let get = |r: &FaceRef, bound: &Bound| bound.iter().find(|x| x.0 == *r).map(|x| x.1);
    // whether `r` can be `face`: what that binds (nothing where it is bound so already)
    let fits = |r: &FaceRef, face: usize, bound: &Bound, beside: &FaceRef| -> Option<Option<(FaceRef, usize)>> {
        let f = &faces[face];
        if copy_of(r, f.face, copied.contains(beside)) {
            return Some(None);
        }
        if !design_id.get(&r.fid)?.contains(&f.face.1) {
            return None;
        }
        if let Some(have) = get(r, bound) {
            return (have == face).then_some(None);
        }
        if r.side {
            if !f.in_pool {
                return None;
            }
            let bs = borders.get(r);
            let beside = |x: &FaceRef| bs.is_some_and(|b| b.contains(x));
            if bound.iter().any(|(nb, other)| *other != face && beside(nb) && !touching.contains(&(face, *other))) {
                return None; // SolidWorks says these faces meet; these SolidCraft faces don't
            }
            let sharers = || bound.iter().filter(|(r2, val)| *val == face && r2 != r && r2.side && r2.fid == r.fid);
            if sharers().count() >= f.hosts && !sharers().all(|(x, _)| beside(x)) {
                return None; // other entities have that curve already
            }
            return Some(Some((*r, face)));
        }
        if f.face.0 != "end" {
            return None;
        }
        let other = get(&FaceRef { side: false, fid: r.fid, v: 1u32.wrapping_sub(r.v) }, bound);
        if other.is_some_and(|o| faces[o].face.2 == f.face.2) {
            return None; // start and end are two faces
        }
        Some(Some((*r, face)))
    };
    // edges on a flange's whole end go before those on a numbered piece of it (`F10:end1:…#2`):
    // the walls a cut through the flange's far edge leaves, which SolidCraft numbers as pieces of
    // its end
    static PIECE_OF_END: OnceLock<Regex> = OnceLock::new();
    let piece_of_end = PIECE_OF_END.get_or_init(|| Regex::new(r"^F\d+:end[01](?::[^#|]*)?#\d+$").unwrap());
    let mut names: HashMap<&str, usize> = HashMap::new();
    let numbered: Vec<PoolEdge> = sc_edges.iter().map(|e| {
        let n = names.len();
        PoolEdge {
            edge: e,
            name: *names.entry(e.2.as_str()).or_insert(n),
            faces: (number[&e.0 .0], number[&e.0 .1]),
            end_pieces: split(&e.2).iter().filter(|p| piece_of_end.is_match(p)).count(),
        }
    }).collect();
    // each SolidWorks edge's possible SolidCraft edges, by kind and feature alone
    let pool: Vec<Vec<&PoolEdge>> = sw_edges
        .iter()
        // (an edge SolidWorks gives as one face twice, a cylinder's rim: any edge of that face)
        .map(|e| numbered.iter().filter(|x| can_be(e, &x.edge.0)).collect())
        .collect();

    struct Ctx<'a> {
        solutions: Vec<(Vec<&'a PoolEdge<'a>>, Bound)>,
        work: usize,
        edges: usize,
        /// For each edge on copied faces, the first that SolidWorks names as it does.
        alike: Vec<Option<usize>>,
        /// Steps taken (the clock is asked every `STEPS_PER_LOOK`), and whether time was up.
        steps: usize,
        stopped: bool,
        late: &'a dyn Fn() -> bool,
    }
    /// An edge that can be taken, and the faces that binds.
    type Opt<'a> = (&'a PoolEdge<'a>, [Option<(FaceRef, usize)>; 2]);
    let matches = |work: &mut usize, i: usize, bound: &mut Bound, used: &[(usize, usize)]| -> Vec<Opt> {
        let (a, b) = sw_edges[i];
        let mut out: Vec<((usize, usize), usize, Opt)> = Vec::new();
        for &e in &pool[i] {
            *work += 1;
            for (f1, f2) in [e.faces, (e.faces.1, e.faces.0)] {
                let Some(b1) = fits(&a, f1, bound, &b) else { continue };
                let b2 = if a == b && !copied.contains(&a) {
                    // SolidWorks gives one face for it (a cylinder's rim between its end and its
                    // side): an edge of that face, the other face left open
                    None
                } else {
                    let n = bound.len();
                    bound.extend(b1);
                    let b2 = fits(&b, f2, bound, &a);
                    bound.truncate(n);
                    let Some(b2) = b2 else { continue };
                    b2
                };
                let mut twin = 0;
                if used.iter().any(|u| u.1 == e.name) {
                    if distinct {
                        continue; // (each SolidWorks edge its own: a solid's bends)
                    }
                    // an edge already taken: only by an entity sharing its curve with a neighbour
                    let shared = [(&a, f1), (&b, f2)].iter().any(|(r, f)| r.side && bound.iter().any(|(r2, v)| r2 != *r && v == f));
                    if !shared {
                        // or by its twin, last: an edge SolidWorks has in pieces, each with the same
                        // two faces, can be whole here
                        if copied.contains(&a) || copied.contains(&b) || !used.iter().any(|&(j, n)| n == e.name && (sw_edges[j] == (a, b) || sw_edges[j] == (b, a))) {
                            continue;
                        }
                        twin = 1;
                    }
                }
                let taken = [b1, b2].iter().flatten().filter(|(_, f)| bound.iter().any(|(_, v)| v == f)).count();
                // (only the order: whether SolidWorks' face is of an outline with as many sides)
                let unlike = [b1, b2].iter().flatten().filter(|(r, f)| outline.get(r).is_some_and(|&(n, whole)| if whole { faces[*f].outline != n } else { faces[*f].outline < n })).count();
                out.push(((twin, taken), unlike, (e, [b1, b2])));
            }
        }
        // faces no other entity has first: sharing a split curve is the exception. Then those of an
        // outline with as many sides: a hole's rim or a slot's on a plate's outline is found wrong
        // only once the outline runs out of edges, after thousands of steps
        out.sort_by_key(|(taken, unlike, o)| (*taken, *unlike, o.0.end_pieces)); // stable
        out.into_iter().map(|o| o.2).collect()
    };
    type Matches<'a, 'b> = &'b dyn Fn(&mut usize, usize, &mut Bound, &[(usize, usize)]) -> Vec<Opt<'a>>;
    fn walk<'a>(ctx: &mut Ctx<'a>, left: &[usize], bound: &mut Bound, used: &mut Vec<(usize, usize)>, picked: &mut Vec<(usize, &'a PoolEdge<'a>)>, matches: Matches<'a, '_>) {
        ctx.steps += 1;
        if ctx.steps % STEPS_PER_LOOK == 0 {
            ctx.stopped |= (ctx.late)();
        }
        if ctx.stopped || ctx.solutions.len() >= MAX_SOLUTIONS || ctx.work > BUDGET {
            return;
        }
        if left.is_empty() {
            let found = (0..ctx.edges).filter_map(|i| picked.iter().find(|p| p.0 == i).map(|p| p.1)).collect();
            ctx.solutions.push((found, bound.clone()));
            return;
        }
        let mut best: Option<(usize, Vec<Opt>)> = None;
        for &i in left {
            let opts = matches(&mut ctx.work, i, bound, used);
            if opts.is_empty() {
                return; // this branch can't name that edge
            }
            if best.as_ref().is_none_or(|b| opts.len() < b.1.len()) {
                best = Some((i, opts));
            }
        }
        let (i, mut opts) = best.unwrap();
        // edges SolidWorks names alike, on copied faces: in the body's order, not in every order
        if let Some(last) = picked.iter().filter(|(j, _)| ctx.alike[i].is_some() && ctx.alike[*j] == ctx.alike[i]).map(|(_, e)| e.name).max() {
            opts.retain(|(e, _)| e.name > last);
        }
        let rest: Vec<usize> = left.iter().copied().filter(|j| *j != i).collect();
        for (e, binds) in opts {
            let n = bound.len();
            bound.extend(binds.into_iter().flatten());
            used.push((i, e.name));
            picked.push((i, e));
            walk(ctx, &rest, bound, used, picked, matches);
            picked.pop();
            used.pop();
            bound.truncate(n);
        }
    }
    let alike: Vec<Option<usize>> = sw_edges.iter().map(|e| (copied.contains(&e.0) || copied.contains(&e.1))
        .then(|| sw_edges.iter().position(|x| x == e || (x.1, x.0) == *e)).flatten()).collect();
    let mut ctx = Ctx { solutions: Vec::new(), work: 0, edges: sw_edges.len(), alike, steps: 0, stopped: false, late };
    // restarts: each way of placing the most constrained edge is searched on its own budget
    let every: Vec<usize> = (0..sw_edges.len()).collect();
    let empty = [Amap::new()];
    let starts: &[Amap] = match known {
        Some(k) if !k.is_empty() => k,
        _ => &empty,
    };
    // all the search asks of a start: the faces of these edges' references, of those beside them and
    // of their features' other ends, and what else is on a face an edge could take. Starts that
    // differ in other faces only (an earlier fillet's, elsewhere) are one search: where that found
    // nothing it isn't run again
    let asked: HashSet<FaceRef> = sw_edges.iter().flat_map(|e| [e.0, e.1])
        .flat_map(|r| borders.get(&r).into_iter().flatten().copied().chain([r, FaceRef { side: false, fid: r.fid, v: 1u32.wrapping_sub(r.v) }])).collect();
    let taken_faces: HashSet<usize> = pool.iter().flatten().flat_map(|e| [e.faces.0, e.faces.1]).collect();
    let mut nothing: HashSet<BTreeSet<(bool, u32, u32, usize)>> = HashSet::new();
    for k in starts {
        ctx.stopped |= late();
        if ctx.stopped {
            break;
        }
        let same: BTreeSet<_> = k.iter().map(|(r, f)| (r, number[f])).filter(|(r, f)| asked.contains(r) || taken_faces.contains(f))
            .map(|(r, f)| (r.side, r.fid, r.v, f)).collect();
        if nothing.contains(&same) {
            continue;
        }
        let had = ctx.solutions.len();
        let mut bound: Bound = k.iter().map(|(r, f)| (*r, number[f])).collect();
        let firsts: Vec<(usize, Vec<Opt>)> = every.iter().map(|&i| (i, matches(&mut ctx.work, i, &mut bound, &[]))).collect();
        let dead = firsts.iter().filter(|(_, o)| o.is_empty()).count();
        if dead > max_skip || dead == firsts.len() {
            continue;
        }
        let live: Vec<usize> = firsts.iter().filter(|(_, o)| !o.is_empty()).map(|(i, _)| *i).collect();
        let (i0, opts) = firsts.into_iter().filter(|(_, o)| !o.is_empty()).min_by_key(|x| x.1.len()).unwrap();
        let rest: Vec<usize> = live.into_iter().filter(|j| *j != i0).collect();
        for (e, binds) in opts {
            ctx.work = 0;
            let n = bound.len();
            bound.extend(binds.into_iter().flatten());
            walk(&mut ctx, &rest, &mut bound, &mut vec![(i0, e.name)], &mut vec![(i0, e)], &matches);
            bound.truncate(n);
            if ctx.stopped || ctx.solutions.len() >= MAX_SOLUTIONS {
                break;
            }
        }
        if ctx.solutions.len() == had {
            nothing.insert(same);
        }
    }
    let solutions: Vec<(Vec<(Value, String)>, Amap)> = ctx.solutions.into_iter().map(|(found, bound)| {
        (found.into_iter().map(|e| (e.edge.1.clone(), e.edge.2.clone())).collect(),
         bound.into_iter().map(|(r, f)| (r, faces[f].face.clone())).collect())
    }).collect();
    // the same edges reached by different assignments are one answer, keeping the assignments
    let mut groups: Vec<(BTreeSet<String>, Solution)> = Vec::new();
    for (s, amap) in solutions {
        let key: BTreeSet<String> = s.iter().map(|x| x.1.clone()).collect();
        let g = match groups.iter().position(|g| g.0 == key) {
            Some(i) => i,
            None => {
                groups.push((key, (s, vec![])));
                groups.len() - 1
            }
        };
        if !groups[g].1 .1.contains(&amap) {
            groups[g].1 .1.push(amap);
        }
    }
    let mut out: Vec<Solution> = groups.into_iter().map(|g| g.1).collect();
    out.sort_by_key(|s| std::cmp::Reverse(s.0.len())); // stable
    out
}

/// The edge sets the fillet could round in the design `prefix` (everything before it), each with
/// the assignments that reach it. Smooth edges (an arc running on from a line) are left out.
pub fn candidates(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator, known: Option<&[Amap]>, part: &[PartEdge]) -> Vec<Solution> {
    let out = grouped_candidates(prefix, fillet, feats, ev, known, false, part);
    let out = if out.is_empty() { through_cut_edges(prefix, fillet, feats, ev) } else { out };
    with_bodies(out, prefix, ev)
}

/// Faces of two bodies can have the same names (one cut through both), and SolidCraft then loses
/// a pick by such a name: where one body alone has an edge of every name picked, the picks are
/// its edges and the feature says which it is. Marked on the names here and taken off as the design
/// is written (`name_bodies`).
fn with_bodies(mut out: Vec<Solution>, prefix: &Value, ev: &mut dyn Evaluator) -> Vec<Solution> {
    if out.is_empty() {
        return out;
    }
    let Some((_, _, records)) = body_edges_records(prefix, ev) else { return out };
    for (picks, _) in &mut out {
        if let Some((body, mids)) = body_of(picks, &records) {
            for ((mid, name), at) in picks.iter_mut().zip(mids) {
                *mid = at;
                *name = format!("{name}{IN_BODY}{body}");
            }
        }
    }
    out
}

/// The one body that has an edge of every pick's name, and those edges' mid points, for picks some
/// of whose names two bodies share.
fn body_of(picks: &[(Value, String)], records: &[Value]) -> Option<(String, Vec<Value>)> {
    let bodies_of = |name: &str| records.iter().filter(|r| r["name"] == name).filter_map(|r| r["body"].as_str()).collect::<BTreeSet<_>>();
    if !picks.iter().any(|p| bodies_of(&p.1).len() > 1) {
        return None;
    }
    let mut all = bodies_of(&picks.first()?.1);
    for (_, name) in picks {
        let here = bodies_of(name);
        all.retain(|b| here.contains(b));
    }
    let body = all.first().copied().filter(|_| all.len() == 1)?;
    let mids = picks.iter().map(|(_, name)| records.iter().find(|r| r["body"] == body && r["name"] == name.as_str()).map(|r| r["mid"].clone())).collect::<Option<_>>()?;
    Some((body.to_string(), mids))
}

const IN_BODY: char = '\u{a7}';

/// A pick's name as the design holds it.
pub fn unmarked_name(name: &str) -> &str {
    name.split(IN_BODY).next().unwrap_or(name)
}

/// Every feature's edge names in `design` as it holds them, and the body they are on.
pub fn name_bodies(design: &mut Value) {
    for f in design["features"].as_array_mut().into_iter().flatten() {
        let mut body = None;
        for name in f.get_mut("edge_names").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some((n, b)) = name.as_str().and_then(|n| n.split_once(IN_BODY)) {
                body = Some(b.to_string());
                *name = Value::from(n);
            }
        }
        if let Some(body) = body {
            f["body"] = Value::from(body);
        }
    }
}

/// A round on the mouth of a cut that goes through: SolidWorks can name the cut's end there, and
/// SolidCraft's cut has none. The edges where the cut meets the other feature it names, each
/// alone, then together (the check of the shape says which).
fn through_cut_edges(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator) -> Vec<Solution> {
    let [(a, b)] = fillet.edges[..] else { return vec![] };
    let cut = |r: FaceRef| feats.iter().find(|f| f.fid == r.fid && f.kind == "cut");
    let Some((cut, other)) = cut(b).map(|c| (c, a)).or_else(|| cut(a).map(|c| (c, b))) else { return vec![] };
    let id = |name: &str| prefix["features"].as_array()?.iter().find(|g| g["name"] == name)?["id"].as_i64();
    let Some(other) = feats.iter().find(|f| f.fid == other.fid && f.fid != cut.fid) else { return vec![] };
    let (Some(cut), Some(other)) = (id(&cut.name), id(&other.name)) else { return vec![] };
    let Some((every, _, _)) = body_edges_records(prefix, ev) else { return vec![] };
    if every.iter().any(|(p, _, _)| [&p.0, &p.1].iter().any(|f| f.0 == "end" && f.1 == cut)) {
        return vec![];
    }
    let mouths: Vec<(Value, String)> = every.iter()
        .filter(|(p, _, _)| (p.0 .1, p.1 .1) == (cut, other) || (p.0 .1, p.1 .1) == (other, cut))
        .map(|(_, mid, name)| (mid.clone(), name.clone()))
        .collect();
    if mouths.is_empty() || mouths.len() > 4 {
        return vec![];
    }
    let mut out: Vec<Solution> = mouths.iter().map(|m| (vec![m.clone()], vec![])).collect();
    if mouths.len() > 1 {
        out.push((mouths, vec![]));
    }
    out
}

/// Where `candidates` finds none: the edge sets with one of the edges SolidWorks names left out
/// in turn (it may still name one a feature before the fillet cut away: a corner a cut took off
/// whole), for three or more edges.
pub fn candidates_less_one(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator, known: Option<&[Amap]>) -> Vec<Solution> {
    if fillet.edges.len() < 3 {
        return vec![];
    }
    let out = grouped_candidates(prefix, fillet, feats, ev, known, true, &[]);
    with_bodies(out, prefix, ev)
}

fn grouped_candidates(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator, known: Option<&[Amap]>, less_one: bool, part: &[PartEdge]) -> Vec<Solution> {
    // without the edges a later round or chamfer names too, tried first: a rounded edge is gone,
    // so this one didn't round those
    let mut out = vec![];
    if let Some(alone) = not_named_later(fillet, feats).filter(|a| !less_one || a.edges.len() >= 3) {
        append_alternatives(&mut out, candidates_with(prefix, &alone, feats, ev, known, less_one, part));
    }
    if fillet.edge_alternatives.is_empty() {
        let all = candidates_with(prefix, fillet, feats, ev, known, less_one, part);
        if out.is_empty() {
            return all;
        }
        append_alternatives(&mut out, all);
        return out;
    }
    // the original selection first, unless it names one edge, with the same faces at its ends,
    // twice: it holds more than a selection then
    let last = repeats_an_edge(fillet);
    if !last {
        append_alternatives(&mut out, candidates_with(prefix, fillet, feats, ev, known, less_one, part));
    }
    for (edges, ends) in &fillet.edge_alternatives {
        let mut alt = fillet.clone();
        alt.edges = edges.clone();
        alt.edge_ends = ends.clone();
        alt.edge_lines.clear();
        alt.edge_alternatives.clear();
        if !less_one || alt.edges.len() >= 3 {
            append_alternatives(&mut out, candidates_with(prefix, &alt, feats, ev, known, less_one, part));
        }
    }
    if last {
        append_alternatives(&mut out, candidates_with(prefix, fillet, feats, ev, known, less_one, part));
    }
    out
}

/// The fillet on those of its edges that no round or chamfer after it names (the same two faces
/// with the same faces at its ends), where that leaves out some and not all.
fn not_named_later(fillet: &Feature, feats: &[Feature]) -> Option<Feature> {
    if fillet.edge_ends.len() != fillet.edges.len() {
        return None;
    }
    let sorted = |&(a, b): &(FaceRef, FaceRef)| if a <= b { (a, b) } else { (b, a) };
    let at = feats.iter().position(|f| f.fid == fillet.fid)?;
    let later: HashSet<(Edge, Edge)> = feats[at + 1..]
        .iter()
        .filter(|f| (f.kind == "fillet" || f.kind == "chamfer") && f.edge_ends.len() == f.edges.len())
        .flat_map(|f| f.edges.iter().zip(&f.edge_ends).map(|(e, x)| (sorted(e), sorted(x))))
        .collect();
    let (edges, ends): (Vec<Edge>, Vec<Edge>) =
        fillet.edges.iter().zip(&fillet.edge_ends).filter(|(e, x)| !later.contains(&(sorted(e), sorted(x)))).map(|(e, x)| (*e, *x)).unzip();
    if edges.is_empty() || edges.len() == fillet.edges.len() {
        return None;
    }
    let mut alone = fillet.clone();
    alone.edges = edges;
    alone.edge_ends = ends;
    alone.edge_lines.clear();
    alone.edge_alternatives.clear();
    Some(alone)
}

fn repeats_an_edge(fillet: &Feature) -> bool {
    let sorted = |&(a, b): &(FaceRef, FaceRef)| if a <= b { (a, b) } else { (b, a) };
    let mut seen = std::collections::BTreeSet::new();
    fillet.edges.iter().zip(&fillet.edge_ends).any(|(e, ends)| !seen.insert((sorted(e), sorted(ends))))
}

fn append_alternatives(out: &mut Vec<Solution>, alternatives: Vec<Solution>) {
    let limit = out.len() + crate::verify::MAX_FILLET_CHOICES;
    for solution in alternatives {
        if out.len() >= limit { break; }
        if !out.iter().any(|previous| previous.0 == solution.0) { out.push(solution); }
    }
}

/// Start, end and middle (mm) of an edge of the part's own solid.
pub type PartEdge = ([f64; 3], [f64; 3], [f64; 3]);

/// Whether an edge with this middle is an edge of the finished part. A whole circle may start
/// anywhere on it, so its middle is any point as far from its centre; and a straight edge may have
/// been shortened since, so its middle is any point of a straight edge.
fn still_there(edges: &[PartEdge]) -> impl Fn(&Value) -> bool {
    const TOL: f64 = 1e-3;
    let cell = |p: &[f64; 3]| p.map(|x| (x / TOL).floor() as i64);
    let dist = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();
    let mut cells: HashMap<[i64; 3], Vec<[f64; 3]>> = HashMap::new();
    let mut circles: Vec<([f64; 3], f64)> = Vec::new();
    let mut lines: Vec<([f64; 3], [f64; 3], f64)> = Vec::new();
    for (start, end, m) in edges {
        let length = dist(start, end);
        if length > 1e-6 && dist(&[0, 1, 2].map(|k| (start[k] + end[k]) / 2.0), m) < 1e-6 {
            lines.push((*start, *end, length));
        }
        cells.entry(cell(m)).or_default().push(*m);
        if dist(start, end) < 1e-6 && dist(start, m) > 1e-6 {
            circles.push(([0, 1, 2].map(|k| (start[k] + m[k]) / 2.0), dist(start, m) / 2.0));
        }
    }
    move |mid| {
        let p = [0, 1, 2].map(|k| mid[k].as_f64().unwrap_or(f64::NAN));
        let c = cell(&p);
        (0..27).any(|n| {
            let key = [c[0] + n % 3 - 1, c[1] + n / 3 % 3 - 1, c[2] + n / 9 - 1];
            cells.get(&key).is_some_and(|v| v.iter().any(|m| dist(m, &p) <= TOL))
        }) || circles.iter().any(|(centre, r)| (dist(centre, &p) - r).abs() <= TOL)
            || lines.iter().any(|(a, b, length)| dist(a, &p) + dist(b, &p) - length <= 1e-7)
    }
}

/// Edge sets the part no longer has, first: an edge the fillet or chamfer took away isn't an edge
/// of the finished part, so a set with edges that are still there is likely another place the names
/// fit too. This only orders the sets. `edges`: of the part's own solid.
pub fn rounded_first(solutions: &mut [Solution], edges: &[PartEdge]) {
    if solutions.len() < 2 || edges.is_empty() {
        return;
    }
    let there = still_there(edges);
    // (a reading can name an edge several times)
    let once = |s: &Solution| s.0.iter().map(|e| &e.1).collect::<HashSet<_>>().len();
    let left = |s: &Solution| {
        let mut seen = HashSet::new();
        s.0.iter().filter(|e| seen.insert(e.1.clone()) && there(&e.0)).count()
    };
    let most = solutions.iter().map(once).max().unwrap_or(0);
    solutions.sort_by_cached_key(|s| most - once(s) + left(s)); // stable
}

/// Keep the original search allowance and give a grouped reading a bounded fallback.
pub fn choice_limit(fillet: &Feature) -> usize {
    crate::verify::MAX_FILLET_CHOICES * if fillet.edge_alternatives.is_empty() { 1 } else { 2 }
}

/// Whether a straight edge overlaps a positive length of a planar pad side.
/// Merged faces can span multiple pads, with the midpoint outside the source pad.
fn sweep_overlap(a: [f64; 3], b: [f64; 3], origin: [f64; 3], line: [f64; 3],
                 normal: [f64; 3], side_normal: [f64; 3], lo: f64, hi: f64) -> bool {
    let sub = |a: [f64; 3], b: [f64; 3]| [0, 1, 2].map(|i| a[i] - b[i]);
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| a[i]*b[i]).sum::<f64>();
    let len2 = dot(line, line);
    let length = dot(sub(a, b), sub(a, b)).sqrt();
    if len2 <= 1e-18 || length <= 1e-9 { return false; }
    let (da, db) = (sub(a, origin), sub(b, origin));
    if dot(da, side_normal).abs() > 1e-5 || dot(db, side_normal).abs() > 1e-5 { return false; }
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (x, y, low, high) in [
        (dot(da, line)/len2, dot(db, line)/len2, 0.0, 1.0),
        (dot(da, normal), dot(db, normal), lo, hi),
    ] {
        let delta = y - x;
        if delta.abs() <= 1e-12 {
            if x < low - 1e-7 || x > high + 1e-7 { return false; }
        } else {
            let (u, v) = ((low-x)/delta, (high-x)/delta);
            t0 = t0.max(u.min(v));
            t1 = t1.min(u.max(v));
        }
    }
    (t1 - t0) * length > 1e-5
}

fn straight_edge(record: &Value) -> Option<([f64; 3], [f64; 3])> {
    let vec3 = |v: &Value| -> Option<[f64; 3]> {
        let p = [v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?];
        (v.as_array()?.len() == 3 && p.iter().all(|x| x.is_finite())).then_some(p)
    };
    let (a, b, m, length) = (vec3(&record["start"])?, vec3(&record["end"])?,
                               vec3(&record["mid"])?, record["length"].as_f64()?);
    let dist = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| (a[i]-b[i]).powi(2)).sum::<f64>().sqrt();
    if !length.is_finite() || (length - dist(a, b)).abs() > 1e-5 || dist(m, [0, 1, 2].map(|i| (a[i]+b[i])/2.0)) > 1e-5 {
        return None;
    }
    Some((a, b))
}

/// The radius (mm) of the full round that replaces the face between these two edges: half the
/// distance between them. Only where one radius does it: straight parallel edges whose outer faces
/// are flat and square to the face between, or circles on one axis.
pub fn full_round_radius(design: &Value, picked: &[(Value, String)], ev: &mut dyn Evaluator) -> Option<f64> {
    let [one, two] = picked else { return None };
    let (_, _, records) = body_edges_records(design, ev)?;
    let find = |(mid, name): &(Value, String)| records.iter().find(|e| e["name"].as_str() == Some(name) && dist(at(&e["mid"]), at(mid)) < 1e-6).cloned();
    let (one, two) = (find(one)?, find(two)?);
    let straight = [&one, &two].iter().all(|e| dist(at(&e["start"]), at(&e["end"])) > 1e-6);
    let planes = if straight { body_faces(design, ev) } else { vec![] };
    round_between(&one, &two, &planes)
}

fn at(v: &Value) -> [f64; 3] {
    [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(f64::NAN))
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// `full_round_radius` from the two edges' records and the faces.
fn round_between(one: &Value, two: &Value, faces: &[Value]) -> Option<f64> {
    let less = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let half = |gap: f64| Some((gap / 2.0 * 1e9).round() / 1e9);
    let both = [one, two];
    let ends = both.map(|e| less(at(&e["end"]), at(&e["start"])));
    let long = ends.map(|v| dot(v, v).sqrt());
    let length = [one["length"].as_f64()?, two["length"].as_f64()?];
    if long.iter().all(|n| *n > 1e-6) {
        if (0..2).any(|i| (long[i] - length[i]).abs() > 1e-6 * long[i].max(1.0)) {
            return None; // (an arc)
        }
        let u = ends[0].map(|c| c / long[0]);
        if (dot(u, ends[1]).abs() - long[1]).abs() > 1e-9 * long[1] {
            return None;
        }
        let w = less(at(&two["start"]), at(&one["start"]));
        let t = dot(w, u);
        let w = [w[0] - t * u[0], w[1] - t * u[1], w[2] - t * u[2]];
        let gap = dot(w, w).sqrt();
        let names = both.map(|e| split(e["name"].as_str().unwrap_or("")));
        let shared: HashSet<&String> = names[0].iter().filter(|n| names[1].contains(n)).collect();
        if gap < 1e-6 || shared.len() != 1 {
            return None;
        }
        for of in &names {
            let outer = of.iter().find(|n| !shared.contains(n))?;
            let n = faces.iter().rfind(|f| f["name"].as_str() == Some(outer)).filter(|f| f["plane_normal"].is_array()).map(|f| at(&f["plane_normal"]))?;
            if (dot(n, w).abs() - gap * dot(n, n).sqrt()).abs() > 1e-6 * gap {
                return None;
            }
        }
        return half(gap);
    }
    if long.iter().any(|n| *n > 1e-6) {
        return None;
    }
    let centres = both.map(|e| {
        let (a, b) = (at(&e["start"]), at(&e["mid"]));
        [0, 1, 2].map(|i| (a[i] + b[i]) / 2.0)
    });
    let spokes = [0, 1].map(|i| less(at(&both[i]["start"]), centres[i]));
    let radii = spokes.map(|s| dot(s, s).sqrt());
    if (0..2).any(|i| (2.0 * std::f64::consts::PI * radii[i] - length[i]).abs() > 1e-6 * length[i]) {
        return None; // (not a circle)
    }
    let w = less(centres[1], centres[0]);
    let gap = dot(w, w).sqrt();
    if gap < 1e-6 {
        let gap = (radii[0] - radii[1]).abs();
        return if gap > 1e-6 { half(gap) } else { None };
    }
    if (radii[0] - radii[1]).abs() > 1e-6 || (0..2).any(|i| dot(spokes[i], w).abs() > 1e-6 * gap * radii[i]) {
        return None;
    }
    half(gap)
}

/// Clip a straight edge to a convex cap, requiring positive overlap.
fn cap_overlap(a: [f64; 3], b: [f64; 3], poly: &[[f64; 3]], n: [f64; 3], origin: [f64; 3]) -> bool {
    let sub = |a: [f64; 3], b: [f64; 3]| [0, 1, 2].map(|i| a[i] - b[i]);
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| a[i]*b[i]).sum::<f64>();
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]];
    if poly.len() < 3 || dot(sub(a, origin), n).abs() > 1e-5 || dot(sub(b, origin), n).abs() > 1e-5 { return false; }
    let turn = dot(cross(sub(poly[1], poly[0]), sub(poly[2], poly[1])), n);
    if turn.abs() <= 1e-8 { return false; }
    let sign = turn.signum();
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (i, p) in poly.iter().enumerate() {
        let edge = sub(poly[(i+1)%poly.len()], *p);
        let (x, y) = (sign * dot(cross(edge, sub(a, *p)), n), sign * dot(cross(edge, sub(b, *p)), n));
        let delta = y - x;
        if delta.abs() <= 1e-12 {
            if x < -1e-7 { return false; }
        } else if delta > 0.0 {
            t0 = t0.max(-x/delta);
        } else {
            t1 = t1.min(-x/delta);
        }
    }
    (t1 - t0) * dot(sub(a, b), sub(a, b)).sqrt() > 1e-5
}

/// Prefer existing selections whose source endpoint faces meet the rebuilt
/// edge's vertices. Split intersections can have identical face pairs.
fn rank_by_edge_ends(mut solutions: Vec<Solution>, fillet: &Feature, design_id: &HashMap<u32, Vec<i64>>,
                     edges: &[ScEdge], records: &[Value]) -> Vec<Solution> {
    const TOL: f64 = 1e-5;
    if solutions.is_empty() || fillet.edge_ends.is_empty() || fillet.edge_ends.len() != fillet.edges.len() { return solutions; }
    let point = |v: &Value| -> Option<[f64; 3]> {
        let p = [v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?];
        (v.as_array()?.len() == 3 && p.iter().all(|x| x.is_finite())).then_some(p)
    };
    let key = |p: [f64; 3]| p.map(|x| (x / TOL).floor() as i64);
    let close = |p: [f64; 3], q: [f64; 3]| (0..3).map(|i| (p[i]-q[i]).powi(2)).sum::<f64>() <= TOL*TOL;
    let mut faces: HashMap<&str, Option<&ScPair>> = HashMap::new();
    for (fc, _, name) in edges { faces.entry(name).and_modify(|v| *v = None).or_insert(Some(fc)); }
    let mut rec: HashMap<&str, Option<&Value>> = HashMap::new();
    for r in records {
        if let Some(name) = r["name"].as_str() { rec.entry(name).and_modify(|v| *v = None).or_insert(Some(r)); }
    }
    let mut buckets: HashMap<[i64; 3], Vec<([f64; 3], &ScPair)>> = HashMap::new();
    for (name, fc) in &faces {
        let (Some(fc), Some(r)) = (*fc, rec.get(name).and_then(|r| *r)) else { continue };
        for p in [point(&r["start"]), point(&r["end"])].into_iter().flatten() {
            buckets.entry(key(p)).or_default().push((p, fc));
        }
    }
    let incident = |p: [f64; 3]| -> HashSet<ScFace> {
        let k = key(p);
        let mut out = HashSet::new();
        for x in -1..=1 { for y in -1..=1 { for z in -1..=1 {
            let b = [k[0].saturating_add(x), k[1].saturating_add(y), k[2].saturating_add(z)];
            if let Some(items) = buckets.get(&b) {
                for (q, fc) in items { if close(p, *q) { out.insert(fc.0.clone()); out.insert(fc.1.clone()); } }
            }
        }}}
        out
    };
    let supports = |r: FaceRef, main: Edge, own: &ScPair, at: &HashSet<ScFace>| -> bool {
        let Some(ids) = design_id.get(&r.fid) else { return false };
        at.iter().any(|f| ids.contains(&f.1) && (if r.side { f.0 == "side" || f.0 == "blend" } else { f.0 == "end" }) &&
            (r == main.0 || r == main.1 || f != &own.0 && f != &own.1))
    };
    let wanted: HashSet<&str> = solutions.iter().filter(|s| s.0.len() == fillet.edges.len())
        .flat_map(|s| s.0.iter().map(|(_, name)| name.as_str())).collect();
    let mut scores: HashMap<&str, (&ScPair, HashSet<ScFace>, HashSet<ScFace>)> = HashMap::new();
    for (name, fc) in &faces {
        if !wanted.contains(name) { continue; }
        let (Some(fc), Some(r)) = (*fc, rec.get(name).and_then(|r| *r)) else { continue };
        let (Some(a), Some(b)) = (point(&r["start"]), point(&r["end"])) else { continue };
        if !close(a, b) { scores.insert(name, (fc, incident(a), incident(b))); }
    }
    drop(wanted);
    solutions.sort_by_cached_key(|s| {
        let mut count = 0;
        // A face already bound by the solver identifies the actual curve, not
        // just its feature. Score one consistent assignment at a time.
        let mut exact = vec![0; s.1.len()];
        if s.0.len() == fillet.edges.len() {
            for ((main, ends), (_, name)) in fillet.edges.iter().zip(&fillet.edge_ends).zip(&s.0) {
                let Some((own, a, b)) = scores.get(name.as_str()) else { continue };
                for (i, map) in s.1.iter().enumerate() {
                    let matches = |r: FaceRef, at: &HashSet<ScFace>| {
                        r != main.0 && r != main.1 && map.get(&r)
                            .is_some_and(|f| f != &own.0 && f != &own.1 && at.contains(f))
                    };
                    exact[i] += (matches(ends.0, a) as usize + matches(ends.1, b) as usize)
                        .max(matches(ends.0, b) as usize + matches(ends.1, a) as usize);
                }
                if ![ends.0, ends.1].iter().all(|r| r.fid == main.0.fid || r.fid == main.1.fid) &&
                    (supports(ends.0, *main, own, a) && supports(ends.1, *main, own, b) ||
                     supports(ends.0, *main, own, b) && supports(ends.1, *main, own, a)) { count += 1; }
            }
        }
        // Several source edges can collapse to one rebuilt edge after a face
        // merge. Prefer a complete distinct selection and retain collapsed sets
        // as fallbacks when the source really did split a collinear face.
        let distinct = if s.0.len() == fillet.edges.len() {
            s.0.iter().map(|(_, n)| n.as_str()).collect::<HashSet<_>>().len()
        } else { 0 };
        std::cmp::Reverse((distinct, exact.into_iter().max().unwrap_or(0), count))
    });
    solutions
}

/// Alternate names for a later pad's faces when a coplanar face keeps the
/// earlier pad's name. Only bounded straight sweeps and planar faces qualify.
fn merged_face_edges(prefix: &Value, feats: &[Feature], sc: &[ScEdge], faces: &[Value], wanted: &HashSet<u32>, records: &[Value]) -> Vec<ScEdge> {
    type V = [f64; 3];
    let sub = |a: V, b: V| [0, 1, 2].map(|i| a[i] - b[i]);
    let dot = |a: V, b: V| (0..3).map(|i| a[i] * b[i]).sum::<f64>();
    let cross = |a: V, b: V| [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]];
    let unit = |a: V| { let l = dot(a, a).sqrt(); (l > 1e-9).then(|| a.map(|v| v / l)) };
    let vec3 = |v: &Value| -> Option<V> { Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?]) };
    let features = prefix["features"].as_array().map_or(&[][..], |v| v.as_slice());
    let by_id = |id: i64| features.iter().find(|g| g["id"].as_i64() == Some(id));
    let by_name = |name: &str| features.iter().find(|g| g["name"].as_str() == Some(name));
    let number = |v: &Value| -> Option<f64> {
        let t = v.as_str()?;
        t.parse().ok().or_else(|| prefix["params"].as_array()?.iter()
            .find(|p| p["name"].as_str() == Some(t))?["expr"].as_str()?.parse().ok())
    };
    let mut sweeps: Vec<(i64, String, V, V, V, V, f64, f64)> = vec![];
    let mut caps: Vec<(i64, String, Vec<V>, V, V)> = vec![];
    for f in feats.iter().filter(|f| wanted.contains(&f.fid) && f.kind == "boss") {
        let Some(g) = by_name(&f.name) else { continue };
        if g["type"] != "extrude" || g["operation"] != "join" || !g["thin"].is_null() || g["profiles"]["type"] != "curves" { continue; }
        let e = &g["extent"];
        if e["convention"] != "total_distance" || e["through_all"] == true || !e["to"].is_null() || !e["distance2"].is_null() { continue; }
        let (Some(depth), Some(start)) = (number(&e["distance"]), if e["start_offset"].is_null() { Some(0.0) } else { number(&e["start_offset"]) }) else { continue };
        if depth <= 0.0 { continue; }
        let (lo, hi) = match e["direction"].as_str() {
            Some("positive") => (start, start + depth), Some("negative") => (start - depth, start),
            Some("symmetric") => (start - depth/2.0, start + depth/2.0), _ => continue,
        };
        let Some(sk) = g["sketch"].as_i64().and_then(by_id) else { continue };
        if sk["type"] != "sketch" || sk["plane"]["type"] != "custom" { continue; }
        let p = &sk["plane"]["plane"];
        let (Some(o), Some(x), Some(y)) = (vec3(&p["origin"]), vec3(&p["x_dir"]), vec3(&p["y_dir"])) else { continue };
        let Some(n) = unit(cross(x, y)) else { continue };
        let at = |i: &Value| -> Option<V> {
            let p = &sk["sketch"]["points"].get(i.as_u64()? as usize)?["pos"];
            let (u, v) = (p[0].as_f64()?, p[1].as_f64()?);
            Some([0, 1, 2].map(|k| o[k] + u*x[k] + v*y[k]))
        };
        let selected: HashSet<&str> = g["profiles"]["loops"].as_array().into_iter().flatten()
            .filter_map(Value::as_array).flatten().filter_map(Value::as_str).collect();
        for c in sk["sketch"]["curves"].as_array().into_iter().flatten() {
            if c["type"] != "line" || c["construction"] == true || !c["id"].as_str().is_some_and(|id| selected.contains(id)) { continue; }
            let (Some(a), Some(b), Some(curve), Some(id)) = (at(&c["a"]), at(&c["b"]), c["id"].as_str(), g["id"].as_i64()) else { continue };
            let line = sub(b, a);
            if let Some(sn) = unit(cross(line, n)) { sweeps.push((id, curve.into(), a, line, n, sn, lo, hi)); }
        }
        // A cap can retain an earlier body's name after two joined pads. Only
        // convex straight loops, each beside the others, with no offset have bounded caps here.
        if records.is_empty() || start != 0.0 || !matches!(e["direction"].as_str(), Some("positive" | "negative")) { continue; }
        let polygon = |ids: &Value| -> Option<Vec<V>> {
            let ids = ids.as_array()?;
            if ids.len() < 3 || ids.len() > 1024 { return None; }
            let curves = sk["sketch"]["curves"].as_array()?;
            let mut pairs = Vec::new();
            let mut seen = HashSet::new();
            for id in ids {
                let id = id.as_str()?;
                if !seen.insert(id) { return None; }
                let c = curves.iter().find(|c| c["id"].as_str() == Some(id))?;
                if c["type"] != "line" || c["construction"] == true { return None; }
                pairs.push((c["a"].as_u64()?, c["b"].as_u64()?));
            }
            for first in [pairs[0], (pairs[0].1, pairs[0].0)] {
                let mut chain = vec![first.0, first.1];
                for &(a, b) in &pairs[1..] {
                    let last = *chain.last()?;
                    if last == a { chain.push(b); } else if last == b { chain.push(a); } else { break; }
                }
                if chain.len() != pairs.len()+1 || chain.last() != chain.first() { continue; }
                chain.pop();
                if chain.iter().collect::<HashSet<_>>().len() != chain.len() { continue; }
                let poly: Vec<V> = chain.iter().map(|i| at(&Value::from(*i))).collect::<Option<_>>()?;
                let mut turns = Vec::new();
                for (i, a) in poly.iter().enumerate() {
                    for (j, b) in poly.iter().enumerate() {
                        if j != i && j != (i+1)%poly.len() { turns.push(dot(cross(sub(poly[(i+1)%poly.len()], *a), sub(*b, *a)), n)); }
                    }
                }
                if turns.iter().all(|t| *t > 1e-8) || turns.iter().all(|t| *t < -1e-8) { return Some(poly); }
            }
            None
        };
        let polygons: Vec<Vec<V>> = g["profiles"]["loops"].as_array().filter(|l| l.len() <= 64)
            .and_then(|l| l.iter().map(polygon).collect()).unwrap_or_default();
        let middle = |p: &[V]| [0, 1, 2].map(|k| p.iter().map(|v| v[k]).sum::<f64>() / p.len() as f64);
        // (one within another is a hole's outline)
        let within = |p: V, poly: &[V]| {
            let turns: Vec<f64> = (0..poly.len()).map(|i| dot(cross(sub(poly[(i+1)%poly.len()], poly[i]), sub(p, poly[i])), n)).collect();
            turns.iter().all(|t| *t > 0.0) || turns.iter().all(|t| *t < 0.0)
        };
        if polygons.iter().enumerate().any(|(i, a)| polygons.iter().enumerate().any(|(j, b)| i != j && b.iter().copied().chain([middle(b)]).any(|p| within(p, a)))) { continue; }
        for (poly, id) in polygons.iter().filter_map(|p| Some((p, g["id"].as_i64()?))) {
            for (which, h) in [("start", 0.0), ("top", if e["direction"] == "positive" { depth } else { -depth })] {
                caps.push((id, which.into(), poly.clone(), n, [0, 1, 2].map(|k| o[k] + h*n[k])));
            }
        }
    }
    let mut planes: HashMap<ScFace, (V, V)> = HashMap::new();
    for face in faces {
        let (Some(name), Some(n), Some(p)) = (face["name"].as_str(), vec3(&face["plane_normal"]), vec3(&face["point"])) else { continue };
        if let Some((a, _)) = faces_in(&format!("{name}|{name}"), prefix) {
            if a.0 == "side" || a.0 == "end" { planes.insert(a, (n, p)); }
        }
    }
    let mut edge_records: HashMap<&str, Option<&Value>> = HashMap::new();
    for record in records {
        if let Some(name) = record["name"].as_str() {
            edge_records.entry(name).and_modify(|v| *v = None).or_insert(Some(record));
        }
    }
    let mut out = vec![];
    for ((a, b), mid, name) in sc {
        let Some(m) = vec3(mid) else { continue };
        let aliases = |face: &ScFace| {
            let mut choices = vec![face.clone()];
            if let Some((fnorm, fp)) = planes.get(face) {
                for (id, curve, origin, line, n, sn, lo, hi) in &sweeps {
                    if *id <= face.1 || dot(*fnorm, *sn).abs() < 1.0 - 1e-8 || dot(sub(*fp, *origin), *sn).abs() > 1e-5 { continue; }
                    let w = sub(m, *origin);
                    let along = dot(w, *line) / dot(*line, *line);
                    let height = dot(w, *n);
                    let segment = edge_records.get(name.as_str()).and_then(|r| *r).and_then(straight_edge);
                    let overlaps = if let Some((a, b)) = segment {
                        sweep_overlap(a, b, *origin, *line, *n, *sn, *lo, *hi)
                    } else {
                        (-1e-7..=1.0 + 1e-7).contains(&along) && *lo - 1e-5 <= height && height <= *hi + 1e-5
                    };
                    if overlaps { choices.push(("side", *id, curve.clone())); }
                }
                if let Some((a, b)) = edge_records.get(name.as_str()).and_then(|r| *r).and_then(straight_edge) {
                    for (id, which, poly, n, cp) in &caps {
                        if *id <= face.1 || dot(*fnorm, *n).abs() < 1.0-1e-8 || dot(sub(*fp, *cp), *n).abs() > 1e-5 { continue; }
                        if cap_overlap(a, b, poly, *n, *cp) { choices.push(("end", *id, which.clone())); }
                    }
                }
            }
            choices
        };
        let (aa, bb) = (aliases(a), aliases(b));
        for x in &aa { for y in &bb {
            if x != a || y != b { out.push(((x.clone(), y.clone()), mid.clone(), name.clone())); }
        } }
    }
    out
}

/// The side faces a round names, by the number SolidWorks gives a face: that of the sketch curve it
/// is made from (`Sketch::numbered`).
fn numbered_faces(fillet: &Feature, feats: &[Feature], design_id: &HashMap<u32, Vec<i64>>) -> Amap {
    let mut out = Amap::new();
    for r in fillet.edges.iter().chain(&fillet.edge_ends).flat_map(|e| [e.0, e.1]).filter(|r| r.side) {
        let curve = feats.iter().find(|f| f.fid == r.fid).and_then(|f| f.profile.as_ref())
            .and_then(|p| feats.iter().rev().find(|x| &x.name == p && x.kind == "sketch" && x.sketch.is_some())).and_then(|x| x.sketch.as_ref())
            .and_then(|sk| sk.numbered.get(&(r.v as u32)));
        if let (Some(curve), Some([d])) = (curve, design_id.get(&r.fid).map(Vec::as_slice)) {
            out.insert(r, ("side", *d, curve.clone()));
        }
    }
    out
}

/// Each edge of the round between a mirror's face and a side: the seams where faces of that
/// feature meet their own images on the mirror plane, where there are as many as the round's
/// edges. SolidWorks numbers a mirror's faces apart, so which image it means isn't said.
fn mirror_seams(fillet: &Feature, design_id: &HashMap<u32, Vec<i64>>, features: &[Value], sc: &[ScEdge]) -> Option<Solution> {
    let mirrors: HashSet<i64> = features.iter().filter(|f| f["type"] == "mirror").filter_map(|f| f["id"].as_i64()).collect();
    let mirror_of = |r: &FaceRef| design_id.get(&r.fid)?.iter().copied().find(|d| mirrors.contains(d));
    let mut wanted = HashSet::new();
    for (a, b) in &fillet.edges {
        let (m, side) = match (mirror_of(a), mirror_of(b)) {
            (Some(m), None) => (m, b),
            (None, Some(m)) => (m, a),
            _ => return None,
        };
        wanted.insert((m, *design_id.get(&side.fid)?.first()?));
    }
    let seams: Vec<(Value, String)> = sc.iter().filter(|((a, b), _, _)| {
        wanted.iter().any(|&(m, id)| a.0 == "side" && b.0 == "side" && [(a, b), (b, a)].iter().any(|(x, y)| {
            // a mirrored face is the mirror's own, named for the face it copied
            x.1 == id && y.1 == m && y.2.starts_with(&format!("F{id}:side:{}@", x.2))
        }))
    }).map(|(_, mid, name)| (mid.clone(), name.clone())).collect();
    (!seams.is_empty() && seams.len() == fillet.edges.len()).then(|| (seams, vec![]))
}

/// Marks a rib's flat face among its sides (see `candidates_with`).
const RIB_FLAT: &str = "rib:";

fn candidates_with(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator, known: Option<&[Amap]>, less_one: bool, part: &[PartEdge]) -> Vec<Solution> {
    // (a solid's bends: each SolidWorks edge a SolidCraft edge of its own)
    let distinct = fillet.kind == "sheetconvert";
    let Some((mut every, raw, records)) = body_edges_records(prefix, ev) else { return vec![] };
    // SolidWorks numbers a rib's two flat faces as sides; SolidCraft calls them its start and end
    let ribs: HashSet<i64> = prefix["features"].as_array().into_iter().flatten().filter(|f| f["type"] == "rib").filter_map(|f| f["id"].as_i64()).collect();
    for e in &mut every {
        for face in [&mut e.0 .0, &mut e.0 .1] {
            if face.0 == "end" && ribs.contains(&face.1) {
                *face = ("side", face.1, format!("{RIB_FLAT}{}", face.2));
            }
        }
    }
    if every.is_empty() {
        return vec![];
    }
    let smooth = smooth_pairs(prefix);
    let imports: HashSet<i64> = prefix["features"].as_array().into_iter().flatten().filter(|f| f["type"] == "import").filter_map(|f| f["id"].as_i64()).collect();
    let mut not_seams: Vec<ScEdge> = every
        .iter()
        .filter(|e| {
            let (a, b) = &e.0;
            // (two numbered faces of one plate: a hole's halves, which meet smoothly; two pieces
            // of one curve's face, the same; an imported body's faces are all numbered: two of them
            // are two faces)
            let seam = a.0 == "side" && b.0 == "side" && a.1 == b.1 && ((!imports.contains(&a.1) && a.2.starts_with("face:") && b.2.starts_with("face:")) || a.2 == b.2);
            !seam
        })
        .cloned()
        .collect();
    // the search keeps so many answers: those on edges the part no longer has first
    if !part.is_empty() {
        let there = still_there(part);
        not_seams.sort_by_cached_key(|e| there(&e.1)); // stable
    }
    let sc: Vec<ScEdge> = not_seams.iter().filter(|e| {
        let (a, b) = &e.0;
        !(a.0 == "side" && b.0 == "side" && smooth.contains(&(a.1, key2(&a.2, &b.2))))
    }).cloned().collect();
    let feats_json = prefix["features"].as_array().cloned().unwrap_or_default();
    let by_name: HashMap<&str, &Value> = feats_json.iter().map(|f| (f["name"].as_str().unwrap_or(""), f)).collect();
    // (a feature the design builds as several, `Name (2)` on: a tab with an outline on each of two
    // faces, one tab per outline)
    let design_id: HashMap<u32, Vec<i64>> = feats
        .iter()
        .filter_map(|f| {
            let id = |n: &str| by_name.get(n).map(|g| g["id"].as_i64().unwrap_or(0));
            let first = id(&f.name)?;
            Some((f.fid, std::iter::once(first).chain((2..10).map_while(|k| id(&format!("{} ({k})", f.name)))).collect()))
        })
        .collect();
    let sketches: HashMap<i64, &Value> = feats_json.iter().filter(|f| f["type"] == "sketch").map(|f| (f["id"].as_i64().unwrap_or(0), f)).collect();
    let mut curves: HashMap<i64, Vec<String>> = HashMap::new();
    for f in &feats_json {
        if let Some(sk) = f.get("sketch").and_then(Value::as_i64).and_then(|i| sketches.get(&i)) {
            let ids: Vec<String> = sk["sketch"]["curves"].as_array().map_or(vec![], |cs| {
                cs.iter().filter(|c| !c.get("construction").and_then(Value::as_bool).unwrap_or(false)).map(|c| c["id"].as_str().unwrap_or("").to_string()).collect()
            });
            curves.insert(f["id"].as_i64().unwrap_or(0), ids);
        }
    }
    // a thin extrude's walls are two faces to each of its sketch's curves
    for f in feats_json.iter().filter(|f| !f["thin"].is_null()) {
        let id = f["id"].as_i64().unwrap_or(0);
        for fc in sc.iter().flat_map(|e| [&e.0 .0, &e.0 .1]) {
            let have = curves.entry(id).or_default();
            if fc.1 == id && fc.2.starts_with("wall:") && !have.contains(&fc.2) {
                have.push(fc.2.clone());
            }
        }
    }
    for id in &ribs {
        curves.entry(*id).or_default().extend([format!("{RIB_FLAT}start"), format!("{RIB_FLAT}end")]);
    }
    // a sheet metal plate's numbered faces stand for curves of its sketch too, and an imported
    // body's, and a mirror's or pattern's copies, for the curves they have none of
    for f in feats_json.iter().filter(|f| f["type"].as_str().is_some_and(|t| t.starts_with("sheet_") || matches!(t, "import" | "mirror" | "pattern" | "shell"))) {
        let id = f["id"].as_i64().unwrap_or(0);
        let mut extra: Vec<String> = Vec::new();
        for e in &sc {
            for fc in [&e.0 .0, &e.0 .1] {
                let own = fc.2.starts_with("face:") || (matches!(f["type"].as_str(), Some("sheet_flange" | "sheet_tab")) && fc.0 == "side") || fc.2.starts_with("far:") || fc.2.starts_with("near:") || fc.2.starts_with("inner(") || fc.2.contains('@');
                if fc.1 == id && own && !extra.contains(&fc.2) {
                    extra.push(fc.2.clone());
                }
            }
        }
        curves.entry(id).or_default().extend(extra);
    }
    let blends: HashMap<i64, Vec<String>> = feats_json
        .iter()
        .filter(|f| f["type"] == "fillet" || f["type"] == "chamfer")
        .map(|f| (f["id"].as_i64().unwrap_or(0), f["edge_names"].as_array().map_or(vec![], |a| a.iter().map(|x| x.as_str().unwrap_or("").to_string()).collect())))
        .collect();
    if !less_one {
        let wanted: HashSet<u32> = fillet.edges.iter().flat_map(|e| [e.0, e.1]).map(|r| r.fid).collect();
        let joined = feats.iter().any(|f| wanted.contains(&f.fid) && f.kind == "boss" &&
            by_name.get(f.name.as_str()).is_some_and(|g| g["operation"] == "join"));
        // the side faces by the numbers of their curves' records, where those say; then as earlier
        // rounds left the faces; then without them, as those may have been another set that only
        // looks right; then with the edges the sketch draws smooth too, as a sketch with
        // several outlines can have a pair of curves that is smooth in one place and not in another
        let mut out: Vec<Solution> = Vec::new();
        let numbered = vec![numbered_faces(fillet, feats, &design_id)];
        let agree: Vec<Amap> = known.unwrap_or(&[]).iter().filter(|k| numbered[0].iter().all(|(r, face)| k.get(r).is_none_or(|x| x == face)))
            .map(|k| k.iter().chain(&numbered[0]).map(|(r, face)| (*r, face.clone())).collect()).collect();
        let (said, more) = (!numbered[0].is_empty(), not_seams.len() > sc.len());
        let tries = [
            (said && !agree.is_empty(), Some(agree.as_slice()), &sc), (said, Some(numbered.as_slice()), &sc), (said && more, Some(numbered.as_slice()), &not_seams),
            (true, known, &sc), (known.is_some_and(|k| !k.is_empty()), None, &sc), (more, None, &not_seams),
        ];
        for (_, known, sc) in tries.into_iter().filter(|x| x.0) {
            if !out.is_empty() { break; }
            out = solve_skipping(&fillet.edges, sc, &design_id, &curves, known, &blends, &fillet.edge_ends, &every, 0, distinct, &|| ev.out_of_time());
            let aliases = if joined { merged_face_edges(prefix, feats, sc, &body_faces(prefix, ev), &wanted, &records) } else { vec![] };
            if !aliases.is_empty() {
                let augmented: Vec<ScEdge> = aliases.iter().chain(sc.iter()).cloned().collect();
                let all: Vec<ScEdge> = every.iter().chain(aliases.iter()).cloned().collect();
                let extra = solve_skipping(&fillet.edges, &augmented, &design_id, &curves, known, &blends, &fillet.edge_ends, &all, 0, distinct, &|| ev.out_of_time());
                for s in extra {
                    let names = |x: &Solution| x.0.iter().map(|p| p.1.clone()).collect::<BTreeSet<_>>();
                    if !out.iter().any(|o| names(o) == names(&s)) { out.push(s); }
                }
            }
        }
        let out = prefer_own_faces(out, fillet, &raw, &every);
        let mut out = include_inherited_edges(out, fillet, &design_id, &sc, prefix, ev);
        out.splice(0..0, shell_loops(fillet, feats, &every));
        let mut out = rank_by_edge_ends(out, fillet, &design_id, &every, &records);
        for s in mirror_seams(fillet, &design_id, &feats_json, &sc) {
            out.retain(|o| o.0 != s.0);
            out.insert(0, s);
        }
        return out;
    }
    let mut more: Vec<Solution> = Vec::new();
    for k in 0..fillet.edges.len() {
        let edges: Vec<Edge> = fillet.edges.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, e)| *e).collect();
        let ends: Vec<Edge> = if fillet.edge_ends.len() == fillet.edges.len() {
            fillet.edge_ends.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, e)| *e).collect()
        } else {
            fillet.edge_ends.clone()
        };
        for s in solve_skipping(&edges, &sc, &design_id, &curves, known, &blends, &ends, &every, 0, distinct, &|| ev.out_of_time()) {
            if more.len() < MAX_SOLUTIONS && !more.iter().any(|m| m.0 == s.0) {
                more.push(s);
            }
        }
    }
    // edges SolidWorks still names that a feature before the fillet took off (a fillet made before
    // a cut that was put in ahead of it later): up to half of them left out
    if more.is_empty() && fillet.edges.len() >= 4 {
        for s in solve_skipping(&fillet.edges, &sc, &design_id, &curves, known, &blends, &fillet.edge_ends, &every, fillet.edges.len() / 2, distinct, &|| ev.out_of_time()) {
            if more.len() < MAX_SOLUTIONS && !more.iter().any(|m| m.0 == s.0) {
                more.push(s);
            }
        }
        // then every edge on a face SolidWorks names that was taken off whole left out at once
        let mut sides: Vec<FaceRef> = fillet.edges.iter().flat_map(|e| [e.0, e.1]).filter(|r| r.side).collect();
        sides.sort_by_key(|r| (r.fid, r.v));
        sides.dedup();
        for r in sides {
            let keep: Vec<usize> = (0..fillet.edges.len()).filter(|&j| fillet.edges[j].0 != r && fillet.edges[j].1 != r).collect();
            if keep.len() < 2 || keep.len() + 1 >= fillet.edges.len() {
                continue; // (one edge left out: done above)
            }
            let edges: Vec<Edge> = keep.iter().map(|&j| fillet.edges[j]).collect();
            let ends: Vec<Edge> = if fillet.edge_ends.len() == fillet.edges.len() { keep.iter().map(|&j| fillet.edge_ends[j]).collect() } else { fillet.edge_ends.clone() };
            for s in solve_skipping(&edges, &sc, &design_id, &curves, known, &blends, &ends, &every, 0, distinct, &|| ev.out_of_time()) {
                if more.len() < MAX_SOLUTIONS && !more.iter().any(|m| m.0 == s.0) {
                    more.push(s);
                }
            }
        }
    }
    // (rounds of the same size are one solid to the search: the plate's sides first as its
    // sketch's region numbers them, side n its n-th entity)
    let by_region = plate_sides(feats, &design_id);
    let clashes = |s: &Solution| -> usize {
        s.1.iter().map(|m| m.iter().filter(|(r, fc)| by_region.get(r).is_some_and(|want| want != *fc)).count()).min().unwrap_or(0)
    };
    more.sort_by_key(|s| clashes(s)); // stable
    include_inherited_edges(more, fillet, &design_id, &sc, prefix, ev)
}

/// The edge loops round a shell's inside faces that have as many edges as a fillet or chamfer on
/// the shell's faces names (a tub's floor): SolidWorks can give every inside face one number, so
/// those numbers don't tell its edges apart.
fn shell_loops(fillet: &Feature, feats: &[Feature], every: &[ScEdge]) -> Vec<Solution> {
    let on_shell = |r: &FaceRef| r.side && feats.iter().any(|f| f.fid == r.fid && f.kind == "shell");
    if !fillet.edges.iter().all(|e| on_shell(&e.0) || on_shell(&e.1)) {
        return vec![];
    }
    let inner = |f: &ScFace| f.2.starts_with("inner(");
    let mut loops: IndexMap<&ScFace, Vec<(Value, String)>> = IndexMap::new();
    for ((a, b), mid, name) in every.iter().filter(|e| inner(&e.0 .0) && inner(&e.0 .1)) {
        for face in [a, b] {
            loops.entry(face).or_default().push((mid.clone(), name.clone()));
        }
    }
    loops.into_values().filter(|l| l.len() == fillet.edges.len()).map(|l| (l, vec![])).collect()
}

fn include_inherited_edges(
    mut solutions: Vec<Solution>, fillet: &Feature, ids: &HashMap<u32, Vec<i64>>,
    sc: &[ScEdge], prefix: &Value, ev: &mut dyn Evaluator,
) -> Vec<Solution> {
    let repeated = |s: &Solution| s.0.iter().map(|x| &x.1).collect::<HashSet<_>>().len() < s.0.len();
    if !solutions.iter().any(repeated) { return solutions; }
    let Some(records) = ev.edges(prefix).and_then(|v| v.as_array().cloned()) else { return solutions; };
    let single_ids: HashMap<u32, i64> = ids.iter().filter_map(|(&fid, ids)|
        (ids.len() == 1).then(|| (fid, ids[0]))).collect();
    let extra: Vec<Solution> = solutions.iter()
        .flat_map(|s| inherited_edge_sets(fillet, &single_ids, sc, &records, &s.0))
        .take(8).collect();
    solutions.splice(0..0, extra);
    solutions
}

/// A sheet metal plate's sides (a base flange from a closed outline) as its sketch's region
/// numbers them: side n is the region's n-th entity, where that is a curve of ours.
fn plate_sides(feats: &[Feature], design_id: &HashMap<u32, Vec<i64>>) -> HashMap<FaceRef, ScFace> {
    let mut out = HashMap::new();
    for f in feats.iter().filter(|f| f.kind == "sheetbase" || f.kind == "sheettab") {
        let (Some(&d), Some(sk)) = (design_id.get(&f.fid).and_then(|v| v.first()), f.profile.as_ref().and_then(|p| feats.iter().find(|x| &x.name == p)).and_then(|x| x.sketch.as_ref())) else { continue };
        for (n, ent) in sk.region.iter().enumerate() {
            if let Some(c) = sk.curve_of.get(ent) {
                out.insert(FaceRef { side: true, fid: f.fid, v: n as u32 + 1 }, ("side", d, c.clone()));
            }
        }
    }
    out
}

/// The edges a fillet's own faces in the part's solid round (the nearest edge to each of their
/// axes), or the edges on the lines its face tags give, put first among the solutions found.
fn prefer_own_faces(mut out: Vec<Solution>, fillet: &Feature, raw: &[(Value, String)], every: &[ScEdge]) -> Vec<Solution> {

    let mid_of = |m: &Value| -> [f64; 3] { [0, 1, 2].map(|k| m.get(k).and_then(Value::as_f64).unwrap_or(f64::NAN)) };
    let off_axis = |m: [f64; 3], p: [f64; 3], d: [f64; 3]| -> f64 {
        let w = [m[0] - p[0], m[1] - p[1], m[2] - p[2]];
        let t = w[0] * d[0] + w[1] * d[1] + w[2] * d[2];
        (w[0] * w[0] + w[1] * w[1] + w[2] * w[2] - t * t).max(0.0).sqrt()
    };
    let names = |v: &[(Value, String)]| -> Vec<String> {
        let mut n: Vec<String> = v.iter().map(|x| x.1.clone()).collect();
        n.sort();
        n
    };
    // the edges its own faces in the part's solid round: the nearest edge to each axis, tried first
    if !fillet.round_axes.is_empty() {
        let mut got: Vec<(Value, String)> = Vec::new();
        for (p, d, r) in &fillet.round_axes {
            // (a seam, one face meeting itself, is no edge to round)
            let mut near: Vec<(f64, &Value, &String)> =
                raw.iter().filter(|e| split(&e.1).len() == 2).map(|e| (off_axis(mid_of(&e.0), *p, *d), &e.0, &e.1)).collect();
            // (ties, a hole's two rims both a radius off: the one nearer the face's point along the axis)
            let along = |m: [f64; 3]| ((m[0] - p[0]) * d[0] + (m[1] - p[1]) * d[1] + (m[2] - p[2]) * d[2]).abs();
            let r6 = |x: f64| (x * 1e3).round() / 1e3;
            // a chamfer's cone: the edge it bevels lies at the cone's own radius (see the Python)
            let cham = fillet.kind == "chamfer";
            let score = |o: f64| if cham { (o - r).abs() } else { o };
            near.sort_by(|a, b| {
                (r6(score(a.0)), along(mid_of(a.1))).partial_cmp(&(r6(score(b.0)), along(mid_of(b.1)))).unwrap_or(std::cmp::Ordering::Equal)
            });
            near.retain(|x| if cham { (x.0 - r).abs() <= 0.01 } else { r * 0.999 <= x.0 && x.0 <= 3.0 * r });
            let Some(first) = near.first() else {
                got.clear();
                break;
            };
            let item = (first.1.clone(), first.2.clone());
            if !got.contains(&item) {
                got.push(item);
            }
        }
        if !got.is_empty() {
            let key = names(&got);
            out.retain(|o| names(&o.0) != key);
            out.insert(0, (got, vec![]));
            return out;
        }
    }
    // the edges on the lines the face tags give (the sharp edges it rounds), tried first
    if !fillet.edge_lines.is_empty() && fillet.edge_lines.iter().all(Option::is_some) {
        let lines: Vec<[[f64; 3]; 2]> = fillet.edge_lines.iter().flatten().copied().collect();
        let mut got: Vec<(Value, String)> = Vec::new();
        for [p, d] in &lines {
            for e in every {
                if off_axis(mid_of(&e.1), *p, *d) <= 1e-3 {
                    let item = (e.1.clone(), e.2.clone());
                    if !got.contains(&item) {
                        got.push(item);
                    }
                }
            }
        }
        if !got.is_empty() && lines.iter().all(|[p, d]| got.iter().any(|(m, _)| off_axis(mid_of(m), *p, *d) <= 1e-3)) {
            let key = names(&got);
            out.retain(|o| names(&o.0) != key);
            out.insert(0, (got, vec![]));
        }
    }
    out
}

fn key2(a: &str, b: &str) -> (String, String) {
    if a <= b { (a.into(), b.into()) } else { (b.into(), a.into()) }
}

/// (extrude id, {curve, curve}) for curves of its sketch that meet tangentially.
fn smooth_pairs(design: &Value) -> HashSet<(i64, (String, String))> {
    let mut out = HashSet::new();
    let feats = design["features"].as_array().cloned().unwrap_or_default();
    let sketches: HashMap<i64, &Value> = feats.iter().filter(|f| f["type"] == "sketch").map(|f| (f["id"].as_i64().unwrap_or(0), &f["sketch"])).collect();
    for f in &feats {
        let Some(sk) = f.get("sketch").and_then(Value::as_i64).and_then(|i| sketches.get(&i)) else { continue };
        let pts: Vec<(f64, f64)> = sk["points"].as_array().map_or(vec![], |ps| ps.iter().map(|p| (p["pos"][0].as_f64().unwrap_or(0.0), p["pos"][1].as_f64().unwrap_or(0.0))).collect());
        let mut ends: Vec<((i64, i64), Vec<(String, (f64, f64))>)> = Vec::new();
        for c in sk["curves"].as_array().cloned().unwrap_or_default() {
            let ty = c["type"].as_str().unwrap_or("");
            if c.get("construction").and_then(Value::as_bool).unwrap_or(false) || !(ty == "line" || ty == "arc") {
                continue;
            }
            for k in ["a", "b"] {
                let p = pts[c[k].as_u64().unwrap_or(0) as usize];
                let t = if ty == "line" {
                    let q = pts[c[if k == "a" { "b" } else { "a" }].as_u64().unwrap_or(0) as usize];
                    (q.0 - p.0, q.1 - p.1)
                } else {
                    let o = pts[c["c"].as_u64().unwrap_or(0) as usize];
                    (-(p.1 - o.1), p.0 - o.0)
                };
                let key = ((crate::pyfmt::round(p.0, 6) * 1e6).round() as i64, (crate::pyfmt::round(p.1, 6) * 1e6).round() as i64);
                let id = c["id"].as_str().unwrap_or("").to_string();
                match ends.iter_mut().find(|e| e.0 == key) {
                    Some(e) => e.1.push((id, t)),
                    None => ends.push((key, vec![(id, t)])),
                }
            }
        }
        for (_, here) in &ends {
            for i in 0..here.len() {
                for (c2, t2) in &here[i + 1..] {
                    let (c1, t1) = &here[i];
                    let n = t1.0.hypot(t1.1) * t2.0.hypot(t2.1);
                    if n != 0.0 && (t1.0 * t2.1 - t1.1 * t2.0).abs() <= 1e-6 * n {
                        out.insert((f["id"].as_i64().unwrap_or(0), key2(c1, c2)));
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn edges_a_later_round_names_were_not_rounded() {
        use super::{Edge, FaceRef, Feature};
        let face = |v| FaceRef { side: true, fid: 1, v };
        let edges: Vec<Edge> = vec![(face(1), face(2)), (face(3), face(4))];
        let round = |fid, edges: &[Edge]| {
            let mut f = Feature::new("fillet", "F", 0, "");
            f.fid = fid;
            f.edges = edges.to_vec();
            f.edge_ends = edges.to_vec();
            f
        };
        let feats = [round(5, &edges), round(6, &edges[1..])];
        assert_eq!(super::not_named_later(&feats[0], &feats).expect("fewer").edges, edges[..1]);
        assert!(super::not_named_later(&feats[1], &feats).is_none());
    }

    #[test]
    fn thin_walls_are_sides() {
        let (a, b) = super::faces("F12:wall:l6:left|F12:start").expect("two faces");
        assert_eq!(a, ("side", 12, "wall:l6:left".to_string()));
        assert_eq!(b, ("end", 12, "start".to_string()));
    }

    #[test]
    fn picks_by_names_two_bodies_share_say_their_body() {
        let record = |body, name, x| serde_json::json!({"body": body, "name": name, "mid": [x, 0, 0]});
        let records = [record("A", "a|b", 1), record("B", "a|b", 1), record("B", "a|c", 2)];
        let pick = |name: &str, x| (serde_json::json!([x, 0, 0]), name.to_string());
        let (body, mids) = super::body_of(&[pick("a|b", 1), pick("a|c", 2)], &records).expect("one body");
        assert_eq!((body.as_str(), mids), ("B", vec![serde_json::json!([1, 0, 0]), serde_json::json!([2, 0, 0])]));
        assert!(super::body_of(&[pick("a|c", 2)], &records).is_none());
        let mut d = serde_json::json!({"features": [{"edge_names": ["a|b\u{a7}B"]}]});
        super::name_bodies(&mut d);
        assert_eq!(d["features"][0], serde_json::json!({"edge_names": ["a|b"], "body": "B"}));
    }

    #[test]
    fn a_round_on_a_shells_faces_is_offered_each_inside_loop_of_as_many_edges() {
        let mut shell = crate::features::Feature::new("shell", "Shell1", 0, "");
        shell.fid = 48;
        let face = super::FaceRef { side: true, fid: 48, v: 7 };
        let mut fillet = crate::features::Feature::new("fillet", "Fillet1", 0, "");
        fillet.edges = vec![(face, face); 3];
        // a three sided tub: the floor's three edges, and each wall's two beside its neighbours
        let edge = |a: &str, b: &str| ((("side", 3, format!("inner({a})")), ("side", 3, format!("inner({b})"))), serde_json::json!([0, 0, 0]), format!("{a}|{b}"));
        let every: Vec<_> = [("w1", "floor"), ("w2", "floor"), ("w3", "floor"), ("w1", "w2"), ("w2", "w3")].iter().map(|(a, b)| edge(a, b)).collect();
        let out = super::shell_loops(&fillet, &[shell, fillet.clone()], &every);
        assert_eq!(out.len(), 2); // the floor, and the middle wall's loop
        assert!(out.iter().any(|s| s.0.iter().all(|x| x.1.ends_with("|floor"))));
        assert!(super::shell_loops(&fillet, &[fillet.clone()], &every).is_empty());
    }

    #[test]
    fn a_full_rounds_radius_is_half_the_distance_between_its_edges() {
        let line = |name: &str, y: f64| json!({"name": name, "start": [0.0, y, 20.0], "end": [40.0, y, 20.0], "mid": [20.0, y, 20.0], "length": 40.0});
        let circle = |r: f64, z: f64| json!({"name": "A|B", "start": [r, 0.0, z], "end": [r, 0.0, z], "mid": [-r, 0.0, z], "length": 2.0 * std::f64::consts::PI * r});
        let left = json!({"name": "L", "plane_normal": [0.0, -1.0, 0.0]});
        let flat = [left.clone(), json!({"name": "R", "plane_normal": [0.0, 1.0, 0.0]})];
        let slanted = [left.clone(), json!({"name": "R", "plane_normal": [0.0, 0.8, 0.6]})];
        let (a, b) = (line("L|T", 0.0), line("R|T", 10.0));
        assert_eq!(round_between(&a, &b, &flat), Some(5.0));
        assert_eq!(round_between(&a, &b, &slanted), None);
        assert_eq!(round_between(&a, &b, &[left]), None); // a curved side
        let mut askew = b.clone();
        askew["end"][1] = json!(11.0);
        assert_eq!(round_between(&a, &askew, &flat), None);
        assert_eq!(round_between(&circle(20.0, 0.0), &circle(20.0, 6.0), &[]), Some(3.0)); // a disc's rim
        assert_eq!(round_between(&circle(20.0, 6.0), &circle(12.0, 6.0), &[]), Some(4.0)); // a tube's end
        assert_eq!(round_between(&circle(20.0, 0.0), &circle(12.0, 6.0), &[]), None);
    }

    #[test]
    fn a_start_that_found_nothing_stands_for_those_that_differ_elsewhere() {
        use super::{Amap, FaceRef, ScEdge, ScFace, Solution};
        let side = |fid, v| FaceRef { side: true, fid, v };
        let face = |c: &str| -> ScFace { ("side", 2, c.to_string()) };
        let corners: Vec<ScEdge> = [("l1", "l2"), ("l2", "l3"), ("l3", "l4"), ("l4", "l1")].iter()
            .map(|(a, b)| ((face(a), face(b)), json!([0, 0, 0]), format!("F2:side:{a}|F2:side:{b}"))).collect();
        let curves = [(2, ["l1", "l2", "l3", "l4"].map(String::from).to_vec())].into();
        let solve = |known: &[&Amap]| -> Vec<Solution> {
            let known: Vec<Amap> = known.iter().map(|k| (*k).clone()).collect();
            super::solve(&[(side(50, 7), side(50, 8))], &corners, &[(50, vec![2])].into(), &curves, Some(&known), &Default::default(), &[], &[])
        };
        let with = |binds: &[(FaceRef, ScFace)]| -> Amap { binds.iter().cloned().collect() };
        let elsewhere = (side(60, 1), ("side", 9, "l1".to_string()));
        let apart = with(&[(side(50, 7), face("l1")), (side(50, 8), face("l3"))]); // two faces that don't meet
        let apart_too = with(&[(side(50, 7), face("l1")), (side(50, 8), face("l3")), elsewhere.clone()]);
        assert!(solve(&[&apart, &apart_too]).is_empty());
        // one that differs in a face the edge asks for is searched, and keeps all it had bound
        let good = with(&[(side(50, 7), face("l1")), (side(50, 8), face("l2")), elsewhere]);
        assert_eq!(solve(&[&apart, &apart_too, &good]), solve(&[&good]));
        assert_eq!(solve(&[&good])[0].1, [good.clone()]);
        // so is one where only another entity on one of the edge's faces differs
        let held = with(&[(side(50, 7), face("l1")), (side(50, 9), face("l2")), (side(50, 10), face("l4"))]);
        let free = with(&[(side(50, 7), face("l1")), (side(50, 9), face("l2"))]);
        assert!(solve(&[&held]).is_empty());
        assert_eq!(solve(&[&held, &free]), solve(&[&free]));
        assert!(!solve(&[&free]).is_empty());
    }

    /// A round can name the faces a mirror or pattern copied, each a side of that mirror or pattern.
    #[test]
    fn a_round_on_copied_faces_is_offered_their_edges() {
        use super::FaceRef;
        let pair = |n: &str| super::faces(n).unwrap();
        assert_eq!(pair("F4:start|F8:side:l4#[F2:top]@F9.1#[F4:top]"), (("end", 4, "start".into()), ("side", 9, "F8:side:l4#[F2:top]@1".into())));
        assert_eq!(pair("F8:start@F9.2|F31:point:p1:bore:side:1@F8.1@F9.2~2").1, ("side", 9, "F31:point:p1:bore:side:1@F8.1@2".into()));
        // (a face beside a copied one is its own)
        assert_eq!(pair("F4:start#[F13:side:c2@F15.1]|F4:side:l1").0, ("end", 4, "start".into()));
        let feat = |kind: &str, name: &str, fid| { let mut f = crate::features::Feature::new(kind, name, 0, ""); f.fid = fid; f };
        let mut round = feat("fillet", "Fillet1", 70);
        // (one number for every face copied)
        let (cap, copy, own) = (FaceRef { side: false, fid: 40, v: 1 }, FaceRef { side: true, fid: 50, v: 33333 }, FaceRef { side: true, fid: 45, v: 1 });
        round.edges = vec![(copy, copy), (own, copy), (cap, copy)];
        round.edge_ends = vec![(cap, cap), (cap, cap), (copy, copy)];
        let edge = |name: &str| json!({"name": name, "mid": [0, 0, 0], "start": [0, 0, 0], "end": [0, 0, 1]});
        let mut body = Edges(vec![edge("F4:top|F4:side:l1"), edge("F4:top|F8:side:l1@F9.1"), edge("F4:top|F8:side:l2@F9.1"), edge("F8:side:l1@F9.1|F8:side:l2@F9.1"), edge("F8:side:l1@F9.1|F8:side:l3@F9.1")]);
        let prefix = json!({"features": [{"id": 4, "name": "Boss", "type": "extrude"}, {"id": 8, "name": "Cut", "type": "extrude"}, {"id": 9, "name": "Mirror", "type": "mirror", "features": [8]}]});
        let found = super::candidates(&prefix, &round, &[feat("boss", "Boss", 40), feat("cut", "Cut", 45), feat("mirror", "Mirror", 50)], &mut body, None, &[]);
        let names: BTreeSet<BTreeSet<&str>> = found.iter().map(|s| s.0.iter().map(|e| e.1.as_str()).collect()).collect();
        let with = |rim| BTreeSet::from([rim, "F8:side:l1@F9.1|F8:side:l2@F9.1", "F8:side:l1@F9.1|F8:side:l3@F9.1"]);
        assert_eq!(names, BTreeSet::from([with("F4:top|F8:side:l1@F9.1"), with("F4:top|F8:side:l2@F9.1")]));
    }

    #[test]
    fn a_circles_rim_in_pieces_is_picked_whole() {
        let edge = |n: &str| (json!([0.0, 0.0, 0.0]), n.to_string());
        let all: Vec<_> = ["F2:side:c5|F2:start~1", "F2:side:c5|F2:start~2", "F2:side:l1|F2:start~1", "F2:side:l1|F2:start~2", "F2:side:c6|F2:start~1"]
            .iter().map(|n| edge(n)).collect();
        let got: Vec<String> = super::with_pieces(&[all[1].clone(), all[2].clone()], &all).into_iter().map(|e| e.1).collect();
        // the circle's other half; not a line's other piece, nor another circle's
        assert_eq!(got, ["F2:side:c5|F2:start~2", "F2:side:l1|F2:start~1", "F2:side:c5|F2:start~1"]);
    }

    /// SolidWorks has a rim in two pieces between the same faces where SolidCraft has it whole.
    #[test]
    fn an_edge_in_two_pieces_can_be_one_whole_edge() {
        use super::{FaceRef, ScEdge};
        let (cap, side) = (FaceRef { side: false, fid: 50, v: 1 }, FaceRef { side: true, fid: 50, v: 3 });
        let rim = |n: u8| -> ScEdge { ((("end", 2, "top".into()), ("side", 2, "l1".into())), json!([n, 0, 0]), format!("F2:side:l1|F2:top~{n}")) };
        let curves = [(2, vec!["l1".to_string()])].into();
        let solve = |body: &[ScEdge]| -> Vec<String> {
            let found = super::solve(&[(cap, side), (side, cap)], body, &[(50, vec![2])].into(), &curves, None, &Default::default(), &[], &[]);
            found[0].0.iter().map(|e| e.1.clone()).collect()
        };
        assert_eq!(solve(&[rim(1)]), ["F2:side:l1|F2:top~1", "F2:side:l1|F2:top~1"]);
        assert_eq!(solve(&[rim(1), rim(2)]), ["F2:side:l1|F2:top~1", "F2:side:l1|F2:top~2"]); // both where there are two
    }

    /// What earlier rounds took the faces for, and what the sketch draws smooth, are given up where
    /// they leave no edge for this one.
    #[test]
    fn a_round_is_searched_again_without_the_earlier_faces() {
        use super::{Amap, FaceRef};
        let feat = |kind: &str, name: &str, fid| { let mut f = crate::features::Feature::new(kind, name, 0, ""); f.fid = fid; f };
        let side = |v| FaceRef { side: true, fid: 40, v };
        let mut round = feat("fillet", "Fillet1", 70);
        round.edges = vec![(side(0), side(1))];
        let names = ["F4:side:l1|F4:side:l2", "F4:side:l2|F4:side:l3"];
        // points along one line are smooth where the lines meet
        let found = |points: [[f64; 2]; 4], known: Option<&[Amap]>| -> BTreeSet<String> {
            let mut body = Edges(names.iter().map(|n| json!({"name": n, "mid": [0, 0, 0], "start": [0, 0, 0], "end": [0, 0, 1]})).collect());
            let prefix = json!({"features": [{"id": 3, "type": "sketch", "name": "S", "sketch": {"points": points.map(|p| json!({"pos": p})),
                "curves": [{"id": "l1", "type": "line", "a": 0, "b": 1}, {"id": "l2", "type": "line", "a": 1, "b": 2}, {"id": "l3", "type": "line", "a": 2, "b": 3}]}},
                {"id": 4, "name": "Boss", "type": "extrude", "sketch": 3}]});
            super::candidates(&prefix, &round, &[feat("boss", "Boss", 40)], &mut body, known, &[]).into_iter().flat_map(|s| s.0).map(|e| e.1).collect()
        };
        let (bent, straight) = ([[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [2.0, 1.0]], [[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [3.0, 0.0]]);
        let wrong: Amap = [(side(0), ("side", 4, "l1".to_string())), (side(1), ("side", 4, "l3".to_string()))].into();
        assert_eq!(found(bent, None), BTreeSet::from([names[1].to_string()]));
        assert_eq!(found(bent, Some(&[wrong])), BTreeSet::from([names[1].to_string()]));
        assert_eq!(found(straight, None), names.map(String::from).into());
    }

    /// A plate's outline, its slots and its holes, all rounded at once: the holes are found among the
    /// closed curves and the slots among the outlines of four, not tried on the plate's outline first.
    #[test]
    fn a_plates_holes_and_slots_are_matched_with_their_like() {
        use super::{Edge, FaceRef, ScEdge, ScFace};
        let (cap, side) = (|v| FaceRef { side: false, fid: 50, v }, |v| FaceRef { side: true, fid: 50, v });
        let loops: [&[u32]; 6] = [&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], &[11, 12, 13, 14], &[15, 16, 17, 18], &[19], &[20], &[21]];
        let (mut asked, mut ends, mut body): (Vec<Edge>, Vec<Edge>, Vec<ScEdge>) = (vec![], vec![], vec![]);
        for (v, name) in [(0, "top"), (1, "bottom")] {
            // (the holes come first in SolidWorks' list, and last in the body's)
            for l in loops.iter().rev() {
                for (i, s) in l.iter().enumerate() {
                    asked.push((cap(v), side(*s)));
                    ends.push((side(l[(i + l.len() - 1) % l.len()]), side(l[(i + 1) % l.len()])));
                }
            }
            let end: ScFace = ("end", 2, name.to_string());
            for s in 1..22 { body.push(((end.clone(), ("side", 2, format!("l{s}"))), json!([0, 0, 0]), format!("F2:{name}|F2:side:l{s}"))); }
        }
        let mut all = body.clone();
        for l in loops.iter().filter(|l| l.len() > 1) {
            for (i, s) in l.iter().enumerate() {
                let n = l[(i + 1) % l.len()];
                all.push(((("side", 2, format!("l{s}")), ("side", 2, format!("l{n}"))), json!([0, 0, 0]), format!("F2:side:l{s}|F2:side:l{n}")));
            }
        }
        let curves = [(2, (1..22).map(|k| format!("l{k}")).collect())].into();
        // (the clock is asked every so many steps: this one gives it no more than a few looks)
        let n = std::cell::Cell::new(0);
        let late = || { n.set(n.get() + 1); n.get() > 40 };
        let found = super::solve_skipping(&asked, &body, &[(50, vec![2])].into(), &curves, None, &Default::default(), &ends, &all, 0, false, &late);
        assert_eq!(found.first().map(|s| s.0.len()), Some(42));
    }

    /// A search over many edges stops as soon as the clock says the time is up.
    #[test]
    fn the_edge_search_stops_when_the_time_is_up() {
        use super::{FaceRef, ScEdge, ScFace};
        let face = |k: usize| -> ScFace { ("side", 2, format!("l{k}")) };
        // nine faces that all meet, and twelve entities that need a face each
        let edges: Vec<ScEdge> = (1..10).flat_map(|a| (a + 1..10).map(move |b| (a, b)))
            .map(|(a, b)| ((face(a), face(b)), json!([0, 0, 0]), format!("F2:side:l{a}|F2:side:l{b}"))).collect();
        let curves = [(2, (1..10).map(|k| format!("l{k}")).collect())].into();
        let side = |v| FaceRef { side: true, fid: 50, v };
        let asked: Vec<_> = (0..12).map(|v| (side(v), side(v + 1))).collect();
        let looks = |after: usize| {
            let n = std::cell::Cell::new(0);
            let late = || { n.set(n.get() + 1); n.get() > after };
            let found = super::solve_skipping(&asked, &edges, &[(50, vec![2])].into(), &curves, None, &Default::default(), &[], &[], 0, false, &late);
            assert!(found.is_empty());
            n.get()
        };
        assert_eq!(looks(0), 1);
        assert_eq!(looks(5), 6); // it doesn't go on after the clock said so
        // nor start where more edges can be none of the body's than may be left out
        let with_one_unbuilt = [&asked[..1], &[(FaceRef { side: true, fid: 99, v: 1 }, side(0))]].concat();
        let looked = |max_skip: usize| {
            let n = std::cell::Cell::new(0);
            let late = || { n.set(n.get() + 1); false };
            let found = super::solve_skipping(&with_one_unbuilt, &edges, &[(50, vec![2])].into(), &curves, None, &Default::default(), &[], &[], max_skip, false, &late);
            (n.get(), found.is_empty())
        };
        assert_eq!(looked(0), (1, true));
        assert!(!looked(1).1);
        // the evaluator's clock is the one it asks
        struct Late;
        impl crate::verify::Evaluator for Late {
            fn evaluate(&mut self, _: &serde_json::Value) -> Option<crate::verify::Eval> { None }
            fn edges(&mut self, _: &serde_json::Value) -> Option<serde_json::Value> {
                Some(json!([{"name": "F1:face:0|F1:face:1", "mid": [0, 0, 0], "start": [0, 0, 0], "end": [0, 1, 0]}]))
            }
            fn faces(&mut self, _: &serde_json::Value) -> Option<serde_json::Value> { None }
            fn difference_volume(&mut self, _: &serde_json::Value, _: &serde_json::Value) -> Option<f64> { None }
            fn now(&self) -> f64 { 0.0 }
            fn out_of_time(&self) -> bool { true }
        }
        let mut body = crate::features::Feature::new("import", "Body", 0, "");
        body.fid = 24;
        let mut chamfer = crate::features::Feature::new("chamfer", "Chamfer", 0, "");
        chamfer.edges = vec![(FaceRef { side: true, fid: 24, v: 1 }, FaceRef { side: true, fid: 24, v: 0 })];
        let prefix = json!({"features": [{"id": 1, "name": "Body", "type": "import"}]});
        assert!(super::candidates(&prefix, &chamfer, &[body], &mut Late, None, &[]).is_empty());
    }

    struct Edges(Vec<serde_json::Value>);
    impl crate::verify::Evaluator for Edges {
        fn evaluate(&mut self, _: &serde_json::Value) -> Option<crate::verify::Eval> { None }
        fn edges(&mut self, _: &serde_json::Value) -> Option<serde_json::Value> { Some(json!(self.0)) }
        fn faces(&mut self, _: &serde_json::Value) -> Option<serde_json::Value> { None }
        fn difference_volume(&mut self, _: &serde_json::Value, _: &serde_json::Value) -> Option<f64> { None }
        fn now(&self) -> f64 { 0.0 }
    }

    /// Seven like holes: their rims on the wrong end alone are more answers than are kept.
    #[test]
    fn the_search_starts_from_edges_the_part_no_longer_has() {
        use crate::features::{FaceRef, Feature};
        let mut ev = Edges([("start", 0.0), ("top", 5.0)].iter().flat_map(|(end, z)| (1..8).map(move |k|
            json!({"name": format!("F2:side:c{k}|F2:{end}"), "mid": [10.0 * k as f64 + 1.0, 0.0, z]}))).collect());
        let curves: Vec<_> = (1..8).map(|k| json!({"id": format!("c{k}"), "type": "circle", "center": 0})).collect();
        let prefix = json!({"features": [{"id": 1, "name": "Sketch", "type": "sketch", "sketch": {"points": [], "curves": curves}},
            {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new_body"}]});
        let mut boss = Feature::new("boss", "Boss", 0, "");
        boss.fid = 40;
        let mut round = Feature::new("fillet", "Round", 0, "");
        round.edges = (1..4).map(|v| (FaceRef { side: true, fid: 40, v }, FaceRef { side: false, fid: 40, v: 1 })).collect();
        let part: Vec<PartEdge> = (1..8).map(|k| 10.0 * k as f64).map(|x| ([x, 1.0, 0.0], [x, 1.0, 0.0], [x, -1.0, 0.0])).collect();
        let mut on = |part: &[PartEdge], end: &str| {
            let found = super::candidates(&prefix, &round, &[boss.clone()], &mut ev, None, part);
            found[0].0.len() == 3 && found[0].0.iter().all(|e| e.1.ends_with(end))
        };
        assert!(on(&[], ":start") && on(&part, ":top"));
    }

    /// The four corners of a square are alike; the numbers of the lines' records say which one.
    #[test]
    fn a_side_face_is_the_curve_with_its_number() {
        use crate::features::{FaceRef, Feature, Sketch};
        let mut ev = Edges((1..5).map(|k| json!({"name": format!("F2:side:l{k}|F2:side:l{}", k % 4 + 1), "mid": [k as f64, 0.0, 5.0]})).collect());
        let curves: Vec<_> = (1..5).map(|k| json!({"id": format!("l{k}"), "type": "line", "a": k - 1, "b": k % 4})).collect();
        let points: Vec<_> = [[0, 0], [9, 0], [9, 9], [0, 9]].iter().map(|p| json!({"id": "p", "pos": p})).collect();
        let prefix = json!({"features": [{"id": 1, "name": "Sketch", "type": "sketch", "sketch": {"points": points, "curves": curves}},
            {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new_body"}]});
        let mut boss = Feature::new("boss", "Boss", 0, "");
        (boss.fid, boss.profile) = (40, Some("Sketch".into()));
        let mut round = Feature::new("fillet", "Round", 0, "");
        round.edges = vec![(FaceRef { side: true, fid: 40, v: 17 }, FaceRef { side: true, fid: 40, v: 4 })];
        let mut corners = |numbered: &[(u32, &str)]| -> Vec<String> {
            let mut sketch = Feature::new("sketch", "Sketch", 0, "");
            let mut sk = Sketch::new("Sketch", 0);
            sk.numbered = numbered.iter().map(|(n, c)| (*n, c.to_string())).collect();
            sketch.sketch = Some(sk);
            super::candidates(&prefix, &round, &[sketch, boss.clone()], &mut ev, None, &[]).into_iter().map(|s| s.0[0].1.clone()).collect()
        };
        assert_eq!(corners(&[]).len(), 4);
        assert_eq!(corners(&[(17, "l3"), (4, "l2")]), ["F2:side:l2|F2:side:l3"]);
        assert_eq!(corners(&[(17, "l3"), (4, "l1")]).len(), 4); // (they do not meet: every corner again)
    }

    /// A round or chamfer can name two faces of an imported body, which come from no sketch curve.
    /// Two numbered faces of a built body are still a seam.
    #[test]
    fn an_edge_between_two_imported_faces_is_offered() {
        use crate::features::{FaceRef, Feature};
        let side = |fid, v| FaceRef { side: true, fid, v };
        let feature = |kind: &str, name: &str, fid| { let mut f = Feature::new(kind, name, 0, ""); f.fid = fid; f };
        let feats = [feature("import", "Body", 24), feature("cut", "Cut", 31)];
        let imported = (side(24, 1), side(24, 0));
        let cut = (FaceRef { side: false, fid: 31, v: 1 }, side(31, 2));
        let names = ["F1:face:0|F1:face:1", "F1:face:1|F1:face:2~1", "F1:face:2|F1:face:2", "F3:side:c1|F3:top"];
        let offered = |kind: &str, edges: Vec<(FaceRef, FaceRef)>| -> Vec<Vec<String>> {
            let prefix = json!({"features": [{"id": 1, "name": "Body", "type": kind},
                {"id": 2, "name": "Sketch", "type": "sketch", "sketch": {"points": [], "curves": [{"id": "c1", "type": "circle", "center": 0}]}},
                {"id": 3, "name": "Cut", "type": "extrude", "sketch": 2}]});
            let mut chamfer = feature("chamfer", "Chamfer", 34);
            chamfer.edges = edges;
            let mut ev = Edges(names.iter().enumerate().map(|(k, n)| json!({"name": n, "mid": [k, 0, 0], "start": [k, 0, 0], "end": [k, 1, 0]})).collect());
            super::candidates(&prefix, &chamfer, &feats, &mut ev, None, &[]).iter().map(|s| s.0.iter().map(|e| e.1.clone()).collect()).collect()
        };
        assert_eq!(offered("import", vec![cut, imported]), [["F3:side:c1|F3:top", "F1:face:0|F1:face:1"], ["F3:side:c1|F3:top", "F1:face:1|F1:face:2~1"]]);
        assert!(offered("sheet_plate", vec![imported]).is_empty());
        assert!(offered("extrude", vec![imported]).is_empty());
    }

    #[test]
    fn split_edges_and_cut_up_rounds_keep_their_faces() {
        use super::faces_in;
        let design = json!({"features": [{"id": 2, "type": "extrude"}, {"id": 9, "type": "extrude"}]});
        let faces = |name: &str| faces_in(name, &design);
        let pair = Some((("side", 9, "l5".to_string()), ("end", 9, "top".to_string())));
        assert_eq!(faces("F9:side:l5|F9:top~1"), pair);
        assert_eq!(faces("F9:side:l5|F9:top~12"), pair);
        assert_eq!(faces("F9:side:l5#[F15:side:l2,F51:blend(F2:top#[F2:side:l1]|F9:side:l5)]|F9:top"), pair);
        assert_eq!(faces("F54:blend(F17:side:l7|F17:side:l8)#[F17:side:l7,F17:side:l8,F9:top]|F9:top"),
            Some((("blend", 54, "F17:side:l7|F17:side:l8".to_string()), ("end", 9, "top".to_string()))));
        assert_eq!(faces("F53:blend(F11:side:l2|F9:top~2)#[F53:blend(F11:side:l1|F11:side:l2),F2:top]|F9:side:l1"),
            Some((("blend", 53, "F11:side:l2|F9:top~2".to_string()), ("side", 9, "l1".to_string()))));
    }

    #[test]
    fn mapped_endpoint_faces_distinguish_sides_of_the_same_feature() {
        use super::{rank_by_edge_ends, Amap, ScEdge, Solution};
        use crate::features::{FaceRef, Feature};
        let side = |fid, v| FaceRef { side: true, fid, v };
        let end = |fid, v| FaceRef { side: false, fid, v };
        let mut f = Feature::new("fillet", "Round", 0, "");
        f.edges = vec![(side(10, 1), end(10, 1))];
        f.edge_ends = vec![(side(20, 1), side(30, 1))];
        let base = (("side", 2, "l1".into()), ("end", 2, "top".into()));
        let side1 = (("side", 4, "l1".into()), ("end", 2, "top".into()));
        let side2 = (("side", 4, "l2".into()), ("end", 2, "top".into()));
        let side3 = (("side", 6, "l1".into()), ("end", 2, "top".into()));
        let edges: Vec<ScEdge> = vec![
            (base.clone(), json!([5,0,0]), "other".into()),
            (base, json!([25,0,0]), "matching".into()),
            (side2, json!([0,1,0]), "other_start".into()),
            (side3.clone(), json!([10,1,0]), "other_end".into()),
            (side1, json!([20,1,0]), "matching_end".into()),
            (side3, json!([30,1,0]), "matching_start".into()),
        ];
        let records = vec![
            json!({"name":"other","start":[0,0,0],"end":[10,0,0]}),
            json!({"name":"matching","start":[30,0,0],"end":[20,0,0]}),
            json!({"name":"other_start","start":[0,0,0],"end":[0,2,0]}),
            json!({"name":"other_end","start":[10,0,0],"end":[10,2,0]}),
            json!({"name":"matching_end","start":[20,0,0],"end":[20,2,0]}),
            json!({"name":"matching_start","start":[30,0,0],"end":[30,2,0]}),
        ];
        let map = Amap::from([(side(20, 1), ("side", 4, "l1".into())),
                              (side(30, 1), ("side", 6, "l1".into()))]);
        let sols: Vec<Solution> = ["other", "matching"].into_iter()
            .map(|n| (vec![(json!([0,0,0]), n.to_string())], vec![map.clone()])).collect();
        let ranked = rank_by_edge_ends(sols, &f, &HashMap::from([(10, vec![2]), (20, vec![4]), (30, vec![6])]), &edges, &records);
        assert_eq!(ranked.iter().map(|s| s.0[0].1.as_str()).collect::<Vec<_>>(), ["matching", "other"]);
    }

    #[test]
    fn endpoint_faces_rank_split_edges_without_removing_alternatives() {
        use super::{rank_by_edge_ends, ScEdge, Solution};
        use crate::features::{FaceRef, Feature};
        let side = |fid, v| FaceRef { side: true, fid, v };
        let end = |fid, v| FaceRef { side: false, fid, v };
        let mut f = Feature::new("fillet", "Round", 0, "");
        f.edges = vec![(side(10, 1), end(10, 1))];
        f.edge_ends = vec![(side(20, 1), side(30, 1))];
        let base = (("side", 2, "l1".into()), ("end", 2, "top".into()));
        let cut1 = (("side", 4, "l1".into()), ("end", 2, "top".into()));
        let cut2 = (("side", 6, "l1".into()), ("end", 2, "top".into()));
        let edges: Vec<ScEdge> = vec![
            (base.clone(), json!([5,0,10]), "left".into()),
            (base.clone(), json!([20,0,10]), "middle".into()),
            (base, json!([35,0,10]), "right".into()),
            (cut1.clone(), json!([10,1,10]), "cut1a".into()),
            (cut1, json!([15,1,10]), "cut1b".into()),
            (cut2.clone(), json!([25,1,10]), "cut2a".into()),
            (cut2, json!([30,1,10]), "cut2b".into()),
        ];
        let records = vec![
            json!({"name":"left","start":[0,0,10],"end":[10,0,10]}),
            json!({"name":"middle","start":[25,0,10],"end":[15,0,10]}),
            json!({"name":"right","start":[30,0,10],"end":[40,0,10]}),
            json!({"name":"cut1a","start":[10,0,10],"end":[10,2,10]}),
            json!({"name":"cut1b","start":[15,0,10],"end":[15,2,10]}),
            json!({"name":"cut2a","start":[25,0,10],"end":[25,2,10]}),
            json!({"name":"cut2b","start":[30,0,10],"end":[30,2,10]}),
        ];
        let sols: Vec<Solution> = ["left", "right", "middle"].into_iter()
            .map(|n| (vec![(json!([0,0,0]), n.to_string())], vec![])).collect();
        let ranked = rank_by_edge_ends(sols, &f, &HashMap::from([(10, vec![2]), (20, vec![4]), (30, vec![6])]), &edges, &records);
        assert_eq!(ranked.iter().map(|s| s.0[0].1.as_str()).collect::<Vec<_>>(), ["middle", "left", "right"]);

        // A collapsed selection can satisfy more endpoint hints by reusing the
        // same edge. The distinct selection must still be tried first.
        f.edges.push((side(10, 2), end(10, 1)));
        f.edge_ends.push((side(20, 1), side(30, 1)));
        let collapsed = (vec![(json!([0,0,0]), "middle".into()), (json!([0,0,0]), "middle".into())], vec![]);
        let distinct = (vec![(json!([0,0,0]), "left".into()), (json!([0,0,0]), "middle".into())], vec![]);
        let ranked = rank_by_edge_ends(vec![collapsed, distinct], &f,
            &HashMap::from([(10, vec![2]), (20, vec![4]), (30, vec![6])]), &edges, &records);
        assert_eq!(ranked[0].0[0].1, "left");
        assert_eq!(ranked[1].0[0].1, "middle");
    }

    #[test]
    fn merged_side_overlap_is_bounded_and_has_positive_length() {
        let (origin, line, normal, side) = ([30., 0., 0.], [10., 0., 0.], [0., 0., 1.], [0., 1., 0.]);
        let overlaps = |a, b| super::sweep_overlap(a, b, origin, line, normal, side, 0., 10.);
        assert!(overlaps([0., 0., 10.], [40., 0., 10.]));
        assert!(overlaps([40., 0., 10.], [0., 0., 10.]));
        assert!(!overlaps([0., 0., 10.], [30., 0., 10.]));
        assert!(!overlaps([0., 1., 10.], [40., 1., 10.]));
        assert!(!overlaps([30., 0., 11.], [40., 0., 11.]));
        assert!(overlaps([35., 0., -5.], [35., 0., 15.]));
        let edge = serde_json::json!({"start":[0,0,10],"end":[40,0,10],"mid":[20,0,10],"length":40});
        assert!(super::straight_edge(&edge).is_some());
        let curved = serde_json::json!({"start":[0,0,10],"end":[40,0,10],"mid":[20,0,10],"length":41});
        assert!(super::straight_edge(&curved).is_none());
    }

    #[test]
    fn merged_cap_overlap_clips_to_convex_polygon() {
        let poly = [[30., 0., 10.], [40., 0., 10.], [40., 10., 10.], [30., 10., 10.]];
        let overlaps = |a, b| super::cap_overlap(a, b, &poly, [0., 0., 1.], [30., 0., 10.]);
        assert!(overlaps([0., 0., 10.], [40., 0., 10.]));
        assert!(overlaps([40., 0., 10.], [0., 0., 10.]));
        assert!(!overlaps([0., 0., 10.], [30., 0., 10.]));
        assert!(!overlaps([0., 11., 10.], [40., 11., 10.]));
        assert!(!overlaps([30., 0., 11.], [40., 0., 11.]));
        assert!(overlaps([35., -5., 10.], [35., 15., 10.]));
    }

    #[test]
    fn merged_edge_can_reach_a_later_pad_without_its_midpoint_in_that_pad() {
        let design = json!({"features": [
            {"id":2,"name":"First","type":"extrude"},
            {"id":3,"name":"Profile","type":"sketch",
             "plane":{"type":"custom","plane":{"origin":[30,0,0],"x_dir":[1,0,0],"y_dir":[0,1,0]}},
             "sketch":{"points":[{"pos":[0,0]},{"pos":[10,0]},{"pos":[10,10]},{"pos":[0,10]}],
             "curves":[{"id":"l1","type":"line","a":0,"b":1},{"id":"l2","type":"line","a":1,"b":2},
                       {"id":"l3","type":"line","a":2,"b":3},{"id":"l4","type":"line","a":3,"b":0}]}},
            {"id":4,"name":"Pad","type":"extrude","operation":"join","sketch":3,
             "profiles":{"type":"curves","loops":[["l1","l2","l3","l4"]]},
             "extent":{"convention":"total_distance","direction":"positive","distance":"10"}}]});
        let mut f = Feature::new("boss", "Pad", 0, ""); f.fid = 40;
        let sc: Vec<ScEdge> = vec![((("side", 2, "l1".into()), ("end", 2, "top".into())),
                                   json!([20,0,10]), "edge".into())];
        let faces = vec![json!({"name":"F2:side:l1","plane_normal":[0,-1,0],"point":[5,0,5]}),
                         json!({"name":"F2:top","plane_normal":[0,0,1],"point":[5,5,10]})];
        let records = vec![json!({"name":"edge","start":[0,0,10],"end":[40,0,10],"mid":[20,0,10],"length":40})];
        let aliases = merged_face_edges(&design, &[f], &sc, &faces, &HashSet::from([40]), &records);
        assert!(aliases.iter().any(|e| e.0 == (("side", 4, "l1".into()), ("end", 4, "top".into()))));
    }

    #[test]
    fn extrude_top_is_an_end_face() {
        // an extrude's top face is an end face, an edge flange's sheet face too (its start or end)
        let d = serde_json::json!({"features": [{"id": 2, "type": "extrude"}, {"id": 11, "type": "sheet_flange"}]});
        let (a, b) = super::faces_in("F2:side:l9|F2:top", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 2, "l9"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("end", 2, "top"));
        let (_a, b) = super::faces_in("F2:side:l9|F11:top", &d).unwrap();
        assert_eq!((b.0, b.1, b.2.as_str()), ("end", 11, "top"));
        // an edge flange's far face and its ends are sides, its sheet faces ends, one for all panels
        let d = serde_json::json!({"features": [{"id": 3, "type": "sheet_base"}, {"id": 10, "type": "sheet_flange"}, {"id": 15, "type": "sheet_flange"}]});
        let (a, b) = super::faces_in("F10:far:F5:end0:F4:side:l2|F10:top:F5:end0:F4:side:l2", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 10, "far"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("end", 10, "top"));
        let (a, _b) = super::faces_in("F15:end1|F15:far", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 15, "end1"));
        // a base plate's faces keep their own names
        let (a, b) = super::faces_in("F3:top|F3:far", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 3, "top:"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("side", 3, "far:"));
    }

    #[test]
    fn a_tab_past_a_flange_end_has_its_own_sides() {
        // the tab's face past the end, and the flange's end it carries on: two sides of the tab
        let d = serde_json::json!({"features": [{"id": 10, "type": "sheet_flange"}, {"id": 20, "type": "sheet_tab"}]});
        let (a, b) = super::faces_in("F10:end1:F5:end0:F4:side:l2#[F20:past1:F10:bend.end1:F5:end0:F4:side:l2]|F20:past1:F10:bend.end1:F5:end0:F4:side:l2", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 20, "end1"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("side", 20, "past1"));
    }

    #[test]
    fn a_chamfer_face_is_its_chamfers() {
        // named after its edge's two faces, the one it was cut from first
        let d = serde_json::json!({"features": [{"id": 5, "type": "sheet_flange"},
            {"id": 25, "type": "chamfer", "edge_names": ["F5:end1:F4:side:l2|F5:far:F4:side:l2"]}]});
        let (a, b) = super::faces_in("F5:end1:F4:side:l2#[F5:far:F4:side:l2]|F5:far:F4:side:l2", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("blend", 25, "F5:end1:F4:side:l2|F5:far:F4:side:l2"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("side", 5, "far"));
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn grouped_fallback_follows_original_choices_and_is_bounded() {
        let choice = |name: String| (vec![(json!([0]), name)], Vec::<Amap>::new());
        let mut original: Vec<Solution> = (0..10).map(|n| choice(format!("original-{n}"))).collect();
        let alternatives = std::iter::once(choice("original-0".into()))
            .chain((0..15).map(|n| choice(format!("grouped-{n}")))).collect();
        append_alternatives(&mut original, alternatives);
        assert_eq!(original.len(), 20);
        assert_eq!(original[9].0[0].1, "original-9");
        assert_eq!(original[10].0[0].1, "grouped-0");
        assert_eq!(original[19].0[0].1, "grouped-9");
        let mut f = Feature::new("fillet", "Round", 0, "");
        assert_eq!(choice_limit(&f), 10);
        f.edge_alternatives.push((vec![], vec![]));
        assert_eq!(choice_limit(&f), 20);
    }

    #[test]
    fn a_reading_names_an_edge_twice_only_with_the_same_ends() {
        let face = |side, v| FaceRef { side, fid: 5, v };
        let (a, c, top, bottom) = (face(true, 1), face(true, 2), face(false, 1), face(false, 0));
        let mut f = Feature::new("fillet", "Round", 0, "");
        f.edges = vec![(a, c), (a, top), (c, a)];
        f.edge_ends = vec![(top, bottom), (c, c), (bottom, top)];
        assert!(repeats_an_edge(&f));
        f.edge_ends[2] = (bottom, bottom); // another edge between the same faces
        assert!(!repeats_an_edge(&f));
    }

    /// An edge the finished part still has was not the one rounded.
    #[test]
    fn edge_sets_the_part_no_longer_has_come_first() {
        let set = |v: &[(f64, &str)]| -> Solution { (v.iter().map(|(x, n)| (json!([x, 0.0, 5.0]), n.to_string())).collect(), vec![]) };
        let names = |v: &[Solution]| v.iter().map(|s| s.0[0].1.clone()).collect::<Vec<_>>();
        let all = vec![set(&[(1.0, "both"), (2.0, "x")]), set(&[(3.0, "short")]), set(&[(2.0, "one"), (4.0, "x")]), set(&[(3.0, "none"), (4.0, "x")])];
        let mut got = all.clone();
        let edge = |m: [f64; 3]| ([m[0], 9.0, m[2]], [m[0], -9.0, m[2]], m);
        rounded_first(&mut got, &[edge([1.0, 0.0, 5.0]), edge([2.0004, 0.0, 5.0]), edge([3.0, 0.0, 9.0])]);
        assert_eq!(names(&got), ["none", "short", "one", "both"]);
        let mut unchanged = all.clone();
        rounded_first(&mut unchanged, &[]);
        assert_eq!(names(&unchanged), names(&all));
        // a whole circle, started a quarter turn from where the design's is
        let mut pair = vec![set(&[(1.0, "there")]), set(&[(4.0, "gone")])];
        let start = [0.0, 1.0, 5.0];
        rounded_first(&mut pair, &[(start, start, [0.0, -1.0, 5.0])]);
        assert_eq!(names(&pair), ["gone", "there"]);
        // one of two sets names an edge three times
        let mut pair = vec![set(&[(1.0, "there"), (3.0, "x"), (3.0, "x"), (3.0, "x")]), set(&[(3.0, "x")])];
        rounded_first(&mut pair, &[edge([1.0, 0.0, 5.0]), edge([7.0, 0.0, 5.0])]);
        assert_eq!(names(&pair), ["there", "x"]); // (one there, one short: as they came)
        pair.reverse();
        rounded_first(&mut pair, &[edge([1.0, 0.0, 5.0]), edge([7.0, 0.0, 5.0])]);
        assert_eq!(names(&pair), ["x", "there"]);
        // a straight edge, shortened by a round at one end
        let mut pair = vec![set(&[(1.0, "there")]), set(&[(4.0, "gone")])];
        rounded_first(&mut pair, &[([-2.0, 0.0, 5.0], [3.0, 0.0, 5.0], [0.5, 0.0, 5.0])]);
        assert_eq!(names(&pair), ["gone", "there"]);
    }

    #[test]
    fn merged_cap_requires_a_bounded_convex_loop_and_overlapping_edge() {
        let mut design = json!({"features": [
            {"id":2,"name":"First","type":"extrude"},
            {"id":3,"name":"Profile","type":"sketch","plane":{"type":"custom","plane":{"origin":[10,0,0],"x_dir":[1,0,0],"y_dir":[0,1,0]}},
             "sketch":{"points":[{"pos":[0,0]},{"pos":[10,0]},{"pos":[10,10]},{"pos":[0,10]}],
             "curves":[{"id":"l1","type":"line","a":0,"b":1},{"id":"l2","type":"line","a":1,"b":2},
                       {"id":"l3","type":"line","a":2,"b":3},{"id":"l4","type":"line","a":3,"b":0}]}},
            {"id":4,"name":"Pad","type":"extrude","operation":"join","sketch":3,
             "profiles":{"type":"curves","loops":[["l1","l2","l3","l4"]]},
             "extent":{"convention":"total_distance","direction":"positive","distance":"10"}}]});
        let mut f = Feature::new("boss", "Pad", 0, ""); f.fid = 40;
        let side = ("side", 4, "l2".into());
        let sc = vec![((("end", 2, "top".into()), side.clone()), json!([20,5,10]), "edge".into())];
        let face = json!({"name":"F2:top","plane_normal":[0,0,1],"point":[5,5,10]});
        let records = vec![json!({"name":"edge","start":[20,0,10],"end":[20,10,10],"mid":[20,5,10],"length":10})];
        let wanted = HashSet::from([40]);
        let aliases = merged_face_edges(&design, &[f.clone()], &sc, &[face.clone()], &wanted, &records);
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].0, (("end", 4, "top".into()), side));
        let bad = vec![json!({"name":"edge","start":[20,10,10],"end":[20,11,10],"mid":[20,10.5,10],"length":1})];
        assert!(merged_face_edges(&design, &[f.clone()], &sc, &[face.clone()], &wanted, &bad).is_empty());
        design["features"][2]["profiles"]["loops"] = json!([["l1","l2","l3","l4"],["l1","l2","l3","l4"]]);
        assert!(merged_face_edges(&design, &[f], &sc, &[face], &wanted, &records).is_empty());
    }

    /// A pad of two outlines side by side has two bounded caps; one within the other is a hole.
    #[test]
    fn a_pad_of_two_outlines_has_a_cap_on_each() {
        let made = |at: f64, size: f64| {
            let points: Vec<_> = [0.0, at].iter().zip([10.0, size]).flat_map(|(x, s)| [[*x, *x / 10.0], [x + s, *x / 10.0], [x + s, x / 10.0 + s], [*x, x / 10.0 + s]]).map(|p| json!({"pos": p})).collect();
            let curves: Vec<_> = (0..8).map(|i| json!({"id": format!("l{}", i + 1), "type": "line", "a": i, "b": i / 4 * 4 + (i + 1) % 4})).collect();
            let design = json!({"features": [{"id": 2, "name": "First", "type": "extrude"},
                {"id": 3, "name": "Profile", "type": "sketch", "plane": {"type": "custom", "plane": {"origin": [0, 0, 0], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}, "sketch": {"points": points, "curves": curves}},
                {"id": 4, "name": "Pad", "type": "extrude", "operation": "join", "sketch": 3, "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"], ["l5", "l6", "l7", "l8"]]},
                 "extent": {"convention": "total_distance", "direction": "positive", "distance": "10"}}]});
            let mut f = Feature::new("boss", "Pad", 0, ""); f.fid = 40;
            let sc = vec![((("end", 2, "top".into()), ("side", 4, "l2".into())), json!([10, 5, 10]), "edge".into())];
            let records = [json!({"name": "edge", "start": [10, 0, 10], "end": [10, 10, 10], "mid": [10, 5, 10], "length": 10})];
            merged_face_edges(&design, &[f], &sc, &[json!({"name": "F2:top", "plane_normal": [0, 0, 1], "point": [5, 5, 10]})], &HashSet::from([40]), &records).len()
        };
        assert_eq!(made(20.0, 10.0), 1);
        assert_eq!(made(2.0, 5.0), 0);
    }

    #[test]
    fn merged_side_requires_a_coplanar_face_and_bounded_sweep() {
        let design = json!({"features": [
            {"id":3,"name":"Profile","type":"sketch",
             "plane":{"type":"custom","plane":{"origin":[0,0,10],"x_dir":[1,0,0],"y_dir":[0,1,0]}},
             "sketch":{"points":[{"pos":[10,0]},{"pos":[30,0]}],"curves":[{"id":"l1","type":"line","a":0,"b":1}]}},
            {"id":4,"name":"Pad","type":"extrude","operation":"join","sketch":3,
             "profiles":{"type":"curves","loops":[["l1"]]},
             "extent":{"convention":"total_distance","direction":"positive","distance":"Pad_D1"}}],
             "params":[{"name":"Pad_D1","expr":"5"}]});
        let mut f = Feature::new("boss", "Pad", 0, "");
        f.fid = 40;
        let face = json!({"name":"F2:side:l1","plane_normal":[0,-1,0],"point":[10,0,5]});
        let old = ("side", 2, "l1".to_string());
        let top = ("end", 4, "top".to_string());
        let sc: Vec<ScEdge> = vec![
            ((old.clone(), top.clone()), json!([20,0,15]), "merged".into()),
            ((old.clone(), top.clone()), json!([40,0,15]), "outside".into()),
            ((old, top.clone()), json!([20,0,16]), "above".into())];
        let wanted = HashSet::from([40]);
        let aliases = merged_face_edges(&design, &[f.clone()], &sc, &[face.clone()], &wanted, &[]);
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].0.0, ("side", 4, "l1".to_string()));
        assert_eq!(aliases[0].2, "merged");
        let selected = [(FaceRef { side: true, fid: 40, v: 7 }, FaceRef { side: false, fid: 40, v: 1 })];
        let found = solve(&selected, &aliases, &HashMap::from([(40, vec![4])]),
            &HashMap::from([(4, vec!["l1".to_string()])]), None, &HashMap::new(), &[], &aliases);
        assert_eq!(found[0].0[0].1, "merged");
        let mut displaced = face.clone();
        displaced["point"] = json!([10,1,5]);
        assert!(merged_face_edges(&design, &[f.clone()], &sc, &[displaced], &wanted, &[]).is_empty());
        let mut unused = design;
        unused["features"][1]["profiles"]["loops"] = json!([["other"]]);
        assert!(merged_face_edges(&unused, &[f], &sc, &[face], &wanted, &[]).is_empty());
    }

    #[test]
    fn inherited_edges_need_an_older_feature_and_touching_vertices() {
        let end = FaceRef { side: false, fid: 30, v: 1 };
        let side = FaceRef { side: true, fid: 30, v: 3 };
        let old = FaceRef { side: true, fid: 10, v: 4 };
        let mut f = Feature::new("fillet", "round", 0, "test");
        f.edges = vec![(end, side), (end, side)];
        f.edge_ends = vec![(old, FaceRef { v: 5, ..old }), (side, old)];
        let target = ("end", 3, "bottom".to_string());
        let sc = vec![
            ((target.clone(), ("side", 3, "l1".into())), json!([0, 0, 0]), "regular".into()),
            ((target.clone(), ("side", 1, "l2".into())), json!([1, 0, 0]), "inherited".into()),
            ((target, ("side", 1, "l3".into())), json!([5, 0, 0]), "unrelated".into()),
        ];
        let records = vec![json!({"name":"regular", "start":[0,0,0], "end":[1,0,0]}),
                           json!({"name":"inherited", "start":[1,0,0], "end":[2,0,0], "length":1}),
                           json!({"name":"unrelated", "start":[5,0,0], "end":[6,0,0], "length":1})];
        let selected = vec![(json!([0,0,0]), "regular".into()); 2];
        let ids = HashMap::from([(30, 3), (10, 1)]);
        let got = inherited_edge_sets(&f, &ids, &sc, &records, &selected);
        assert_eq!(got[0].0.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["inherited", "regular"]);
        assert!(inherited_edge_sets(&f, &HashMap::from([(30, 3), (10, 4)]), &sc, &records, &selected).is_empty());

    }
}
