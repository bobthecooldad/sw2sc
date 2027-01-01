//! Check a part's rebuilt feature tree against the solid SolidWorks saved (port of
//! `sw2sc/verify.py`).
//!
//! The feature tree read by `features` is written as SolidCraft features and evaluated; it is
//! used only when its volume, surface area and bounding box match the part's own solid within
//! 0.1 %, followed by geometric evidence. Native checks use two-way boolean differences within
//! the same relative volume tolerance; an unavailable boolean needs exact matching face geometry,
//! which never overrides a measured mismatch. The plugin host stages a temporary design for
//! two-way solid differences. Open shells use inspected face measurements. What the file leaves open (an extrude's direction, which plane
//! a sketch uses, a fillet's edges …) is settled by trying candidates and keeping one that matches.
//! SolidCraft is reached through [`Evaluator`]: `solidcraft-cli` natively, or the plugin host's
//! `evaluate` interface inside the importer.

use serde_json::{json, Value};
use std::collections::BTreeMap;

use crate::features::Feature;

pub const REL: f64 = 1e-3;
pub const SAME: f64 = 1e-6;
/// What either solid may leave of the other, as a share of the reference's volume. Two solids that
/// are one leave nothing but rounding (a few 1e-7 of the volume at most); a small hole, slot or
/// notch that is missing or elsewhere leaves 1e-4 and more, which [`REL`] would let through.
pub const SHAPE_REL: f64 = 1e-5;
/// The share allowed instead where the part's own file holds free-form approximations of surfaces
/// the tree builds exactly (a known limitation, see the README): SolidWorks keeps the bends of a
/// round bar swept along arcs as splines a few thousandths of a millimetre off the true tori.
pub const APPROXIMATED_REL: f64 = 5e-5;

/// [`APPROXIMATED_REL`] for a circle swept along arcs whose reference has spline surfaces,
/// [`SHAPE_REL`] for anything else.
pub fn shape_rel(reference: &Value, candidate: &Value) -> f64 {
    let features = |d: &Value| d.get("features").and_then(Value::as_array).cloned().unwrap_or_default();
    let splines = features(reference).iter().any(|f| f["step"].as_str().is_some_and(|s| s.contains("B_SPLINE_SURFACE")));
    if !splines {
        return SHAPE_REL;
    }
    let built = features(candidate);
    let circle = |id: &Value| built.iter().any(|f| f["id"] == *id
        && f["sketch"]["curves"].as_array().is_some_and(|c| c.len() == 1 && c[0]["type"] == "circle"));
    let along_arcs = |path: &Value| path.as_array().is_some_and(|p| p.iter().any(|c| c.as_str().is_some_and(|c| c.starts_with('a'))));
    let swept = built.iter().any(|f| f["type"] == "sweep" && circle(&f["sketch"]) && along_arcs(&f["path"]));
    if swept { APPROXIMATED_REL } else { SHAPE_REL }
}
pub const MAX_FILLET_CHOICES: usize = 10;
/// Seconds a part's rebuild search may take; past it the part keeps its solid.
pub const TIME_BUDGET: f64 = 300.0;

/// What an evaluation of a design says: its total volume and area, its box, and the timeline's
/// errors.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Eval {
    pub volume: Option<f64>,
    pub area: Option<f64>,
    pub lo: Option<[f64; 3]>,
    pub hi: Option<[f64; 3]>,
    pub errors: Vec<String>,
    /// Where in the timeline each of `errors` is.
    pub failed: Vec<usize>,
    /// The bodies' centre of mass, weighed by volume.
    pub com: Option<[f64; 3]>,
    /// The bodies' names, in order.
    pub bodies: Vec<String>,
    /// The bodies' names.
    pub names: Vec<String>,
    /// Each body's centre of mass, in the order of `names` (where it has one).
    pub coms: Vec<Option<[f64; 3]>>,
    /// Each body's box (its least and greatest corner), in the order of `names`.
    pub boxes: Vec<Option<[f64; 6]>>,
    /// Each body's volume, in the order of `names`.
    pub volumes: Vec<Option<f64>>,
}

/// SolidCraft, as the rebuild check uses it.
pub trait Evaluator {
    /// The design's numbers, or None when it couldn't be evaluated at all.
    fn evaluate(&mut self, design: &Value) -> Option<Eval>;
    /// Whether evaluating a design also solves its assembly joints and reports the resulting
    /// placements. A host may stage the unsolved placements instead.
    fn verifies_joint_motion(&self) -> bool { false }

    /// The user asked for the tree as far as it builds, rather than the imported solid, where
    /// the rebuild fails (`search::Partial`).
    fn keep_partial(&self) -> bool { false }

    /// `model.edges` on the design: the edges with their names and mid points.
    fn edges(&mut self, design: &Value) -> Option<Value>;
    /// `model.faces` on the design.
    fn faces(&mut self, design: &Value) -> Option<Value>;
    /// Volume of target minus tool, or None when that difference cannot be checked.
    fn difference_volume(&mut self, target: &Value, tool: &Value) -> Option<f64>;
    /// Each piece target minus tool leaves, by volume and box, or None when that can't be told.
    fn difference_pieces(&mut self, _target: &Value, _tool: &Value) -> Option<Vec<crate::left_out::Piece>> { None }
    /// Final geometric acceptance. A host may implement its own staged boolean comparison;
    /// it must not accept volume and area alone.
    fn shape_matches(&mut self, reference: &Value, candidate: &Value) -> bool {
        same_shape(self, reference, candidate)
    }
    /// Whether `evaluate` has this design's numbers already and need not build it.
    fn has_evaluated(&self, _design: &Value) -> bool { false }
    /// Describes the geometric evidence used by the host, when available.
    fn shape_check_note(&self) -> Option<&'static str> { None }
    /// Whether a last pass may take time past the search's own: not where the host stops a run
    /// that goes on too long, and nothing at all then comes of it.
    fn may_overrun(&self) -> bool { true }
    /// Seconds since some fixed start (for the time budget).
    fn now(&self) -> f64;
    /// Whether the search's time is up (`Timed` in search.rs), for work that asks SolidCraft nothing.
    fn out_of_time(&self) -> bool { false }
}

