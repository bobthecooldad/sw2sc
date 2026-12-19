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
use serde_json::Value;

use crate::features::{Edge, FaceRef, Feature};
use crate::verify::Evaluator;

pub const MAX_SOLUTIONS: usize = 40;
pub const BUDGET: usize = 200_000;

/// A SolidCraft face: (side | end | blend, design feature id, curve / start|top|bottom|end / edge).
pub type ScFace = (&'static str, i64, String);
pub type ScPair = (ScFace, ScFace);
/// An edge of the body: its two faces, its mid point, its name.
pub type ScEdge = (ScPair, Value, String);
/// SolidWorks face -> SolidCraft face.
pub type Amap = HashMap<FaceRef, ScFace>;

fn face_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^F(\d+):(?:side:([A-Za-z]+\d+)(?:#\[[^\]]*\])?|(start|top|bottom|end)(?:#\[[^\]]*\])?|blend\((.*)\))$").unwrap())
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
    for part in split(name) {
        static NUMBERED: OnceLock<Regex> = OnceLock::new();
        let numbered = NUMBERED.get_or_init(|| Regex::new(r"^F(\d+):face:(\d+)(?:#\[[^\]]*\])?(?:#\d+)?$").unwrap());
        if let Some(m) = numbered.captures(&part) {
            // a sheet metal plate's faces that no curve names (its arcs, its holes): numbered
            out.push(("side", m[1].parse().ok()?, format!("face:{}", &m[2])));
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
        let m = face_re().captures(&part)?;
        let fid: i64 = m[1].parse().ok()?;
        out.push(if let Some(c) = m.get(2) {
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
    let parts = split(name);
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
                let ab = split(e);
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
    let all = ev.edges(design)?;
    let mut out = Vec::new();
    let mut raw = Vec::new();
    for e in all.as_array()? {
        let name = e.get("name").and_then(Value::as_str).unwrap_or("");
        if !e["mid"].is_null() {
            raw.push((e["mid"].clone(), name.to_string()));
        }
        if let Some(fc) = faces_in(name, design) {
            out.push((fc, e["mid"].clone(), name.to_string()));
        }
    }
    Some((out, raw))
}

/// Every face of the design's bodies as `model.faces` gives it.
pub fn body_faces(design: &Value, ev: &mut dyn Evaluator) -> Vec<Value> {
    ev.faces(design).and_then(|v| v.as_array().cloned()).unwrap_or_default()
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
    solve_skipping(sw_edges, sc_edges, design_id, sketch_curves, known, blends, ends, all_edges, 0, false)
}

/// `solve`, leaving out up to `max_skip` of SolidWorks' edges that no assignment can name at all
/// (each answer then has fewer edges; those with more come first).
#[allow(clippy::too_many_arguments)]
fn solve_skipping(
    sw_edges: &[Edge], sc_edges: &[ScEdge], design_id: &HashMap<u32, Vec<i64>>, sketch_curves: &HashMap<i64, Vec<String>>,
    known: Option<&[Amap]>, blends: &HashMap<i64, Vec<String>>, ends: &[Edge], all_edges: &[ScEdge], max_skip: usize, distinct: bool,
) -> Vec<Solution> {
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
    let no_borders = HashSet::new();
    let fits = |r: &FaceRef, face: &ScFace, amap: &Amap| -> Option<Amap> {
        if !design_id.get(&r.fid)?.contains(&face.1) {
            return None;
        }
        let d = face.1;
        if let Some(have) = amap.get(r) {
            return if have == face { Some(Amap::new()) } else { None };
        }
        if r.side {
            let is_blend = blends.contains_key(&d);
            let want = if is_blend { "blend" } else { "side" };
            let pool: &[String] = if is_blend { &blends[&d] } else { sketch_curves.get(&d).map_or(&[][..], |v| v.as_slice()) };
            if face.0 != want || !pool.contains(&face.2) {
                return None;
            }
            let bs = borders.get(r).unwrap_or(&no_borders);
            for nb in bs {
                if let Some(other) = amap.get(nb) {
                    if other != face && !touching.contains(&key_pair(face, other)) {
                        return None; // SolidWorks says these faces meet; these SolidCraft faces don't
                    }
                }
            }
            let sharers: Vec<&FaceRef> = amap.iter().filter(|(r2, val)| *r2 != r && r2.side && r2.fid == r.fid && *val == face).map(|(r2, _)| r2).collect();
            let cap = split_n.get(&(face.1, face.2.clone())).copied().unwrap_or(1);
            if sharers.len() >= cap && !sharers.iter().all(|x| bs.contains(*x)) {
                return None; // other entities have that curve already
            }
            let mut m = Amap::new();
            m.insert(*r, face.clone());
            return Some(m);
        }
        if face.0 != "end" {
            return None;
        }
        let other = amap.get(&FaceRef { side: false, fid: r.fid, v: 1u32.wrapping_sub(r.v) });
        if other.is_some_and(|o| o.2 == face.2) {
            return None; // start and end are two faces
        }
        let mut m = Amap::new();
        m.insert(*r, face.clone());
        Some(m)
    };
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
    // each SolidWorks edge's possible SolidCraft edges, by kind and feature alone
    let pool: Vec<Vec<&ScEdge>> = sw_edges
        .iter()
        // (an edge SolidWorks gives as one face twice, a cylinder's rim: any edge of that face)
        .map(|(a, b)| {
            sc_edges
                .iter()
                .filter(|e| {
                    (kinds_fit(a, &e.0 .0) && kinds_fit(b, &e.0 .1))
                        || (kinds_fit(a, &e.0 .1) && kinds_fit(b, &e.0 .0))
                        || (a == b && (kinds_fit(a, &e.0 .0) || kinds_fit(a, &e.0 .1)))
                })
                .collect()
        })
        .collect();

    struct Ctx<'a> {
        solutions: Vec<(Vec<(Value, String)>, Amap)>,
        work: usize,
        sw_edges: &'a [Edge],
    }
    type Opt = ((Value, String), Amap);
    let matches = |ctx: &mut Ctx, i: usize, amap: &Amap, used: &BTreeSet<String>| -> Vec<Opt> {
        let (a, b) = ctx.sw_edges[i];
        let mut out: Vec<Opt> = Vec::new();
        for (fc, mid, name) in &pool[i] {
            ctx.work += 1;
            for (f1, f2) in [(&fc.0, &fc.1), (&fc.1, &fc.0)] {
                let Some(b1) = fits(&a, f1, amap) else { continue };
                let b2 = if a == b {
                    // SolidWorks gives one face for it (a cylinder's rim between its end and its
                    // side): an edge of that face, the other face left open
                    Default::default()
                } else {
                    let mut m2 = amap.clone();
                    m2.extend(b1.iter().map(|(k, v)| (*k, v.clone())));
                    let Some(b2) = fits(&b, f2, &m2) else { continue };
                    b2
                };
                if used.contains(name) {
                    if distinct {
                        continue; // (each SolidWorks edge its own: a solid's bends)
                    }
                    // an edge already taken: only by an entity sharing its curve with a neighbour
                    let shared = [(&a, f1), (&b, f2)].iter().any(|(r, fb)| r.side && amap.iter().any(|(r2, v)| r2 != *r && v == *fb));
                    if !shared {
                        continue;
                    }
                }
                let mut binds = b1.clone();
                binds.extend(b2);
                out.push(((mid.clone(), name.clone()), binds));
            }
        }
        // faces no other entity has first: sharing a split curve is the exception. Then edges on
        // a flange's whole end before those on a numbered piece of it (`F10:end1:…#2`): the walls
        // a cut through the flange's far edge leaves, which SolidCraft numbers as pieces of its end
        let vals: Vec<&ScFace> = amap.values().collect();
        static PIECE_OF_END: OnceLock<Regex> = OnceLock::new();
        let piece_of_end = PIECE_OF_END.get_or_init(|| Regex::new(r"^F\d+:end[01](?::[^#|]*)?#\d+$").unwrap());
        out.sort_by_key(|o| (o.1.values().filter(|fc| vals.contains(fc)).count(), split(&o.0 .1).iter().filter(|p| piece_of_end.is_match(p)).count()));
        out
    };
    fn walk(
        ctx: &mut Ctx, left: Vec<usize>, amap: Amap, used: BTreeSet<String>, picked: HashMap<usize, (Value, String)>,
        matches: &dyn Fn(&mut Ctx, usize, &Amap, &BTreeSet<String>) -> Vec<Opt>,
    ) {
        if ctx.solutions.len() >= MAX_SOLUTIONS || ctx.work > BUDGET {
            return;
        }
        if left.is_empty() {
            let n = ctx.sw_edges.len();
            ctx.solutions.push(((0..n).filter_map(|i| picked.get(&i).cloned()).collect(), amap));
            return;
        }
        let mut best: Option<(usize, Vec<Opt>)> = None;
        for &i in &left {
            let opts = matches(ctx, i, &amap, &used);
            if opts.is_empty() {
                return; // this branch can't name that edge
            }
            if best.as_ref().is_none_or(|b| opts.len() < b.1.len()) {
                best = Some((i, opts));
            }
        }
        let (i, opts) = best.unwrap();
        let rest: Vec<usize> = left.iter().copied().filter(|j| *j != i).collect();
        for (e, binds) in opts {
            let mut m = amap.clone();
            m.extend(binds);
            let mut u = used.clone();
            u.insert(e.1.clone());
            let mut p = picked.clone();
            p.insert(i, e);
            walk(ctx, rest.clone(), m, u, p, matches);
        }
    }
    let mut ctx = Ctx { solutions: Vec::new(), work: 0, sw_edges };
    // restarts: each way of placing the most constrained edge is searched on its own budget
    let every: Vec<usize> = (0..sw_edges.len()).collect();
    let empty = [Amap::new()];
    let starts: &[Amap] = match known {
        Some(k) if !k.is_empty() => k,
        _ => &empty,
    };
    for k in starts {
        let firsts: Vec<(usize, Vec<Opt>)> = every.iter().map(|&i| (i, matches(&mut ctx, i, k, &BTreeSet::new()))).collect();
        let dead = firsts.iter().filter(|(_, o)| o.is_empty()).count();
        if dead > max_skip || dead == firsts.len() {
            continue;
        }
        let live: Vec<usize> = firsts.iter().filter(|(_, o)| !o.is_empty()).map(|(i, _)| *i).collect();
        let (i0, opts) = firsts.into_iter().filter(|(_, o)| !o.is_empty()).min_by_key(|x| x.1.len()).unwrap();
        for (e, binds) in opts {
            ctx.work = 0;
            let mut m = k.clone();
            m.extend(binds);
            let mut used = BTreeSet::new();
            used.insert(e.1.clone());
            let mut p = HashMap::new();
            p.insert(i0, e);
            walk(&mut ctx, live.iter().copied().filter(|j| *j != i0).collect(), m, used, p, &matches);
            if ctx.solutions.len() >= MAX_SOLUTIONS {
                break;
            }
        }
    }
    // the same edges reached by different assignments are one answer, keeping the assignments
    let mut groups: Vec<(BTreeSet<String>, Solution)> = Vec::new();
    for (s, amap) in ctx.solutions {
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
pub fn candidates(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator, known: Option<&[Amap]>) -> Vec<Solution> {
    candidates_with(prefix, fillet, feats, ev, known, false)
}

/// Where `candidates` finds none: the edge sets with one of the edges SolidWorks names left out
/// in turn (it may still name one a feature before the fillet cut away: a corner a cut took off
/// whole), for three or more edges.
pub fn candidates_less_one(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator, known: Option<&[Amap]>) -> Vec<Solution> {
    if fillet.edges.len() < 3 {
        return vec![];
    }
    candidates_with(prefix, fillet, feats, ev, known, true)
}

fn candidates_with(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator, known: Option<&[Amap]>, less_one: bool) -> Vec<Solution> {
    // (a solid's bends: each SolidWorks edge a SolidCraft edge of its own)
    let distinct = fillet.kind == "sheetconvert";
    let Some((every, raw)) = body_edges_raw(prefix, ev) else { return vec![] };
    if every.is_empty() {
        return vec![];
    }
    let smooth = smooth_pairs(prefix);
    let sc: Vec<ScEdge> = every
        .iter()
        .filter(|e| {
            let (a, b) = &e.0;
            // (two numbered faces of one plate: a hole's halves, which meet smoothly; two pieces
            // of one curve's face, the same)
            let seam = a.0 == "side" && b.0 == "side" && a.1 == b.1 && ((a.2.starts_with("face:") && b.2.starts_with("face:")) || a.2 == b.2);
            !seam && !(a.0 == "side" && b.0 == "side" && smooth.contains(&(a.1, key2(&a.2, &b.2))))
        })
        .cloned()
        .collect();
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
    // a sheet metal plate's numbered faces stand for curves of its sketch too
    for f in feats_json.iter().filter(|f| f["type"].as_str().is_some_and(|t| t.starts_with("sheet_"))) {
        let id = f["id"].as_i64().unwrap_or(0);
        let mut extra: Vec<String> = Vec::new();
        for e in &sc {
            for fc in [&e.0 .0, &e.0 .1] {
                let own = fc.2.starts_with("face:") || (matches!(f["type"].as_str(), Some("sheet_flange" | "sheet_tab")) && fc.0 == "side") || fc.2.starts_with("far:") || fc.2.starts_with("near:");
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
        let out = solve_skipping(&fillet.edges, &sc, &design_id, &curves, known, &blends, &fillet.edge_ends, &every, 0, distinct);
        return prefer_own_faces(out, fillet, &raw, &every);
    }
    let mut more: Vec<Solution> = Vec::new();
    for k in 0..fillet.edges.len() {
        let edges: Vec<Edge> = fillet.edges.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, e)| *e).collect();
        let ends: Vec<Edge> = if fillet.edge_ends.len() == fillet.edges.len() {
            fillet.edge_ends.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, e)| *e).collect()
        } else {
            fillet.edge_ends.clone()
        };
        for s in solve_skipping(&edges, &sc, &design_id, &curves, known, &blends, &ends, &every, 0, distinct) {
            if more.len() < MAX_SOLUTIONS && !more.iter().any(|m| m.0 == s.0) {
                more.push(s);
            }
        }
    }
    // edges SolidWorks still names that a feature before the fillet took off (a fillet made before
    // a cut that was put in ahead of it later): up to half of them left out
    if more.is_empty() && fillet.edges.len() >= 4 {
        for s in solve_skipping(&fillet.edges, &sc, &design_id, &curves, known, &blends, &fillet.edge_ends, &every, fillet.edges.len() / 2, distinct) {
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
            for s in solve_skipping(&edges, &sc, &design_id, &curves, known, &blends, &ends, &every, 0, distinct) {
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
    more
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
}