/// The numbers of `solidcraft-cli eval`'s reply (or the same shape): `total.volume_mm3`,
/// `total.area_mm2`, each body's `bbox`, the timeline's errors.
pub fn eval_from(d: &Value) -> Eval {
    let t = &d["total"];
    let boxes: Vec<&Value> = d["bodies"].as_array().map_or(vec![], |b| b.iter().filter_map(|x| x.get("bbox").filter(|v| !v.is_null())).collect());
    let side = |key: &str, pick: fn(f64, f64) -> f64| -> Option<[f64; 3]> {
        if boxes.is_empty() {
            return None;
        }
        let mut out = [0.0; 3];
        for (k, o) in out.iter_mut().enumerate() {
            *o = boxes.iter().filter_map(|bx| bx[key][k].as_f64()).reduce(pick)?;
        }
        Some(out)
    };
    let (mut failed, mut errors): (Vec<usize>, Vec<String>) = d["timeline"].as_array().map_or((vec![], vec![]), |tl| {
        tl.iter().enumerate().filter_map(|(k, s)| s.get("error").filter(|e| !e.is_null() && e.as_str() != Some("")).map(|e| (k, e.as_str().map_or(e.to_string(), String::from)))).unzip()
    });
    // A sketch can fail to solve without a timeline error. Such a design cannot
    // be edited reliably, even when its last valid solid is still measurable.
    if let Some(sketches) = d["sketches"].as_array() {
        for sketch in sketches {
            let Some(status) = sketch["status"].as_str().filter(|s| *s != "solved") else { continue };
            let name = sketch["name"].as_str().unwrap_or("sketch");
            let index = d["timeline"].as_array().and_then(|tl| tl.iter().position(|f| f["name"] == name));
            if index.is_some_and(|i| failed.contains(&i)) { continue; }
            if let Some(i) = index { failed.push(i); }
            errors.push(format!("{name}: sketch {status}"));
        }
    }
    if let Some(params) = d["params"].as_array() {
        for param in params {
            if let Some(error) = param["error"].as_str().filter(|s| !s.is_empty()) {
                errors.push(format!("{}: {error}", param["name"].as_str().unwrap_or("parameter")));
            }
        }
    }
    let com = boxes_com(d);
    let names = d["bodies"].as_array().map_or(vec![], |b| b.iter().filter_map(|x| x["name"].as_str().map(String::from)).collect());
    let coms = d["bodies"].as_array().map_or(vec![], |b| b.iter().filter(|x| x["name"].is_string()).map(|x| v3_of(&x["center_of_mass"])).collect());
    let boxes = d["bodies"].as_array().map_or(vec![], |b| {
        b.iter().filter(|x| x["name"].is_string()).map(|x| Some(v3_of(&x["bbox"]["min"])?).zip(v3_of(&x["bbox"]["max"])).map(|(l, h)| [l[0], l[1], l[2], h[0], h[1], h[2]])).collect()
    });
    let volumes = d["bodies"].as_array().map_or(vec![], |b| b.iter().filter(|x| x["name"].is_string()).map(|x| x["volume_mm3"].as_f64()).collect());
    Eval { volumes, volume: t["volume_mm3"].as_f64(), area: t["area_mm2"].as_f64(), lo: side("min", f64::min), hi: side("max", f64::max), errors, failed, com, bodies: names.clone(), names, coms, boxes }
}

/// Every body of an evaluation by volume and box; None where one lacks either.
pub fn pieces_from(bodies: &Value) -> Option<Vec<crate::left_out::Piece>> {
    bodies.as_array()?.iter().map(|b| {
        let (lo, hi) = (v3_of(&b["bbox"]["min"])?, v3_of(&b["bbox"]["max"])?);
        Some((b["volume_mm3"].as_f64().filter(|v| v.is_finite())?, [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]]))
    }).collect()
}

fn v3_of(c: &Value) -> Option<[f64; 3]> {
    let c = c.as_array()?;
    Some([c.first()?.as_f64()?, c.get(1)?.as_f64()?, c.get(2)?.as_f64()?])
}

/// The bodies' centre of mass, each weighed by its volume (the first body's when none has one).
fn boxes_com(d: &Value) -> Option<[f64; 3]> {
    let bodies = d["bodies"].as_array()?;
    let com_of = |b: &Value| -> Option<[f64; 3]> {
        let c = b.get("center_of_mass")?.as_array()?;
        Some([c.first()?.as_f64()?, c.get(1)?.as_f64()?, c.get(2)?.as_f64()?])
    };
    let (mut sum, mut vol) = ([0.0; 3], 0.0);
    for b in bodies {
        if let (Some(c), Some(v)) = (com_of(b), b["volume_mm3"].as_f64().filter(|v| *v > 0.0)) {
            (0..3).for_each(|k| sum[k] += c[k] * v);
            vol += v;
        }
    }
    if vol > 0.0 {
        return Some(sum.map(|s| s / vol));
    }
    bodies.iter().find_map(com_of)
}

fn close(x: f64, y: f64) -> bool {
    (x - y).abs() <= REL * x.abs().max(y.abs()).max(1.0)
}

/// Whether `a` (a rebuild) is the same solid as `b` (the part's own).
pub fn same(a: Option<&Eval>, b: Option<&Eval>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    let nz = |v: Option<f64>| v.is_some_and(|x| x != 0.0);
    if !a.errors.is_empty() || !nz(a.area) || !nz(b.area) || nz(a.volume) != nz(b.volume) {
        return false;
    }
    // An open shell may have zero volume, but it cannot match a solid.
    if nz(b.volume) && !close(a.volume.unwrap(), b.volume.unwrap()) {
        return false;
    }
    if !close(a.area.unwrap(), b.area.unwrap()) {
        return false;
    }
    if let (Some(alo), Some(ahi), Some(blo), Some(bhi)) = (a.lo, a.hi, b.lo, b.hi) {
        let size = (0..3).map(|k| bhi[k] - blo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0);
        if !(0..3).all(|k| (alo[k] - blo[k]).abs() <= REL * size && (ahi[k] - bhi[k]).abs() <= REL * size) {
            return false;
        }
        // the centre of mass too: corners rounded at the other end of a part leave its volume,
        // area and box as they are, not where its mass sits
        if let (Some(ac), Some(bc)) = (a.com, b.com) {
            if nz(b.volume) && !(0..3).all(|k| (ac[k] - bc[k]).abs() <= REL * size) {
                return false;
            }
        }
    }
    true
}

/// Whether the two volumes agree within [`SHAPE_REL`]. The two differences add up to at least the
/// gap between the volumes, so a wider gap shows a difference that was measured as nothing (a
/// boolean that left the result empty) and the shape is not shown to match. An open shell has no
/// volume: two of them agree, and `same` keeps them from matching a solid.
pub fn same_volume(a: Option<&Eval>, b: Option<&Eval>) -> bool {
    same_volume_within(a, b, SHAPE_REL)
}

/// The import option "Keep the feature tree when a round differs slightly": off unless the user
/// ticks it.
pub static CLOSE_ROUNDS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The share of the volume a rebuilt tree with a round may differ by, each way, with the option
/// ticked. A round that runs off a face narrower than it, which SolidCraft trims with the side
/// face where SolidWorks keeps the face's edge, is about half of this.
pub const CLOSE_REL: f64 = 1e-4;

/// Whether the option is ticked and `design` has a round that may account for a difference.
pub fn close_rounds_allowed(design: &Value) -> bool {
    CLOSE_ROUNDS.load(std::sync::atomic::Ordering::Relaxed)
        && design["features"].as_array().into_iter().flatten().any(|f| f["type"] == "fillet" && f["suppressed"] != true)
}

/// The volume (mm3, both directions together) by which `design` differs from the part, where the
/// option is ticked and the difference is small enough to keep the tree all the same.
pub fn close_round<E: Evaluator + ?Sized>(ev: &mut E, reference: &Value, design: &Value) -> Option<f64> {
    if !close_rounds_allowed(design) {
        return None;
    }
    let (r, d) = (ev.evaluate(reference)?, ev.evaluate(design)?);
    let volume = r.volume.filter(|v| *v > 0.0)?;
    if !same(Some(&d), Some(&r)) || !same_volume_within(Some(&d), Some(&r), CLOSE_REL) {
        return None;
    }
    // (a round that runs off a face on both sides differs in two pieces)
    let mut apart = |a: &Value, b: &Value| match ev.difference_pieces(a, b) {
        Some(pieces) => Some(pieces.iter().map(|p| p.0.abs()).sum::<f64>()),
        None => ev.difference_volume(a, b).map(f64::abs),
    };
    let extra = apart(design, reference)?;
    let missing = apart(reference, design)?;
    (extra.max(missing) <= CLOSE_REL * volume).then_some(extra + missing)
}

/// [`same_volume`] with the share of the volume allowed given ([`shape_rel`]).
pub fn same_volume_within(a: Option<&Eval>, b: Option<&Eval>, rel: f64) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    let (a, b) = (a.volume.unwrap_or(0.0), b.volume.unwrap_or(0.0));
    (a != 0.0) == (b != 0.0) && (a - b).abs() <= rel * b.abs().max(1.0)
}

/// Both directions must be checked and within the same relative volume tolerance.
pub fn shape_differences_within(extra: Option<f64>, missing: Option<f64>, reference_volume: f64) -> bool {
    let (Some(extra), Some(missing)) = (extra, missing) else { return false };
    let tolerance = SHAPE_REL * reference_volume.abs().max(1.0);
    extra.abs() <= tolerance && missing.abs() <= tolerance
}

/// How far apart two surfaces or edges of one solid may be told to lie (mm): what the shape check of
/// a delivered part (`plugin/tools/check_shape.py`) allows, less on a small part.
pub const BOUNDARY_MM: f64 = 0.01;

/// Whether the two solids have the same boundary: every face of one is a face of the other, and so
/// is every edge. Asks for no boolean: SolidCraft can take minutes to cut two solids from each other
/// that lie within thousandths of a millimetre, as a round it computes and the one saved in the
/// part do. A false answer says nothing (the same surface may be split into other faces); the
/// boolean decides then.
///
/// A flat, cylindrical, conical, spherical or toroidal face must be on the same surface; one that
/// is free-form in either solid is told by its area and its centre, its edges being compared too.
///
/// How many bodies hold those faces isn't asked: the part's own solid can come in as one body
/// where the part has several, which no boolean here compares.
pub fn same_boundary<E: Evaluator + ?Sized>(ev: &mut E, reference: &Value, candidate: &Value) -> bool {
    let (Some(a), Some(b)) = (ev.evaluate(candidate), ev.evaluate(reference)) else { return false };
    if !same(Some(&a), Some(&b)) || !same_volume_within(Some(&a), Some(&b), shape_rel(reference, candidate)) || !b.volume.is_some_and(|v| v > 0.0) {
        return false;
    }
    let (Some(lo), Some(hi)) = (b.lo, b.hi) else { return false };
    let size = (0..3).map(|k| hi[k] - lo[k]).fold(f64::NEG_INFINITY, f64::max);
    let tol = BOUNDARY_MM.min(5e-4 * size);
    let (Some(rf), Some(cf)) = (ev.faces(reference), ev.faces(candidate)) else { return false };
    if !faces_pair(&rf, &cf, tol) { return pairs_but_slivers(&rf, &cf, tol); }
    let (Some(re), Some(ce)) = (ev.edges(reference), ev.edges(candidate)) else { return false };
    edges_pair(&re, &ce, tol) || edges_total_alike(&rf, &cf, &re, &ce, tol)
}

/// How far a flat face must lie from every parallel plane of the other solid to show the two
/// differ (`a_plane_apart`), well past anything `BOUNDARY_MM` or a share of the volume allows.
const PLANE_APART_MM: f64 = 0.05;

/// Whether one solid has a flat face on a plane the other has no face on, large enough that the
/// two can't be one solid within the share of the volume allowed. Such a pair need not be cut from
/// each other to be told apart, which SolidCraft can take many minutes over when all their other
/// faces coincide (a stepped hole with its depths in the wrong order, which leaves volume, area
/// and box as they were). False says nothing: the boolean decides then.
pub fn a_plane_apart<E: Evaluator + ?Sized>(ev: &mut E, reference: &Value, candidate: &Value) -> bool {
    let Some(volume) = ev.evaluate(reference).and_then(|e| e.volume).filter(|v| *v > 0.0) else { return false };
    let allowed = shape_rel(reference, candidate) * volume.max(1.0);
    let (Some(rf), Some(cf)) = (ev.faces(reference), ev.faces(candidate)) else { return false };
    planes_apart(&rf, &cf, allowed)
}

/// `a_plane_apart` on the two lists of faces; `allowed` is the volume the two may differ by.
pub fn planes_apart(reference: &Value, candidate: &Value, allowed: f64) -> bool {
    let (Some(a), Some(b)) = (reference.as_array(), candidate.as_array()) else { return false };
    let area = |f: &Value| f["area"].as_f64().unwrap_or(0.0);
    let plane = |f: &Value| (f["surface_type"] == "plane").then(|| v3_of(&f["plane_normal"]).zip(v3_of(&f["point"]))).flatten();
    let free = |f: &Value| !matches!(f["surface_type"].as_str(), Some("plane" | "cylinder" | "cone" | "sphere" | "torus"));
    let one_way = |from: &[Value], to: &[Value]| {
        // (a free-form face the first solid has no like of may lie flat along the plane)
        let unlike = to.iter().filter(|g| free(g) && !from.iter().any(|f| free(f)
            && (area(f) - area(g)).abs() <= 1e-3 * area(g)
            && v3_of(&f["centroid"]).zip(v3_of(&g["centroid"])).is_some_and(|(x, y)| dist3(&x, &y) <= PLANE_APART_MM)));
        let hidden: f64 = unlike.map(area).sum();
        from.iter().any(|f| {
            let Some((n, p)) = plane(f) else { return false };
            let gap = to.iter().filter_map(plane)
                .filter(|(m, _)| (0..3).map(|k| n[k] * m[k]).sum::<f64>().abs() >= 1.0 - 1e-8)
                .map(|(_, q)| (0..3).map(|k| n[k] * (q[k] - p[k])).sum::<f64>().abs())
                .fold(f64::INFINITY, f64::min);
            gap > PLANE_APART_MM && area(f) > 2.0 * hidden && area(f) * gap.min(1.0) > 4.0 * allowed
        })
    };
    one_way(a, b) || one_way(b, a)
}

/// Whether each face of one list is a different face of the other (`same_boundary`).
pub fn faces_pair(reference: &Value, candidate: &Value, tol: f64) -> bool {
    face_pairing(reference, candidate, tol, 0.0).is_some()
}

/// Whether every face of the reference is one of the candidate's, and what is left of the
/// candidate's are slivers: together no more than [`SHAPE_REL`] of the solid's surface. A part's
/// own solid can leave out a face thousandths of a millimetre wide (between an arc and a chord a
/// sketch draws almost on it), its neighbours meeting in one loose edge instead; its edges then
/// can't be paired with those of the exact solid.
fn pairs_but_slivers(reference: &Value, candidate: &Value, tol: f64) -> bool {
    let total: f64 = reference.as_array().map_or(0.0, |a| a.iter().filter_map(|f| f["area"].as_f64()).sum());
    face_pairing(reference, candidate, tol, SHAPE_REL * total).is_some()
}

/// For each face of the reference, the face of the candidate it is (`faces_pair`), and for each
/// face of the candidate the one it counts as: itself, or the other half of a face it is part of
/// (SolidCraft cuts a round face in two at its seam, where the part's own solid need not).
/// `slivers` is the area the candidate may have left over.
fn face_pairing(reference: &Value, candidate: &Value, tol: f64, slivers: f64) -> Option<(Vec<usize>, Vec<usize>)> {
    const PLAIN: [&str; 5] = ["plane", "cylinder", "cone", "sphere", "torus"];
    let list = |v: &Value| -> Option<Vec<(Value, bool, f64, [f64; 3])>> {
        v.as_array()?.iter().map(|f| {
            let c = canonical_face(f)?;
            let plain = PLAIN.contains(&c["surface_type"].as_str()?);
            let (area, at) = (c["area"].as_f64().filter(|a| a.is_finite() && *a > 0.0)?, v3_of(&c["centroid"])?);
            Some((c, plain, area, at))
        }).collect()
    };
    let (wanted, candidates) = (list(reference)?, list(candidate)?);
    if wanted.is_empty() || wanted.len() > candidates.len() { return None; }
    let mut counts_as: Vec<usize> = (0..candidates.len()).collect();
    let mut left: Vec<_> = candidates.into_iter().enumerate().collect();
    // (the surface's own numbers: everything but the area, the centre and how the face is named)
    let surface = |f: &Value| {
        let mut f = f.clone();
        if let Some(o) = f.as_object_mut() { ["area", "centroid", "exact"].iter().for_each(|k| { o.remove(*k); }); }
        f
    };
    let like = |(f, plain, area, at): &(Value, bool, f64, [f64; 3]), (g, p, b, c): &(Value, bool, f64, [f64; 3])| {
        (area - b).abs() <= 1e-4 * area.max(*b) && dist3(at, c) <= tol
            && if *plain && *p { geometry_close(&surface(f), &surface(g), "", tol / REL) }
               else { ![f, g].iter().any(|x| x["surface_type"] == "plane" || x["surface_type"] == "cylinder") }
    };
    // Bodies that touch have faces in the same place. Which body is which is told by the faces
    // that have only one like, so that each face pairs within its own body.
    let (of_wanted, of_candidate) = (body_numbers(reference), body_numbers(candidate));
    let mut votes: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for (k, w) in wanted.iter().enumerate() {
        let mut found = left.iter().filter(|(_, c)| like(w, c));
        if let (Some((j, _)), None) = (found.next(), found.next()) {
            *votes.entry((of_wanted[k], of_candidate[*j])).or_default() += 1;
        }
    }
    let body_of = |body: usize| votes.range((body, 0)..=(body, usize::MAX)).max_by_key(|(_, n)| **n).map(|((_, c), _)| *c);
    let whole: Vec<Option<usize>> = wanted.iter().enumerate().map(|(n, w)| {
        let elsewhere = |j: usize| body_of(of_wanted[n]).is_some_and(|b| of_candidate[j] != b);
        let found = left.iter().enumerate().filter(|(_, (_, c))| like(w, c))
            .min_by(|x, y| elsewhere(x.1.0).cmp(&elsewhere(y.1.0)).then_with(|| dist3(&w.3, &x.1.1.3).total_cmp(&dist3(&w.3, &y.1.1.3))))
            .map(|(k, _)| k);
        found.map(|k| left.swap_remove(k).0)
    }).collect();
    // a face with no like may be two of the other's on the same surface: their areas together,
    // about the centre of both
    let pairing = wanted.iter().zip(whole).map(|((f, plain, area, at), found)| {
        if found.is_some() { return found; }
        let on: Vec<usize> = (0..left.len()).filter(|&k| *plain && left[k].1.1 && geometry_close(&surface(f), &surface(&left[k].1.0), "", tol / REL)).collect();
        let (i, j) = on.iter().flat_map(|&i| on.iter().filter(move |&&j| j > i).map(move |&j| (i, j))).find(|&(i, j)| {
            let ((b, c), (d, e)) = ((( left[i].1.2), left[i].1.3), (left[j].1.2, left[j].1.3));
            (area - (b + d)).abs() <= 1e-4 * area && dist3(at, &std::array::from_fn(|k| (c[k] * b + e[k] * d) / (b + d))) <= tol
        })?;
        let (second, first) = (left.swap_remove(j).0, left.swap_remove(i).0);
        counts_as[second] = first;
        Some(first)
    }).collect::<Option<Vec<_>>>()?;
    (left.iter().map(|(_, f)| f.2).sum::<f64>() <= slivers).then_some((pairing, counts_as))
}

/// Whether each two faces that pair (`faces_pair`) meet along as much edge in one solid as in the
/// other. The two may cut the same lines into pieces at other places (a closed edge begins
/// elsewhere, one edge is two), which `edges_pair` takes only a little of.
pub fn edges_total_alike(reference_faces: &Value, candidate_faces: &Value, reference: &Value, candidate: &Value, tol: f64) -> bool {
    let Some((pairing, counts_as)) = face_pairing(reference_faces, candidate_faces, tol, 0.0) else { return false };
    // (the total length, and the number of edges, between each two faces, by the candidate's numbers)
    let totals = |faces: &Value, edges: &Value, number: &dyn Fn(usize) -> Option<usize>| -> Option<BTreeMap<(usize, usize), (f64, usize)>> {
        let names: Vec<&str> = faces.as_array()?.iter().map(|f| f["name"].as_str().unwrap_or("")).collect();
        // (two bodies may name their faces alike: a name is looked for in the edge's own body)
        let (of_face, of_edge) = (body_numbers(faces), body_numbers(edges));
        let face = |side: &str, body: usize| {
            let found = |n: &str| {
                let mut like = names.iter().enumerate().filter(|(k, m)| **m == n && of_face[*k] == body);
                like.next().filter(|_| like.next().is_none()).map(|(k, _)| k)
            };
            // (an edge's own number follows its last face: `a|b~2`)
            found(side).or_else(|| side.rsplit_once('~').and_then(|(n, _)| found(n))).and_then(number)
        };
        let mut totals = BTreeMap::new();
        for (e, &body) in edges.as_array()?.iter().zip(&of_edge) {
            let name = e["name"].as_str().filter(|n| !n.is_empty())?;
            let Some((a, b)) = two_faces(name) else { continue };
            let (a, b) = (face(a, body)?, face(b, body)?);
            if a == b { continue; }      // a seam between two halves of one face
            let total: &mut (f64, usize) = totals.entry((a.min(b), a.max(b))).or_default();
            total.0 += e["length"].as_f64().filter(|l| l.is_finite())?;
            total.1 += 1;
        }
        Some(totals)
    };
    let (Some(a), Some(b)) = (
        totals(reference_faces, reference, &|k| pairing.get(k).copied()),
        totals(candidate_faces, candidate, &|k| counts_as.get(k).copied()),
    ) else { return false };
    !a.is_empty() && a.len() == b.len()
        && a.iter().all(|(k, (l, n))| b.get(k).is_some_and(|(m, o)| (l - m).abs() <= 2.0 * tol * (n.max(o) + 1) as f64 / 2.0))
}

/// Which body each entry of a list of faces or edges is of: each body's entries are numbered from
/// zero, one body after another.
/// `records` (a body's edges or faces), each saying which body's it is.
pub fn of_body(mut records: Vec<Value>, body: &Value) -> Vec<Value> {
    records.iter_mut().filter_map(Value::as_object_mut).for_each(|r| { r.insert("body".into(), body.clone()); });
    records
}

fn body_numbers(list: &Value) -> Vec<usize> {
    let mut body = 0;
    list.as_array().map_or(vec![], |l| l.iter().enumerate().map(|(k, x)| {
        body += usize::from(k > 0 && x["index"] == 0);
        body
    }).collect())
}

/// Whether the edges of the two lists are the same lines: each has its like in the other, and those
/// left over are as long together. Left over may be what no shape shows: where a closed edge begins,
/// a vertex more on an edge. An edge one face alone has is left out: a round face is slit there.
pub fn edges_pair(reference: &Value, candidate: &Value, tol: f64) -> bool {
    // (a closed edge lies where its centre is: it may start anywhere)
    let list = |v: &Value| -> Option<Vec<([[f64; 3]; 3], f64)>> {
        v.as_array()?.iter().filter(|e| e["name"].as_str().is_none_or(|n| n.is_empty() || between_faces(n))).map(|e| {
            let (s, m, t) = (v3_of(&e["start"])?, v3_of(&e["mid"])?, v3_of(&e["end"])?);
            let length = e["length"].as_f64().filter(|l| l.is_finite())?;
            let c = std::array::from_fn(|k| (s[k] + m[k]) / 2.0);
            Some((if dist3(&s, &t) < 1e-6 { [c; 3] } else { [s, m, t] }, length))
        }).collect()
    };
    let (Some(wanted), Some(mut left)) = (list(reference), list(candidate)) else { return false };
    if wanted.is_empty() || left.is_empty() { return false; }
    let near = |a: &[f64; 3], b: &[f64; 3]| dist3(a, b) <= tol;
    let mut over = Vec::new();
    for (w, l) in &wanted {
        let like = left.iter().position(|(c, m)| {
            (l - m).abs() <= 2.0 * tol && near(&w[1], &c[1])
                && (near(&w[0], &c[0]) && near(&w[2], &c[2]) || near(&w[0], &c[2]) && near(&w[2], &c[0]))
        });
        match like {
            Some(k) => { left.swap_remove(k); }
            None => over.push(*l),
        }
    }
    let n = over.len().max(left.len());
    n * 2 <= wanted.len() && (over.iter().sum::<f64>() - left.iter().map(|x| x.1).sum::<f64>()).abs() <= 2.0 * tol * (n + 1) as f64
}

/// Whether an edge's name joins two faces. A blend's own name, `blend(a|b)`, is of one face.
fn between_faces(name: &str) -> bool {
    two_faces(name).is_some()
}

/// The two faces an edge's name joins.
fn two_faces(name: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    let at = name.char_indices().find(|&(_, c)| {
        depth += i32::from(c == '(') - i32::from(c == ')');
        c == '|' && depth == 0
    })?.0;
    Some((&name[..at], &name[at + 1..]))
}

fn dist3(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
}

/// Metric agreement followed by actual geometric difference in both directions.
pub fn same_shape<E: Evaluator + ?Sized>(ev: &mut E, reference: &Value, candidate: &Value) -> bool {
    let Some(reference_eval) = ev.evaluate(reference) else { return false };
    let candidate_eval = ev.evaluate(candidate);
    let rel = shape_rel(reference, candidate);
    if !same_volume_within(candidate_eval.as_ref(), Some(&reference_eval), rel) {
        return false;
    }
    // An open shell has no volume to difference. Exact faces are still required.
    let Some(volume) = reference_eval.volume.filter(|v| *v != 0.0) else {
        return same_shape_by_faces(ev, reference, candidate);
    };
    if same_boundary(ev, reference, candidate) {
        return true;
    }
    if a_plane_apart(ev, reference, candidate) {
        return false;
    }
    let extra = ev.difference_volume(candidate, reference);
    let missing = ev.difference_volume(reference, candidate);
    if extra.is_some_and(|v| !v.is_finite()) || missing.is_some_and(|v| !v.is_finite()) {
        return false;
    }
    let tolerance = rel * volume.abs().max(1.0);
    if extra.is_some_and(|v| v.abs() > tolerance) || missing.is_some_and(|v| v.abs() > tolerance) {
        return false;   // a measured mismatch is never overridden by the inspection fallback
    }
    if extra.is_some() && missing.is_some() {
        return true;
    }
    same_shape_by_faces(ev, reference, candidate)
}

fn canonical_face(face: &Value) -> Option<Value> {
    let mut face = face.as_object()?.clone();
    face.remove("name");
    face.remove("index");
    // (what a body is called is the design's own)
    face.remove("body");
    // A point anywhere on a face's infinite surface is not a stable boundary measurement.
    face.remove("point");
    if let Some(cylinder) = face.get_mut("cylinder").and_then(Value::as_object_mut) {
        // Moving a cylinder's origin along its axis describes the same infinite surface.
        let axis = cylinder.get("axis")?.as_array()?.iter().map(Value::as_f64).collect::<Option<Vec<_>>>()?;
        let origin = cylinder.get("origin")?.as_array()?.iter().map(Value::as_f64).collect::<Option<Vec<_>>>()?;
        if axis.len() != 3 || origin.len() != 3 {
            return None;
        }
        let norm2 = axis.iter().map(|a| a * a).sum::<f64>();
        if !norm2.is_finite() || norm2 <= 1e-24 || origin.iter().any(|p| !p.is_finite()) {
            return None;
        }
        let along = axis.iter().zip(&origin).map(|(a, p)| a * p).sum::<f64>() / norm2;
        cylinder["origin"] = json!(origin.iter().zip(&axis).map(|(p, a)| p - along * a).collect::<Vec<_>>());
    }
    Some(Value::Object(face))
}

fn geometry_close(a: &Value, b: &Value, key: &str, scale: f64) -> bool {
    if matches!(key, "plane_normal" | "direction" | "undirected_direction") {
        if key == "plane_normal" && a.is_null() && b.is_null() { return true; }
        let (Some(a), Some(b)) = (v3_of(a), v3_of(b)) else { return false };
        let unit = |v: &[f64; 3]| (v.iter().map(|x| x * x).sum::<f64>() - 1.0).abs() <= 1e-4;
        if !unit(&a) || !unit(&b) { return false; }
        let close = |sign: f64| (0..3).all(|i| (a[i] - sign * b[i]).abs() <= 1e-6);
        // Compare both orientations directly so tiny components cannot choose the sign.
        return close(1.0) || (key != "direction" && close(-1.0));
    }
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            let (Some(a), Some(b)) = (a.as_f64(), b.as_f64()) else { return false };
            // Face inspection is approximate and uses the metric tolerance.
            // It cannot establish the Boolean volume-difference bound.
            let tolerance = REL * if key == "area" { a.abs().max(b.abs()).max(1.0) } else { scale };
            (a - b).abs() <= tolerance
        }
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| geometry_close(x, y, key, scale)),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, x)| b.get(k).is_some_and(|y| {
                let child = if k == "axis" { if matches!(key, "cylinder" | "torus") { "undirected_direction" } else { "direction" } } else { k };
                geometry_close(x, y, child, scale)
            }))
        }
        _ => a == b,
    }
}

/// Position-sensitive face geometry for hosts whose private evaluation permits only inspection.
/// Every saved face must match a distinct rebuilt face's inspected surface information, area and
/// centre. The host's `exact` flag describes its persistent face name. Missing face information
/// rejects the rebuild and this never falls back to totals alone.
pub fn check_shape_by_faces<E: Evaluator + ?Sized>(ev: &mut E, reference: &Value, candidate: &Value) -> Result<(), &'static str> {
    let (Some(a), Some(b)) = (ev.evaluate(candidate), ev.evaluate(reference)) else {
        return Err("face check: evaluation failed");
    };
    if !same(Some(&a), Some(&b)) || !same_volume(Some(&a), Some(&b)) {
        return Err("face check: measurements differ");
    }
    let scale = match (b.lo, b.hi) {
        (Some(lo), Some(hi)) => (0..3).map(|k| hi[k] - lo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0),
        _ => return Err("face check: no reference bounds"),
    };
    let (Some(reference_faces), Some(candidate_faces)) = (ev.faces(reference), ev.faces(candidate)) else {
        return Err("face check: inspection unavailable");
    };
    let (Some(reference_faces), Some(candidate_faces)) = (reference_faces.as_array(), candidate_faces.as_array()) else {
        return Err("face check: inspection did not return arrays");
    };
    if reference_faces.is_empty() || reference_faces.len() != candidate_faces.len() {
        return Err("face check: no faces or different face counts");
    }
    if reference_faces.iter().chain(candidate_faces).any(|f| !f["exact"].as_bool().unwrap_or(false)) {
        return Err("face check: a face has no exact name");
    }
    let Some(wanted) = reference_faces.iter().map(canonical_face).collect::<Option<Vec<_>>>() else {
        return Err("face check: invalid reference face");
    };
    let Some(mut remaining) = candidate_faces.iter().map(canonical_face).collect::<Option<Vec<_>>>() else {
        return Err("face check: invalid rebuilt face");
    };
    for face in wanted {
        let Some(index) = remaining.iter().position(|other| geometry_close(&face, other, "", scale)) else {
            return Err("face check: no matching rebuilt face");
        };
        remaining.remove(index);
    }
    Ok(())
}

pub fn same_shape_by_faces<E: Evaluator + ?Sized>(ev: &mut E, reference: &Value, candidate: &Value) -> bool {
    check_shape_by_faces(ev, reference, candidate).is_ok()
}

/// How far apart two evaluations are, for keeping the closest attempt.
pub fn gap(a: &Eval, b: &Eval) -> f64 {
    let (va, vb) = (a.volume.unwrap_or(0.0), b.volume.unwrap_or(0.0));
    let (aa, ab) = (a.area.unwrap_or(0.0), b.area.unwrap_or(0.0));
    (va - vb).abs() / vb.abs().max(1e-9) + (aa - ab).abs() / ab.abs().max(1e-9) + if a.errors.is_empty() { 0.0 } else { 1.0 }
}

/// Whether the tree is read whole: nothing TBD, every sketch on a plane with no problems, and a
/// feature that makes a solid.
pub fn fully_decoded(feats: &[Feature]) -> bool {
    if feats.is_empty() {
        return false;
    }
    if feats.iter().any(|f| f.kind == "tbd" || (!f.reason.is_empty() && f.kind != "absorbed")) {
        return false;
    }
    if feats.iter().any(|f| f.kind == "sketch" && f.sketch.as_ref().is_none_or(|s| s.planes.is_empty() || !s.problems.is_empty())) {
        return false;
    }
    // an import is a solid to build on when its body as imported is in the file
    if feats.iter().any(|f| f.kind == "import" && f.import_body.is_none()) {
        return false;
    }
    // sheet metal needs its settings before its first flange
    if feats.iter().any(|f| f.kind == "sheetbase") && !feats.iter().any(|f| f.kind == "sheetrule") {
        return false;
    }
    let solid = feats.iter().any(|f| ["boss", "cut", "revolve", "revcut", "sweep", "loft", "sheetbase"].contains(&f.kind.as_str()));
    // A source consisting of imported bodies and reference features is already decoded.
    solid || feats.iter().any(|f| f.kind == "import" && f.import_body.is_some())

}

/// Why a rebuild doesn't match, in the shape of a cause.
pub fn mismatch_signature(ours: Option<&Eval>, rf: Option<&Eval>) -> String {
    let Some(ours) = ours else { return "no build to compare".into() };
    if let Some(msg) = ours.errors.first() {
        let msg = msg.strip_prefix("not supported yet: ").unwrap_or(msg);
        return format!("does not build: {}", msg.split(". ").next().unwrap_or(""));
    }
    let (Some(ov), Some(r)) = (ours.volume.filter(|v| *v != 0.0), rf) else { return "no volume to compare".into() };
    let Some(rv) = r.volume.filter(|v| *v != 0.0) else { return "no volume to compare".into() };
    let dv = (ov - rv) / rv.abs();
    let da = match (ours.area, r.area.filter(|a| *a != 0.0)) {
        (Some(oa), Some(ra)) => (oa - ra) / ra.abs(),
        _ => 0.0,
    };
    let pct = |x: f64, d: usize| format!("{:+.*}%", d, x * 100.0);
    if dv.abs() <= REL && da.abs() > REL {
        return format!("same volume, area {}: a fillet or chamfer is missing or wrong", pct(da, 1));
    }
    if dv > REL {
        return format!("too much material ({}): a loop is an island, or a cut didn't take", pct(dv, 1));
    }
    if dv < -REL {
        return format!("too little material ({}): a feature is missing, or its direction is wrong", pct(dv, 1));
    }
    if let (Some(ol), Some(oh), Some(rl), Some(rh)) = (ours.lo, ours.hi, r.lo, r.hi) {
        let d: Vec<f64> = (0..3).map(|k| ol[k] - rl[k]).chain((0..3).map(|k| oh[k] - rh[k])).collect();
        if d.iter().any(|x| x.abs() > 0.1) {
            return format!("volume and area agree, the box doesn't: {} mm (lo, hi)", d.iter().map(|x| format!("{x:+.2}")).collect::<Vec<_>>().join(", "));
        }
        // the same solid but for where a feature sits: rounded or cut at the other end
        if let (Some(oc), Some(rc)) = (ours.com, r.com) {
            let size = (0..3).map(|k| rh[k] - rl[k]).fold(1.0, f64::max);
            if (0..3).any(|k| (oc[k] - rc[k]).abs() > REL * size) {
                return format!("volume, area and box agree, the centre of mass doesn't: {} mm (a feature at the other end)", (0..3).map(|k| format!("{:+.2}", oc[k] - rc[k])).collect::<Vec<_>>().join(", "));
            }
        }
    }
    // (the totals agree within REL; the shape is matched within SHAPE_REL, so show the gaps finer)
    format!("totals, box and centre of mass agree, the shape doesn't (it must match within 1e-5 of the volume): volume {}, area {}", pct(dv, 4), pct(da, 4))
}

#[cfg(test)]
mod tests {
    #[test]
    fn touching_faces_of_two_bodies_pair_within_their_own_body() {
        let face = |index: usize, x: f64, normal: f64| serde_json::json!({"index": index, "surface_type": "plane",
            "plane_normal": [normal, 0.0, 0.0], "area": 1.0, "centroid": [x, 0.0, 0.0]});
        // two bodies meeting at x = 0, listed with the touching face first in one and last in the other
        let reference = serde_json::json!([face(0, 0.0, 1.0), face(1, -1.0, 1.0), face(0, 0.0, 1.0), face(1, 1.0, 1.0)]);
        let candidate = serde_json::json!([face(0, 1.0, 1.0), face(1, 0.0, 1.0), face(0, -1.0, 1.0), face(1, 0.0, 1.0)]);
        let (pairing, _) = super::face_pairing(&reference, &candidate, 1e-3, 0.0).unwrap();
        assert_eq!(pairing, vec![3, 2, 1, 0]);
    }

    #[test]
    fn a_face_is_the_same_whatever_its_body_is_called() {
        let face = |body| serde_json::json!({"area": 1.0, "body": body});
        assert_eq!(super::canonical_face(&face("A")), super::canonical_face(&face("B")));
    }

    use super::*;
    use serde_json::json;
    use std::collections::VecDeque;

    #[test]
    fn evaluation_reports_sketch_and_parameter_failures_without_timeline_errors() {
        let result = eval_from(&json!({
            "timeline": [{"name": "Sketch1", "error": null}, {"name": "Sketch2", "error": "bad feature"}],
            "sketches": [{"name": "Sketch1", "status": "failed"}, {"name": "Sketch2", "status": "failed"},
                         {"name": "Sketch3", "status": "solved"}],
            "params": [{"name": "d", "error": "invalid expression"}]
        }));
        assert_eq!(result.failed, vec![1, 0]);
        assert_eq!(result.errors, vec!["bad feature", "Sketch1: sketch failed", "d: invalid expression"]);
    }

    #[test]
    fn imported_source_without_later_solid_features_is_decoded() {
        use crate::features::Feature;
        let mut imported = Feature::new("import", "Imported", 0, "Import");
        assert!(!fully_decoded(&[imported.clone()]));
        imported.import_body = Some(vec![1]);
        assert!(fully_decoded(&[imported.clone()]));
        let unresolved = Feature::new("tbd", "Unknown", 1, "Unknown");
        assert!(!fully_decoded(&[imported, unresolved]));
    }

    #[test]
    fn equal_totals_at_different_centres_are_rejected() {
        let a = Eval { volume: Some(24000.0), area: Some(7000.0), lo: Some([0.0; 3]),
            hi: Some([60.0, 40.0, 10.0]), com: Some([30.0, 20.0, 5.0]),
            bodies: vec!["body".into()], ..Default::default() };
        let b = Eval { com: Some([30.0, 20.0, 5.7]), ..a.clone() };
        assert!(same(Some(&a), Some(&a)));
        assert!(!same(Some(&a), Some(&b)));
        // (the centre of mass is all the bodies', each weighed by its volume: comparable with
        // more than one too)
        let multi_a = Eval { bodies: vec!["a".into(), "b".into()], ..a };
        let multi_b = Eval { bodies: multi_a.bodies.clone(), ..b };
        assert!(same(Some(&multi_a), Some(&multi_a)));
        assert!(!same(Some(&multi_a), Some(&multi_b)));
    }

    #[test]
    fn two_halves_of_one_round_face_pair_with_it() {
        let face = |area: f64, x: f64| json!({"surface_type": "cylinder", "cylinder": {"axis": [0.0, 0.0, 1.0], "origin": [0.0, 0.0, 0.0], "radius": 1.0},
                                              "area": area, "centroid": [x, 0.0, 0.0]});
        let whole = json!([face(3.0, 1.0)]);
        assert!(faces_pair(&whole, &json!([face(1.0, -0.5), face(2.0, 1.75)]), 0.01));
        // not two that aren't about its centre, nor with a face over
        assert!(!faces_pair(&whole, &json!([face(1.0, -0.5), face(2.0, 2.5)]), 0.01));
        assert!(!faces_pair(&whole, &json!([face(3.0, 1.0), face(2.0, 1.75)]), 0.01));
    }

    #[test]
    fn a_sliver_the_reference_lacks_is_allowed_but_a_small_face_is_not() {
        let face = |area: f64, x: f64| json!({"surface_type": "plane", "area": area, "centroid": [x, 0.0, 0.0],
            "plane": {"normal": [0.0, 0.0, 1.0], "origin": [0.0, 0.0, 0.0]}});
        let reference = json!([face(600.0, 0.0)]);
        assert!(pairs_but_slivers(&reference, &json!([face(600.0, 0.0), face(0.0025, 5.0)]), 0.01));
        assert!(!pairs_but_slivers(&reference, &json!([face(600.0, 0.0), face(0.5, 5.0)]), 0.01));
    }

    #[test]
    fn shape_differences_require_both_directions_within_tolerance() {
        assert!(!shape_differences_within(None, None, 1.0));
        assert!(!shape_differences_within(Some(0.0), None, 1000.0));
        assert!(shape_differences_within(Some(0.005), Some(0.005), 1000.0));
        assert!(!shape_differences_within(Some(2.0), Some(0.0), 1000.0));
        assert!(!shape_differences_within(Some(0.0), Some(-2.0), 1000.0));
        // (half a thousandth of the volume each way is a small feature somewhere else, not rounding)
        assert!(!shape_differences_within(Some(0.5), Some(0.5), 1000.0));
    }

    #[derive(Default)]
    struct DifferenceEval {
        differences: VecDeque<Option<f64>>,
        calls: Vec<String>,
    }

    impl Evaluator for DifferenceEval {
        fn evaluate(&mut self, _design: &Value) -> Option<Eval> {
            Some(Eval { volume: Some(1000.0), ..Default::default() })
        }
        fn edges(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn faces(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn difference_volume(&mut self, target: &Value, tool: &Value) -> Option<f64> {
            self.calls.push(format!("{}-{}", target["id"].as_str().unwrap(), tool["id"].as_str().unwrap()));
            self.differences.pop_front().unwrap_or(None)
        }
        fn now(&self) -> f64 { 0.0 }
    }

    #[test]
    fn a_plane_on_no_face_of_the_other_tells_two_solids_apart() {
        let face = |z: f64| json!({"surface_type": "plane", "plane_normal": [0.0, 0.0, 1.0], "point": [0.0, 0.0, z], "area": 3.0, "centroid": [0.0, 0.0, z]});
        let (a, b) = (json!([face(0.0), face(9.5)]), json!([face(0.0), face(11.5)]));
        assert!(planes_apart(&a, &b, 0.25));
        assert!(!planes_apart(&a, &a, 0.25));
        // (within the allowed volume, or a free-form face that could be the plane: no answer)
        assert!(!planes_apart(&a, &b, 10.0));
        let flat = json!([face(0.0), {"surface_type": "spline", "area": 3.0, "centroid": [0.0, 0.0, 9.5]}]);
        assert!(!planes_apart(&a, &flat, 0.25));
    }

    #[test]
    fn same_shape_checks_candidate_minus_reference_then_the_reverse() {
        let mut ev = DifferenceEval { differences: VecDeque::from([Some(0.0), Some(0.0)]), ..Default::default() };
        assert!(same_shape(&mut ev, &json!({"id": "reference"}), &json!({"id": "candidate"})));
        assert_eq!(ev.calls, ["candidate-reference", "reference-candidate"]);
    }

    #[test]
    fn face_geometry_is_position_sensitive_but_ignores_surface_orientation() {
        let face = json!({"name": "F1", "index": 1, "point": [5.0, 5.0, 0.0], "area": 100.0,
                          "centroid": [0.0, 0.0, 0.0], "plane_normal": [0.0, 0.0, -1.0], "exact": true});
        let mut equivalent = face.clone();
        equivalent["name"] = json!("another name");
        equivalent["index"] = json!(7);
        equivalent["point"] = json!([20.0, 20.0, 0.0]);
        equivalent["plane_normal"] = json!([0.0, 0.0, 1.0]);
        let mut shifted = face.clone();
        shifted["centroid"] = json!([0.0, 0.0, 20.0]);
        let (a, b, c) = (canonical_face(&face).unwrap(), canonical_face(&equivalent).unwrap(), canonical_face(&shifted).unwrap());
        assert!(geometry_close(&a, &b, "", 100.0));
        assert!(!geometry_close(&a, &c, "", 100.0));
    }

    #[test]
    fn torus_axis_is_undirected_but_cone_axis_and_surface_position_are_directed() {
        let torus = json!({"surface_type": "torus", "area": 20.0, "centroid": [2.0, 3.0, 4.0], "exact": true,
                           "torus": {"axis": [0.0, 1.0, 0.0], "center": [2.0, 3.0, 4.0], "major": 5.0, "minor": 1.0}});
        let mut reversed = torus.clone();
        reversed["torus"]["axis"] = json!([0.0, -1.0, 0.0]);
        let mut displaced = reversed.clone();
        displaced["torus"]["center"] = json!([2.0, 3.5, 4.0]);
        let canonical = |face: &Value| canonical_face(face).unwrap();
        assert!(geometry_close(&canonical(&torus), &canonical(&reversed), "", 10.0));
        assert!(!geometry_close(&canonical(&torus), &canonical(&displaced), "", 10.0));
        let cone = json!({"surface_type": "cone", "cone": {"axis": [0.0, 1.0, 0.0], "apex": [0.0, 0.0, 0.0], "half_angle_deg": 30.0}});
        let mut other_nappe = cone.clone();
        other_nappe["cone"]["axis"] = json!([0.0, -1.0, 0.0]);
        assert!(!geometry_close(&canonical(&cone), &canonical(&other_nappe), "", 10.0));
    }

    #[test]
    fn face_normals_ignore_orientation_without_using_coordinate_signs() {
        let a = json!({"surface_type": "plane", "plane_normal": [-1.54e-11, 0.952424147199, -0.304775727104]});
        let b = json!({"surface_type": "plane", "plane_normal": [0.0, 0.952424147199, -0.304775727104]});
        let reversed = json!({"surface_type": "plane", "plane_normal": [0.0, -0.952424147199, 0.304775727104]});
        assert!(geometry_close(&a, &b, "", 1000.0));
        assert!(geometry_close(&a, &reversed, "", 1000.0));
        let tilted = json!({"surface_type": "plane", "plane_normal": [0.0, 0.952120, -0.305724]});
        assert!(!geometry_close(&a, &tilted, "", 1000.0));
        assert!(!geometry_close(&json!([0.0, 0.0, 0.0]), &json!([0.0, 0.0, 0.0]), "plane_normal", 1000.0));
        assert!(!geometry_close(&json!([0.0, 0.0]), &json!([0.0, 0.0]), "plane_normal", 1000.0));
    }

    #[test]
    fn cylinder_axis_projection_is_independent_of_direction_and_origin() {
        let a = json!({"surface_type": "cylinder", "cylinder": {"axis": [0.0, 1.0, 0.0], "origin": [3.0, 4.0, 5.0], "radius": 2.0}});
        let b = json!({"surface_type": "cylinder", "cylinder": {"axis": [0.0, -1.0, 0.0], "origin": [3.0, -9.0, 5.0], "radius": 2.0}});
        assert!(geometry_close(&canonical_face(&a).unwrap(), &canonical_face(&b).unwrap(), "", 100.0));
        let mut invalid = a.clone(); invalid["cylinder"]["axis"] = json!([0.0, 0.0, 0.0]);
        assert!(canonical_face(&invalid).is_none());
    }

    #[test]
    fn same_shape_rejects_a_small_feature_the_differences_leave() {
        // (a slot missing from a large part: equal totals within 0.1 %, but the slot is left over)
        let mut ev = DifferenceEval { differences: VecDeque::from([Some(0.0), Some(0.5)]), ..Default::default() };
        assert!(!same_shape(&mut ev, &json!({"id": "reference"}), &json!({"id": "candidate"})));
        let mut ev = DifferenceEval { differences: VecDeque::from([Some(1e-4), Some(1e-4)]), ..Default::default() };
        assert!(same_shape(&mut ev, &json!({"id": "reference"}), &json!({"id": "candidate"})));
    }

    #[test]
    fn volumes_agree_within_the_shape_tolerance_only() {
        let v = |x: f64| Eval { volume: Some(x), ..Default::default() };
        assert!(same_volume(Some(&v(100_000.0)), Some(&v(100_000.5))));
        assert!(!same_volume(Some(&v(100_000.0)), Some(&v(100_004.0))));
        assert!(!same_volume(None, Some(&v(1.0))));
        let shell = Eval { volume: None, ..Default::default() };
        assert!(same_volume(Some(&shell), Some(&shell)));
        assert!(same_volume(Some(&v(0.0)), Some(&shell)));
        assert!(!same_volume(Some(&v(0.000001)), Some(&shell)));
    }

    /// A rebuild 2e-5 short whose totals, box and centre agree failed on its shape: the note says
    /// so, with the gap to four places, not "not within 0.1 %" at +0.00 %.
    #[test]
    fn mismatch_within_the_totals_names_the_shape() {
        let e = |volume: f64| Eval {
            volume: Some(volume),
            area: Some(6_000.0),
            lo: Some([0.0, 0.0, 0.0]),
            hi: Some([100.0, 50.0, 20.0]),
            com: Some([50.0, 25.0, 10.0]),
            ..Default::default()
        };
        let note = mismatch_signature(Some(&e(99_998.0)), Some(&e(100_000.0)));
        assert!(note.starts_with("totals, box and centre of mass agree, the shape doesn't"), "{note}");
        assert!(note.contains("volume -0.0020%, area +0.0000%"), "{note}");
    }

    #[test]
    fn shape_rejects_inconsistent_volumes_even_when_booleans_report_zero() {
        struct Inconsistent;
        impl Evaluator for Inconsistent {
            fn evaluate(&mut self, d: &Value) -> Option<Eval> {
                Some(Eval { volume: Some(if d["id"] == "reference" { 1000.0 } else { 999.0 }), ..Default::default() })
            }
            fn edges(&mut self, _: &Value) -> Option<Value> { None }
            fn faces(&mut self, _: &Value) -> Option<Value> { None }
            fn difference_volume(&mut self, _: &Value, _: &Value) -> Option<f64> { Some(0.0) }
            fn now(&self) -> f64 { 0.0 }
        }
        assert!(!same_shape(&mut Inconsistent, &json!({"id": "reference"}), &json!({"id": "candidate"})));
    }

    #[test]
    fn face_comparison_rejects_displaced_faces() {
        let face = json!({"area": 100.0, "centroid": [5.0, 5.0, 0.0], "plane_normal": [0.0, 0.0, 1.0]});
        let mut shifted = face.clone();
        shifted["centroid"] = json!([5.1, 5.0, 0.0]);
        assert!(geometry_close(&face, &face, "", 10.0));
        assert!(!geometry_close(&face, &shifted, "", 10.0));
    }

    #[test]
    fn same_shape_rejects_a_failed_difference() {
        let mut ev = DifferenceEval { differences: VecDeque::from([None, Some(0.0)]), ..Default::default() };
        assert!(!same_shape(&mut ev, &json!({"id": "reference"}), &json!({"id": "candidate"})));
        assert_eq!(ev.calls.len(), 2);
    }
}

#[cfg(test)]
mod same_tests {
    use super::{eval_from, same};
    use serde_json::json;

    #[test]
    fn aggregate_centres_and_open_shells_are_checked() {
        let body = json!({"total": {"volume_mm3": 4, "area_mm2": 8}, "bodies": [
            {"name": "a", "volume_mm3": 3, "center_of_mass": [0, 0, 0], "bbox": {"min": [0, 0, 0], "max": [8, 4, 2]}},
            {"name": "b", "volume_mm3": 1, "center_of_mass": [8, 4, 0]}
        ]});
        let solid = eval_from(&body);
        assert_eq!(solid.com, Some([2.0, 1.0, 0.0]));
        let mut shifted = solid.clone();
        shifted.com = Some([4.0, 1.0, 0.0]);
        assert!(!same(Some(&solid), Some(&shifted)));
        let mut shell = solid.clone();
        shell.volume = Some(0.0);
        assert!(same(Some(&shell), Some(&shell)));
        assert!(!same(Some(&shell), Some(&solid)));
        assert!(!same(Some(&solid), Some(&shell)));
    }

    #[test]
    fn centre_of_mass_tells_two_ends_apart() {
        let body = |cx: f64| json!({"total": {"volume_mm3": 1000.0, "area_mm2": 600.0}, "bodies": [{"bbox": {"min": [0, 0, 0], "max": [100, 10, 10]}, "center_of_mass": [cx, 5, 5], "volume_mm3": 1000.0}], "timeline": []});
        let (a, b, c) = (eval_from(&body(50.0)), eval_from(&body(50.05)), eval_from(&body(51.0)));
        assert!(same(Some(&a), Some(&b)));
        assert!(!same(Some(&a), Some(&c)));
    }
}
