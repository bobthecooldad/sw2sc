//! The rebuild search (port of `rebuild`, `_search`, `_sequential`, `_with_fillets`,
//! `_mirror_planes` and `_prefix` in `sw2sc/verify.py`).
//!
//! Python's generators become a recursive `step` that hands each complete design to a sink; the
//! sink judges it and says whether to stop.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::design::{self, design, Choices, Picks};
use crate::features::planes::{cross, dot};
use crate::features::read::ANGLE_RECORDED;
use crate::features::{DraftRecord, Feature, Sketch};

use crate::features::extrudeends;
use crate::fillets::{self, Amap};
use crate::pyfmt::{g, repr, round};
use crate::verify::{fully_decoded, gap, same, same_volume_within, shape_rel, Eval, Evaluator, MAX_FILLET_CHOICES, REL, SAME, TIME_BUDGET};

pub const MAX_TRIES: usize = 120;

fn extrude_ops(f: &Feature, first: bool) -> Vec<Option<&'static str>> {
    // A conflicting name may identify the intended operation. Keep the class as a fallback.
    match (f.alt_kind.as_deref(), first) {
        (Some("boss"), false) => vec![Some("join"), None],
        (Some("cut"), false) => vec![Some("cut"), None],
        _ => vec![None],
    }
}

fn can_keep_unchanged_extrude(kind: &str, operation: Option<&str>) -> bool {
    operation == Some("join") || (operation.is_none() && kind == "boss")
}

/// Recorded frames of a profile not used by any earlier operation. Changing
/// a shared profile would invalidate the prefix already built from it.
fn profile_plane_alternatives(feats: &[Feature], f: &Feature, planes: &HashMap<String, usize>) -> Vec<usize> {
    let Some(profile) = f.profile.as_ref() else { return vec![]; };
    let Some(at) = feats.iter().position(|g| g.name == f.name) else { return vec![]; };
    if feats[..at].iter().filter(|g| g.kind != "sketch")
        .any(|g| g.profile.as_ref() == Some(profile) || g.path.as_ref() == Some(profile)) {
        return vec![];
    }
    let Some(sk) = feats.iter().find(|g| g.name == *profile && g.kind == "sketch").and_then(|g| g.sketch.as_ref()) else { return vec![]; };
    let current = planes.get(profile).copied().unwrap_or(0);
    (0..sk.planes.len()).filter(|&i| i != current).collect()
}

/// A Hole Wizard slot can lie outside the body and cut nothing. Its other ways go first: one that cuts
/// nothing may be on the wrong plane.
fn may_cut_nothing(f: &Feature, operation: Option<&str>) -> bool {
    // (and a cut through all the file records, which later features may have left nothing to take)
    f.kind == "cut" && (f.cls == "moHoleWzd_c" || f.end_type == Some(1)) && operation != Some("join")
}

fn extrude_unchanged(before: f64, after: f64, kind: &str, operation: Option<&str>) -> bool {
    // A small cut can matter in a large body. Check cuts at numerical precision.
    let tolerance = if can_keep_unchanged_extrude(kind, operation) { SAME } else { 1e-10 };
    (after - before).abs() <= tolerance * before.abs().max(1.0)
}

/// Candidate placements from distinct sketch points and their recorded flags.
fn hole_point_sets(sk: &Sketch) -> Vec<BTreeSet<u32>> {
    let distinct = |mut ids: Vec<u32>| -> BTreeSet<u32> {
        ids.sort();
        let mut uniq: Vec<((i64, i64), u32)> = Vec::new();
        for pid in ids {
            let (u, v) = sk.points[&pid];
            let key = ((round(u, 9) * 1e9).round() as i64, (round(v, 9) * 1e9).round() as i64);
            if !uniq.iter().any(|x| x.0 == key) { uniq.push((key, pid)); }
        }
        uniq.iter().map(|x| x.1).collect()
    };
    let keep = distinct(sk.points.keys().copied().collect());
    let flag = |p: &u32| sk.point_flags.get(p).copied();
    let recorded: BTreeSet<u32> = keep.iter().filter(|p| flag(p).unwrap_or(0) != 0).copied().collect();
    let away: BTreeSet<u32> = recorded.iter().filter(|p| {
        let (u, v) = sk.points[*p];
        round(u, 9) != 0.0 || round(v, 9) != 0.0
    }).copied().collect();
    // The points the record itself marks as placed by the user come before every guess.
    let mut candidates = vec![distinct(sk.placed_points.iter().copied().filter(|p| sk.points.contains_key(p)).collect())];
    // Higher flags sometimes accompany an unflagged or flagged origin. Try the
    // multiple recorded non-origin placements first and retain the other candidates.
    if away.len() >= 2 && keep.iter().any(|p| flag(p).unwrap_or(0) > 2) {
        candidates.push(away);
    }
    candidates.extend([
        keep.iter().filter(|p| flag(p) == Some(2)).copied().collect(),
        keep.iter().filter(|p| matches!(flag(p), Some(1) | Some(2))).copied().collect(),
        keep.iter().filter(|p| flag(p) == Some(1)).copied().collect(),
        keep.clone(),
        // A sketch may also contain an unflagged origin. The rebuild checks this candidate.
        recorded,
    ]);
    let mut sets = Vec::new();
    for s in candidates {
        if !s.is_empty() && !sets.contains(&s) { sets.push(s); }
    }
    sets
}

use crate::design::both_ways_spans;

/// How the search went, for the import report.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub reference: Option<Eval>,
    /// The closest candidate evaluated.
    pub closest: Option<Eval>,
    pub tries: usize,
    pub timed_out: bool,
    /// The search stopped early: a feature SolidCraft refused as not supported yet, every way it
    /// was tried (`feature: SolidCraft's message`).
    pub gave_up: Option<String>,
    /// Where the search got no further, where it found no match: the furthest feature it tried
    /// and what became of it (`feature (kind): why`).
    pub stuck: Option<String>,
    /// The feature SolidCraft refused most often as not supported yet, where the search built
    /// whole designs but none matched (`feature (kind): refused n× (message)`): a way it may
    /// have built that the part needs.
    pub refused: Option<String>,
    /// The design, as it is delivered (`Placing`), that passed the whole check against the
    /// reference: that very design needs no second check.
    pub checked: Option<Value>,
    /// The design is kept with a round that differs from the part by this volume (mm3): the user
    /// ticked the option that allows it (`verify::close_round`).
    pub close_round: Option<f64>,
    /// The design that came to `closest`, for `turn_to_faces`.
    pub closest_design: Option<Value>,
    /// The rounds and chamfers the design keeps suppressed because SolidCraft can't build them
    /// (name, SolidCraft's message): it is the part but for those (`left_out`), never a match.
    pub left_out: Vec<(String, String)>,
    /// Where nothing matched and the user asked for it (`Evaluator::keep_partial`).
    pub partial: Option<Partial>,
    /// Why the part's own solid can't be compared with any tree.
    pub not_compared: Option<String>,
}

/// The tree as far as it builds. It is not the part's shape, and is never reported as a match.
#[derive(Clone, Debug)]
pub struct Partial {
    pub design: Value,
    /// Features in the tree, suppressed (name, why).
    pub suppressed: Vec<(String, String)>,
    /// Features that couldn't be written into the tree at all (name, why).
    pub missing: Vec<(String, String)>,
    /// Rounds and chamfers that build only without one of the edges SolidWorks names.
    pub short: Vec<String>,
}

/// The share of the time the search has where a partial tree is wanted: the rest builds it.
const PARTIAL_SEARCH_SHARE: f64 = 0.65;

/// Turns a design the search made into the one that is delivered: numbered after the part's own
/// features, in its component.
pub type Placing<'a> = &'a dyn Fn(&Value, &[Feature]) -> Value;

/// How often a feature may be refused as "not supported yet", never once building, before the
/// search stops: past that, its other ways won't build either, and the part keeps its solid
/// without waiting out the whole budget.
const UNSUPPORTED_LIMIT: usize = 40;

/// The evaluator as the search uses it: past the time budget it evaluates nothing more, so the
/// loops still running end at once instead of trying every remaining option.
struct Timed<'a> {
    inner: &'a mut dyn Evaluator,
    /// (shared with the search, which puts it off while it gets further: `Ctx::further`)
    deadline: std::rc::Rc<std::cell::Cell<f64>>,
    /// What each design (by its text) evaluated to, and its edges and faces: the search builds
    /// the same partial design again for every way of the features after it.
    seen: HashMap<(u8, u64), Option<Value>>,
    evals: HashMap<u64, Option<Eval>>,
    /// The designs built last without an error, the newest at the end (`built`).
    built: Vec<Value>,
    /// The designs `shape_matches` told from the part.
    unlike: HashSet<u64>,
    hits: usize,
    misses: usize,
}

fn key_of(design: &Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    design.to_string().hash(&mut h);
    h.finish()
}

/// How many of the designs built last are kept for `Timed::built`.
const BUILT: usize = 8;

impl Timed<'_> {
    /// The design to ask for `design`'s edges and faces: one built just before that has the same
    /// solid, `design` having only sketches more. (With every later sketch in it, as a design
    /// waiting for a feature's edges is written, SolidCraft would build that solid once more.)
    fn built(&self, design: &Value) -> Value {
        self.built.iter().rev().find(|b| only_sketches_more(b, design)).unwrap_or(design).clone()
    }

    fn cached(&mut self, what: u8, design: &Value, f: impl FnOnce(&mut dyn Evaluator, &Value) -> Option<Value>) -> Option<Value> {
        if design.is_null() || self.inner.now() > self.deadline.get() || self.inner.out_of_time() {
            return None;
        }
        let k = (what, key_of(design));
        if let Some(v) = self.seen.get(&k) {
            self.hits += 1;
            return v.clone();
        }
        self.misses += 1;
        let v = f(self.inner, design);
        self.seen.insert(k, v.clone());
        v
    }
}

impl Evaluator for Timed<'_> {
    fn keep_partial(&self) -> bool { self.inner.keep_partial() }
    fn evaluate(&mut self, design: &Value) -> Option<Eval> {
        if design.is_null() || self.inner.now() > self.deadline.get() || self.inner.out_of_time() {
            return None;
        }
        let k = key_of(design);
        if let Some(e) = self.evals.get(&k) {
            self.hits += 1;
            return e.clone();
        }
        self.misses += 1;
        let e = self.inner.evaluate(design);
        if e.as_ref().is_some_and(|e| e.errors.is_empty()) {
            if self.built.len() == BUILT { self.built.remove(0); }
            self.built.push(design.clone());
        }
        self.evals.insert(k, e.clone());
        e
    }
    fn edges(&mut self, design: &Value) -> Option<Value> {
        let design = self.built(design);
        self.cached(1, &design, |ev, d| ev.edges(d))
    }
    fn faces(&mut self, design: &Value) -> Option<Value> {
        let design = self.built(design);
        self.cached(2, &design, |ev, d| ev.faces(d))
    }
    fn difference_volume(&mut self, target: &Value, tool: &Value) -> Option<f64> {
        if self.inner.now() > self.deadline.get() || self.inner.out_of_time() { None } else { self.inner.difference_volume(target, tool) }
    }
    fn difference_pieces(&mut self, target: &Value, tool: &Value) -> Option<Vec<crate::left_out::Piece>> {
        if self.inner.now() > self.deadline.get() || self.inner.out_of_time() { None } else { self.inner.difference_pieces(target, tool) }
    }
    fn shape_matches(&mut self, reference: &Value, candidate: &Value) -> bool {
        if self.inner.now() > self.deadline.get() || self.inner.out_of_time() {
            return false;
        }
        // (a design found not to be the part isn't cut from it again in another pass)
        let k = key_of(candidate);
        if self.unlike.contains(&k) {
            return false;
        }
        let same = self.inner.shape_matches(reference, candidate);
        if !same { self.unlike.insert(k); }
        same
    }
    fn has_evaluated(&self, design: &Value) -> bool {
        self.evals.contains_key(&key_of(design))
    }
    fn may_overrun(&self) -> bool {
        self.inner.may_overrun()
    }
    fn now(&self) -> f64 {
        self.inner.now()
    }
    fn out_of_time(&self) -> bool {
        self.inner.now() > self.deadline.get() || self.inner.out_of_time()
    }
}

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        if std::env::var_os("SW2SC_TRACE").is_some() {
            eprintln!("trace: evaluations: {} from the cache, {} by SolidCraft", self.hits, self.misses);
        }
    }
}

struct Ctx<'a> {
    name: String,
    feats: &'a mut Vec<Feature>,
    planes: HashMap<String, usize>,
    constraints: bool,
    dimensions_only: bool,
    ev: &'a mut dyn Evaluator,
    placing: Option<Placing<'a>>,
    rf: Option<Eval>,
    deadline: std::rc::Rc<std::cell::Cell<f64>>,
    /// How far the deadline may be put off.
    last_deadline: f64,
    out: Outcome,
    /// The box check's second pass: a partial build may lie outside the part's box when a cut
    /// still to come could trim it (an imported blank wider than the part).
    relax_box: bool,
    /// The strict pass stopped such a build, so the second pass is worth running.
    box_blocked: bool,
    /// Per feature: how often SolidCraft refused it as not supported yet, how often it built.
    unsupported: HashMap<String, (usize, usize)>,
    /// How far the sequential build got: the index in `feats` of the furthest feature it tried
    /// (`feats.len()` once it made a whole design).
    reach: Option<usize>,
    /// The furthest feature any build got to (`reach` over the whole search).
    deepest: usize,
    /// Per feature: the errors SolidCraft gave it, by message, and how often it built.
    fails: HashMap<String, (HashMap<String, usize>, usize)>,
    /// The part's own solid, as the rebuild is checked against it.
    reference: Value,
    /// The planes of its flat faces (unit normal, distance from the origin in mm), once looked up.
    /// The faces of the part's own solid, once asked.
    ref_faces: Option<Vec<Value>>,
    /// Whether each step's ways are ranked by the surfaces they leave (`surfaces_off`), the last
    /// thing tried.
    by_surfaces: bool,
    ref_planes: Option<Vec<([f64; 3], f64)>>,
    /// The searches from a step on that failed, by all they had to go on but the solid itself
    /// (`going_on_from`): each solid's design, its `solid_key` once asked for, and the `reach`.
    dead_ends: HashMap<String, Vec<(Value, Option<String>, Option<usize>)>>,
    /// `planes_missed` per partial build already asked (the search comes back to the same ones).
    missed: HashMap<String, usize>,
    /// The edges of the part's own solid (start, end, mm), once looked up.
    ref_edges: Option<Vec<([f64; 3], [f64; 3], [f64; 3])>>,
    /// Recorded lengths corresponding to the reference edges, in mm.
    ref_edge_lengths: Vec<Option<f64>>,
    /// Cuts SolidCraft refuses on sheet metal only are tried on a solid copy of the sheet
    /// (`on_solid`): only in a second pass, after the search without them (the copies cost the
    /// search more than they give: the first way that builds on the sheet is the better one).
    solid: bool,
    /// A cut was so refused in the first pass.
    solid_wanted: bool,
    /// When the first pass ends where a cut was so refused, to leave the second its time (it
    /// takes longer for each feature, and mostly goes further).
    first_until: f64,
    /// When the search last got a feature further, and how long the first pass goes on after
    /// that once a cut was so refused.
    deep_at: f64,
    patience: f64,
    /// Profiles the kernel found no closed region in (`profile_key`), in this constraint mode.
    unclosed: HashSet<String>,
    /// The features whose picked regions SolidCraft knows only by their curves, without sides.
    by_curves: HashSet<String>,
    /// The extrusions some way of whose profile did not fail so, in this constraint mode.
    closed: HashSet<String>,
    /// An extrusion no way of whose profile closes, whatever was built before it: this constraint
    /// mode can't make the part.
    hopeless: Option<String>,
    /// The rounds and chamfers this search leaves out (`Outcome::left_out`).
    left_out: Vec<(String, String)>,
    /// The edge sets each of them may be on, as the search last found them.
    left_out_sets: HashMap<String, Vec<Value>>,
    keep_partial: bool,
    best: Option<Best>,
    /// The design accepted in place of the one judged (`only_rounds_differ`).
    instead: Option<Value>,
    /// How many designs may still be tried with a sketch turned (`turned_back`), and whether one is.
    turns: u8,
    /// Cuts and bosses that may still be turned round for where the mass sits (`mass_placed`).
    flips: u8,
    /// Designs the shape check has turned down, not to be compared a second time.
    refused: HashSet<String>,
    turning: bool,
    /// When the search stops at a round or chamfer SolidCraft refuses every time, to leave the
    /// search without it its time.
    refused_until: f64,
}

/// The sketch an extrusion's profile comes from as these choices draw it. Whether it closes
/// depends on nothing else: not on its plane, its direction, its ends or the solid before it.
fn profile_key(f: &Feature, choices: &Choices, picks: &Picks) -> String {
    let profile = format!(":{}", f.profile.as_deref().unwrap_or(""));
    let own = ["drop", "thin", "outer"].map(|k| format!("{k}:{}", f.name));
    let mut parts: Vec<String> = picks.v.iter().filter(|(k, _)| k.ends_with(&profile) || own.contains(k)).map(|(k, v)| format!("{k}={v}")).collect();
    parts.extend(choices.iter().filter(|(k, _)| k.starts_with("arcs:") && k.ends_with(&profile)).map(|(k, v)| format!("{k}={v}")));
    parts.sort();
    format!("{}{profile}|{}", f.name, parts.join("|"))
}

/// Whether SolidCraft found no closed region in this profile.
fn never_closes(f: &Feature, r: &Eval) -> bool {
    f.profile.as_ref().is_some_and(|p| r.errors.iter().any(|e| e.starts_with(&format!("{p} has no closed profiles"))))
}

/// Whether SolidCraft has no region with the sides this profile gives: it knows some by their curves alone.
fn sides_unknown(f: &Feature, r: &Eval) -> bool {
    f.regions.is_some() && r.errors.iter().any(|e| {
        ["inside", "outside", "left of", "right of", "both sides of"].iter().any(|side| e.starts_with(&format!("unknown profile {side} `")))
    })
}

/// Whether the two agree in volume, area and box but not in where their mass sits.
fn elsewhere(a: &Eval, b: &Eval) -> bool {
    let moved = Eval { com: b.com, ..a.clone() };
    a.com.is_some() && b.com.is_some() && !same(Some(a), Some(b)) && same(Some(&moved), Some(b))
}

/// `mass_placed` is tried this often in one search.
const MASS_FLIPS: u8 = 3;

/// How far apart two centres of mass lie (mm).
fn com_apart(a: &Eval, b: &Eval) -> Option<f64> {
    let (a, b) = (a.com?, b.com?);
    Some((0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt())
}

/// The design with the direction of one blind extrusion reversed, for each such extrusion.
fn one_way_reversed(d: &Value) -> Vec<Value> {
    let Some(features) = d["features"].as_array() else { return vec![] };
    features.iter().enumerate().filter_map(|(i, f)| {
        let extent = &f["extent"];
        if f["type"] != "extrude" || extent["through_all"] == true || !extent["to"].is_null() || !extent["distance2"].is_null() {
            return None;
        }
        let other = match extent["direction"].as_str()? {
            "positive" => "negative",
            "negative" => "positive",
            _ => return None,
        };
        let mut t = d.clone();
        t["features"][i]["extent"]["direction"] = json!(other);
        Some(t)
    }).collect()
}

/// The design with one sketch on a plane turned half round its normal, and the same with one of
/// the extrusions from that sketch on reversed.
fn turns_of(d: &Value) -> Vec<Value> {
    let Some(features) = d["features"].as_array() else { return vec![] };
    let turned = |v: &Value| json!(v.as_array().map_or(vec![], |a| a.iter().map(|c| c.as_f64().map_or(0.0, |x| 0.0 - x)).collect::<Vec<_>>()));
    let other = |i: usize| match features[i]["extent"]["direction"].as_str() {
        Some("positive") => Some("negative"),
        Some("negative") => Some("positive"),
        _ => None,
    };
    let mut alone = Vec::new();
    let mut with = Vec::new();
    for (k, f) in features.iter().enumerate().rev() {
        if f["type"] != "sketch" || f["plane"]["type"] != "custom" {
            continue;
        }
        let mut t = d.clone();
        let plane = &mut t["features"][k]["plane"]["plane"];
        for axis in ["x_dir", "y_dir"] {
            plane[axis] = turned(&plane[axis]);
        }
        for i in (k + 1..features.len()).rev() {
            if let Some(way) = other(i) {
                let mut u = t.clone();
                u["features"][i]["extent"]["direction"] = json!(way);
                with.push(u);
            }
        }
        alone.push(t);
    }
    alone.extend(with);
    alone
}

/// A face's surface, whatever way it faces along an axis: a plane by its normal and place along
/// it, a cylinder by its axis line and radius, anything else by where it lies.
fn surface_of(f: &Value) -> String {
    let three = |v: &Value| [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0));
    let r = |x: f64| (x * 20.0).round() as i64;
    let kind = f["surface_type"].as_str().unwrap_or("");
    if kind == "plane" {
        let (n, p) = (three(&f["plane_normal"]), three(&f["point"]));
        return format!("P {:?} {}", n.map(r), r(dot(&n, &p)));
    }
    if f["cylinder"].is_object() {
        let (mut a, o) = (three(&f["cylinder"]["axis"]), three(&f["cylinder"]["origin"]));
        if a.iter().find(|c| c.abs() > 1e-6).is_some_and(|c| *c < 0.0) {
            a = a.map(|c| -c);
        }
        let along = dot(&a, &o);
        let foot = [0, 1, 2].map(|i| r(o[i] - along * a[i]));
        return format!("C {:?} {foot:?} {}", a.map(r), r(f["cylinder"]["radius"].as_f64().unwrap_or(0.0)));
    }
    format!("{kind} {:?} {:?}", three(&f["centroid"]).map(r), three(&f["point"]).map(r))
}

/// The area on each surface of a solid.
/// (in a fixed order, so two runs add the areas up the same)
fn surface_areas(faces: &[Value]) -> std::collections::BTreeMap<String, f64> {
    let mut areas = std::collections::BTreeMap::new();
    for f in faces {
        *areas.entry(surface_of(f)).or_insert(0.0) += f["area"].as_f64().unwrap_or(0.0);
    }
    areas
}

/// The share of the part's area that lies on other surfaces in a design, or on none of its.
fn surfaces_apart(part: &std::collections::BTreeMap<String, f64>, got: &std::collections::BTreeMap<String, f64>) -> f64 {
    let total: f64 = part.values().sum();
    let missing: f64 = part.iter().map(|(k, a)| (a - got.get(k).copied().unwrap_or(0.0)).abs()).sum();
    let extra: f64 = got.iter().filter(|(k, _)| !part.contains_key(*k)).map(|(_, a)| a.abs()).sum();
    (missing + extra) / total.max(1e-9)
}

/// How near the part's volume and area the closest design must be for its sketches to be turned.
const TURNABLE_GAP: f64 = 0.02;

/// Each way the sketch at `k` of `d`, on a plane, can be turned: half round, mirrored either way,
/// or on another plane the file gives (`planes`, by sketch name), each with the extrusions from it
/// kept or reversed. A profile made from the same sketch (the flip side of a cut) turns with it.
fn sketch_turns(d: &Value, k: usize, planes: &HashMap<String, Vec<Value>>) -> Vec<Value> {
    let Some(features) = d["features"].as_array() else { return vec![] };
    let f = &features[k];
    // (a profile made from a sketch is turned with it, not on its own)
    let read = |g: &Value| g["name"].as_str().is_some_and(|n| planes.contains_key(n));
    if f["type"] != "sketch" || f["plane"]["type"] != "custom" || !read(f) {
        return vec![];
    }
    let turned = |v: &Value| json!(v.as_array().map_or(vec![], |a| a.iter().map(|c| c.as_f64().map_or(0.0, |x| 0.0 - x)).collect::<Vec<_>>()));
    let plane = &f["plane"]["plane"];
    let (x, y, o) = (&plane["x_dir"], &plane["y_dir"], &plane["origin"]);
    let mut ways = vec![
        json!({"origin": o, "x_dir": turned(x), "y_dir": turned(y)}),
        json!({"origin": o, "x_dir": turned(x), "y_dir": y}),
        json!({"origin": o, "x_dir": x, "y_dir": turned(y)}),
    ];
    ways.extend(f["name"].as_str().and_then(|n| planes.get(n)).into_iter().flatten().cloned());
    let same: Vec<usize> = (k..features.len()).filter(|&i| i == k || (features[i]["plane"] == f["plane"] && !read(&features[i]))).collect();
    let users: Vec<usize> = (k + 1..features.len())
        .filter(|&i| features[i]["extent"]["direction"].is_string() && same.iter().any(|&j| i == j + 1 || i == j + 2))
        .take(3)
        .collect();
    let mut out = Vec::new();
    for way in ways {
        for reversed in 0..1usize << users.len() {
            let mut t = d.clone();
            for &j in &same {
                t["features"][j]["plane"]["plane"] = way.clone();
            }
            for (n, &i) in users.iter().enumerate() {
                if reversed >> n & 1 == 1 {
                    let other = match features[i]["extent"]["direction"].as_str() {
                        Some("positive") => "negative",
                        Some("negative") => "positive",
                        _ => continue,
                    };
                    t["features"][i]["extent"]["direction"] = json!(other);
                }
            }
            if t != *d {
                out.push(t);
            }
        }
    }
    out
}

/// The cut at `k` of `d` made after each boss that comes later instead, through all: a cut to the
/// next face that the part shows running through a boss too was moved below it in the tree.
/// `to_next` names the part's cuts that end at the next face.
fn cut_later(d: &Value, k: usize, to_next: &HashSet<String>) -> Vec<Value> {
    let Some(features) = d["features"].as_array() else { return vec![] };
    let f = &features[k];
    if !f["name"].as_str().is_some_and(|n| to_next.contains(n)) || f["extent"]["direction"].is_null() {
        return vec![];
    }
    let mut cut = f.clone();
    cut["extent"] = json!({"convention": "total_distance", "direction": f["extent"]["direction"], "distance": "0", "through_all": true});
    (k + 1..features.len())
        .filter(|&i| features[i]["type"] == "extrude" && features[i]["operation"] == "join")
        .map(|i| {
            let mut moved = features.clone();
            moved.remove(k);
            moved.insert(i, cut.clone());
            let mut t = d.clone();
            t["features"] = Value::Array(moved);
            t
        })
        .collect()
}

/// The search's closest design, near the part in volume and area, with its sketches turned one at
/// a time, each keeping the turn that puts the most of the part's surfaces where the part has
/// them: a hole's sketch read mirrored leaves volume and area almost as they are, and too many
/// sketches of a long tree may be read that way for every pairing of their planes to be tried.
fn turn_to_faces(ctx: &mut Ctx, budget: f64) -> Option<Value> {
    let rf = ctx.rf.clone()?;
    let closest = ctx.out.closest.as_ref()?;
    if ctx.out.gave_up.is_some() || !closest.errors.is_empty() || gap(closest, &rf) > TURNABLE_GAP {
        return None;
    }
    let mut design = ctx.out.closest_design.clone()?;
    let planes: HashMap<String, Vec<Value>> = ctx
        .feats
        .iter()
        .filter_map(|f| {
            let frames = f.sketch.as_ref()?.planes.iter().map(|(([x, y, _], t), _)| {
                json!({"origin": t.map(|v| v * 1000.0), "x_dir": x, "y_dir": y})
            });
            Some((f.name.clone(), frames.collect()))
        })
        .collect();
    let to_next: HashSet<String> = ctx.feats.iter().filter(|f| f.kind == "cut" && f.end_type == Some(2)).map(|f| f.name.clone()).collect();
    // (a tree asked for is built in what is left: no time of its own past the search's)
    let until = if ctx.keep_partial { ctx.last_deadline } else { ctx.ev.now() + budget };
    if ctx.ev.now() > until {
        return None;
    }
    ctx.deadline.set(until);
    let reference = ctx.reference.clone();
    let part = surface_areas(&ctx.body_faces(&reference));
    if part.is_empty() {
        return None;
    }
    let mut apart = surfaces_apart(&part, &surface_areas(&ctx.body_faces(&design)));
    // (each sweep that goes on betters the score, so the sweeps end; the limit only guards)
    for _ in 0..6 {
        let before = apart;
        for k in 0..design["features"].as_array().map_or(0, |a| a.len()) {
            let mut best: Option<(f64, Value)> = None;
            for t in sketch_turns(&design, k, &planes).into_iter().chain(cut_later(&design, k, &to_next)) {
                if ctx.ev.now() > until {
                    return None;
                }
                let Some(r) = ctx.ev.evaluate(&t) else { continue };
                if !r.errors.is_empty() {
                    continue;
                }
                let score = surfaces_apart(&part, &surface_areas(&ctx.body_faces(&t)));
                if score < apart - 1e-6 && best.as_ref().is_none_or(|b| score < b.0) {
                    best = Some((score, t));
                }
            }
            let Some((score, t)) = best else { continue };
            if std::env::var_os("SW2SC_TRACE").is_some() {
                eprintln!("trace: sketch {} turned: surfaces apart {apart:.5} -> {score:.5} at {:.0}s", design["features"][k]["name"], ctx.ev.now() - until + budget);
            }
            (apart, design) = (score, t);
            if same(ctx.ev.evaluate(&design).as_ref(), Some(&rf)) && ctx.judge(&design) {
                return Some(ctx.instead.clone().unwrap_or(design));
            }
        }
        if apart >= before {
            break;
        }
    }
    None
}

/// Python's `round(x, 6)` as a key part.
fn k6(x: Option<f64>) -> i64 {
    (round(x.unwrap_or(0.0), 6) * 1e6).round() as i64
}

/// A solid the search has had: its volume, area and box, and where its mass sits. Two are the
/// same where those are and their centres of mass lie within what `verify::same` allows (a
/// mirrored candidate is another solid; one a hair off isn't worth a search of its own).
#[derive(Clone, Debug)]
struct GeoKey {
    volume: i64,
    area: i64,
    bounds: Vec<i64>,
    com: Option<[f64; 3]>,
    tol: f64,
}

impl PartialEq for GeoKey {
    fn eq(&self, o: &Self) -> bool {
        self.volume == o.volume
            && self.area == o.area
            && self.bounds == o.bounds
            && match (self.com, o.com) {
                (Some(a), Some(b)) => (0..3).all(|k| (a[k] - b[k]).abs() <= self.tol.max(o.tol)),
                (a, b) => a.is_none() && b.is_none(),
            }
    }
}

impl GeoKey {
    /// The same volume, area and box, wherever the mass sits.
    fn same_but_mass(&self, o: &Self) -> bool {
        self.volume == o.volume && self.area == o.area && self.bounds == o.bounds
    }

    /// For the ways to place copies: a small hole put elsewhere on a large part hardly moves
    /// the centre of mass, so there only what the kernel's rounding explains is the same.
    fn of_copies(self) -> Self {
        GeoKey { tol: self.tol * (SAME / REL), ..self }
    }
}

fn geometry_key(r: &Eval) -> GeoKey {
    let bounds = r.lo.iter().chain(r.hi.iter()).flat_map(|a| a.iter().map(|v| k6(Some(*v)))).collect();
    let size = match (r.lo, r.hi) {
        (Some(lo), Some(hi)) => (0..3).map(|k| hi[k] - lo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0),
        _ => 1.0,
    };
    GeoKey { volume: k6(r.volume), area: k6(r.area), bounds, com: r.com, tol: REL * size }
}

/// A refusal's first sentence, whole: the import report quotes it, so only a runaway one is cut
/// (short of the report's 1024 characters).
fn first_sentence(msg: &str) -> String {
    const MOST: usize = 700;
    let s = msg.split(". ").next().unwrap_or("");
    match s.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}…", &s[..end]),
        None => s.to_string(),
    }
}

/// The furthest the search got, and how (`partial_tree`).
struct Best {
    at: usize,
    choices: Choices,
    picks: Picks,
    planes: HashMap<String, usize>,
    constraints: bool,
    dimensions_only: bool,
}

impl Ctx<'_> {
    fn late(&mut self) -> bool {
        if self.out.gave_up.is_some() || self.hopeless.is_some() {
            return true;
        }
        let late = self.ev.now() > self.deadline.get() || self.first_over() || self.refused_over();
        self.out.timed_out |= late;
        late
    }

    /// The search got a feature further: it goes on for at least 0.3 of the budget (three times
    /// the first pass's patience), in all for at most twice the budget. A part of a hundred
    /// features that goes forward all the time isn't given up just before its end.
    fn further(&mut self) {
        self.deep_at = self.ev.now();
        let until = (self.deep_at + 3.0 * self.patience).min(self.last_deadline);
        if until > self.deadline.get() {
            self.deadline.set(until);
        }
    }

    /// Whether the first pass has had its share of the time (see `solid`).
    fn first_over(&self) -> bool {
        self.solid_wanted && !self.solid && self.ev.now() > self.first_until.min(self.deep_at + self.patience)
    }

    /// Whether the search is at a round SolidCraft refuses every time and has had its share.
    fn refused_over(&self) -> bool {
        let now = self.ev.now();
        now > self.refused_until && now > self.deep_at + self.patience && self.left_out.len() < MAX_LEFT_OUT && refused_round(self).is_some()
    }

    fn raw_design(&mut self, choices: &Choices, picks: &Picks, upto: Option<&str>) -> Value {
        // A pending design includes later sketches for dimension reporting.
        // Prefix evaluation must remain independent of their solver results.
        let end = upto.and_then(|name| self.feats.iter().position(|f| f.name == name))
            .map_or(self.feats.len(), |i| crate::thread_profiles::prefix_end(self.feats, i + 1));
        let adjusted;
        let picks = if self.dimensions_only {
            adjusted = picks.with("dimensions_only", json!(true));
            &adjusted
        } else { picks };
        let mut d = design(&self.name, &mut self.feats[..end], choices, &self.planes, self.constraints, picks, upto);
        fillets::name_bodies(&mut d);
        d
    }

    fn design(&mut self, choices: &Choices, picks: &Picks, upto: Option<&str>) -> Value {
        let mut d = self.raw_design(choices, picks, upto);
        if let Some(o) = d.as_object_mut() {
            o.remove("pending");
        }
        d
    }

    fn prefix(&mut self, choices: &Choices, picks: &Picks, upto: &str) -> (Value, Option<Eval>) {
        // (past its time the search writes no design either: a large part's takes as long as a
        // build, and the loops still running come here once for each way they have left)
        if self.out.gave_up.is_some() || self.hopeless.is_some() || self.first_over() || self.refused_over() || self.ev.out_of_time() {
            return (Value::Null, None);
        }
        let d = self.design(choices, picks, Some(upto));
        let r = self.ev.evaluate(&d);
        if let Some(e) = &r {
            let f = self.fails.entry(upto.to_string()).or_default();
            match e.errors.first() {
                Some(msg) => *f.0.entry(first_sentence(msg)).or_default() += 1,
                None => f.1 += 1,
            }
            let tally = self.unsupported.entry(upto.to_string()).or_insert((0, 0));
            if e.errors.is_empty() {
                tally.1 += 1;
            } else if let Some(msg) = e.errors.iter().find(|m| {
                // (a cut refused as sheet metal only: not before it was tried on a solid copy)
                m.contains("not supported yet")
                    && !m.contains("larger than the faces")
                    && (refused_on_sheet(m).is_none() || picks.get(&format!("solid:{upto}")).is_some_and(|v| !v.is_null()))
            }) {
                // a fillet too large for the faces its edges were picked on may fit other edges,
                // or the same edges once an earlier round takes fewer: not a feature SolidCraft
                // can't build
                tally.0 += 1;
                if tally.0 >= UNSUPPORTED_LIMIT && tally.1 == 0 {
                    self.out.gave_up = Some(format!("{upto}: {msg}"));
                }
            }
        }
        if std::env::var_os("SW2SC_TRACE").is_some() {
            // for following the search on one part: each partial build, its volume and box or
            // why it didn't build (`SW2SC_TRACE=1`, on stderr)
            // (with the way it was made: its direction and operation, start, span and end)
            let mut way = choices.get(upto).map(|c| c.to_string()).unwrap_or_default();
            for k in ["start", "span", "to", "drop", "flipside", "draftout"] {
                if let Some(v) = picks.get(&format!("{k}:{upto}")) {
                    way.push_str(&format!(" {k} {v}"));
                }
            }
            // (with `SW2SC_TRACE_DESIGNS=FOLDER`, each build that works is kept too, to compare
            // its faces with the part's)
            if let (Some(dir), Some(v)) = (std::env::var_os("SW2SC_TRACE_DESIGNS"), r.as_ref().filter(|e| e.errors.is_empty()).and_then(|e| e.volume)) {
                let kept = d.to_string();
                let mut h = std::collections::hash_map::DefaultHasher::new();
                std::hash::Hash::hash(&kept, &mut h);
                let file = format!("{upto}-{v:.1}-{:08x}.solidcraft", std::hash::Hasher::finish(&h) as u32);
                let _ = std::fs::write(std::path::Path::new(&dir).join(file), kept);
            }
            let upto = format!("{upto} {way}");
            match &r {
                Some(e) if e.errors.is_empty() => eprintln!("trace: {upto}: volume {:?} box {:?}..{:?} com {:?}", e.volume, e.lo, e.hi, e.com),
                Some(e) => eprintln!("trace: {upto}: {}", e.errors.join("; ")),
                None => eprintln!("trace: {upto}: not evaluated"),
            }
        }
        (d, r)
    }

    /// `fillets::body_faces` (its faces from `Timed`'s cache).
    fn body_faces(&mut self, d: &Value) -> Vec<Value> {
        fillets::body_faces(d, self.ev)
    }

    /// Evaluate a candidate, remember how close it came, and say whether it matches.
    fn judge(&mut self, d: &Value) -> bool {
        // (the design as it is delivered has the same solid, and is the one compared below: it is
        // measured at once where the search's own form of it wasn't built already)
        let placed = self.placing.map(|placing| placing(d, self.feats));
        let r = self.ev.evaluate(placed.as_ref().filter(|_| !self.ev.has_evaluated(d)).unwrap_or(d));
        self.out.tries += 1;
        // `SW2SC_TRACE_DESIGNS=FOLDER`: every whole design the search made, by number
        if let Some(dir) = std::env::var_os("SW2SC_TRACE_DESIGNS") {
            let to = std::path::Path::new(&dir).join(format!("{}.solidcraft", self.out.tries));
            let _ = std::fs::write(to, d.to_string());
            eprintln!("trace: whole design {}: volume {:?} area {:?} com {:?} errors {:?}", self.out.tries, r.as_ref().and_then(|e| e.volume),
                r.as_ref().and_then(|e| e.area), r.as_ref().and_then(|e| e.com), r.as_ref().and_then(|e| e.errors.first()));
        }
        if let (Some(r), Some(rf)) = (&r, &self.rf) {
            if self.out.closest.as_ref().is_none_or(|c| gap(r, rf) < gap(c, rf)) {
                self.out.closest = Some(r.clone());
                self.out.closest_design = Some(d.clone());
            }
        }
        if !self.left_out.is_empty() {
            let whole = placed.unwrap_or_else(|| d.clone());
            let Some(other) = self.only_rounds_differ(d, &whole) else { return false };
            self.out.checked = Some(match (&other, self.placing) {
                (Some(d), Some(placing)) => placing(d, self.feats),
                (Some(d), None) => d.clone(),
                _ => whole,
            });
            self.instead = other;
            self.out.left_out = self.left_out.clone();
            return true;
        }
        let rel = |of: &Value, d: &Value| if crate::verify::close_rounds_allowed(d) { shape_rel(of, d).max(crate::verify::CLOSE_REL) } else { shape_rel(of, d) };
        if !same(r.as_ref(), self.rf.as_ref()) || !same_volume_within(r.as_ref(), self.rf.as_ref(), rel(&self.reference, d)) {
            return self.turned_back(d, r.as_ref());
        }
        // A short cut or boss buried in the part takes the same volume either way from its sketch
        // and moves the mass by less than `same` tells apart. Where the mass is not quite the
        // part's, turning one round may put it there: far cheaper than comparing the two solids.
        if let Some(better) = self.mass_placed(d, r.as_ref()) {
            if self.judge(&better) {
                self.instead.get_or_insert(better);
                return true;
            }
        }
        if self.refused.contains(&d.to_string()) {
            return false;
        }
        // Totals and centres can agree for different solids. Require a geometric check after
        // the metric filter, including for multiple bodies and when booleans are unavailable.
        // The host can provide an inspection-only check through shape_matches.
        let reference = self.reference.clone();
        // (the design as it is delivered is the one compared: that takes as long as building a
        // large part four times, and is not done again for the same design)
        let Some(placed) = placed else {
            if self.ev.shape_matches(&reference, d) || self.only_rounds_differ(d, d).is_some() {
                return true;
            }
            self.out.close_round = crate::verify::close_round(&mut *self.ev, &reference, d);
            if self.out.close_round.is_none() {
                self.refused.insert(d.to_string());
            }
            return self.out.close_round.is_some();
        };
        let r = self.ev.evaluate(&placed);
        if !same(r.as_ref(), self.rf.as_ref()) || !same_volume_within(r.as_ref(), self.rf.as_ref(), rel(&self.reference, &placed)) {
            return false;
        }
        if !self.ev.shape_matches(&reference, &placed) && self.only_rounds_differ(d, &placed).is_none() {
            self.out.close_round = crate::verify::close_round(&mut *self.ev, &reference, &placed);
            if self.out.close_round.is_none() {
                self.refused.insert(d.to_string());
                return false;
            }
        }
        self.out.checked = Some(placed);
        true
    }

    /// `d` (measured as `r`) with one blind extrusion reversed, where that puts its centre of
    /// mass far nearer the part's with volume, area and box still the part's.
    fn mass_placed(&mut self, d: &Value, r: Option<&Eval>) -> Option<Value> {
        let (r, rf) = (r?, self.rf.clone()?);
        // (measured alike, two equal solids have centres within millionths of a millimetre)
        let off = com_apart(r, &rf).filter(|off| *off > 2e-5 && self.flips > 0)?;
        self.flips -= 1;
        for t in one_way_reversed(d) {
            if self.late() {
                return None;
            }
            let Some(e) = self.ev.evaluate(&t) else { continue };
            if same(Some(&e), Some(&rf)) && com_apart(&e, &rf).is_some_and(|near| near < 0.1 * off) {
                return Some(t);
            }
        }
        None
    }

    /// A design with the part's volume, area and box whose mass sits elsewhere has a feature at
    /// the other end: a sketch read half a turn round in its plane. Each sketch of `d` is turned
    /// in turn, alone and with one extrusion's direction reversed, and the design taken that is
    /// the part (`instead`). Only for the first such design: the turns cost an evaluation each.
    fn turned_back(&mut self, d: &Value, r: Option<&Eval>) -> bool {
        let (Some(r), Some(rf)) = (r, self.rf.clone()) else { return false };
        if self.turning || self.turns == 0 || !r.errors.is_empty() || !elsewhere(r, &rf) {
            return false;
        }
        self.turns -= 1;
        self.turning = true;
        let found = turns_of(d).into_iter().any(|t| {
            if self.late() {
                return false;
            }
            let r = self.ev.evaluate(&t);
            if !same(r.as_ref(), Some(&rf)) || !self.judge(&t) {
                return false;
            }
            self.instead.get_or_insert(t);
            true
        });
        self.turning = false;
        found
    }

    /// Whether the design `d` (`placed` as it is delivered) is the part's own solid but for the
    /// rounds it leaves out, `left_out::explains`; a round made a hair smaller is made smaller still
    /// for that, as SolidCraft can't cut solids from each other that lie so close. Where one of the
    /// other edge sets a round left out may be on fits instead, the design with it is given.
    fn only_rounds_differ(&mut self, d: &Value, placed: &Value) -> Option<Option<Value>> {
        use crate::left_out::{compare_less, explains, most, Round, EASE_MM};
        use crate::verify::SHAPE_REL;
        let r = self.ev.evaluate(placed)?;
        let volume = self.rf.as_ref()?.volume?;
        if !r.errors.is_empty() || r.volume.is_none_or(|v| v <= 0.0) {
            return None;
        }
        let hair = format!(" - {EASE_MM}");
        let mut probe = placed.clone();
        let mut fixed: Vec<Round> = Vec::new();
        // (one left out: where it is, and each edge set it may be on)
        let mut open: Vec<(usize, f64, Vec<(Value, Vec<Value>)>)> = Vec::new();
        for (at, g) in d["features"].as_array()?.iter().enumerate() {
            let name = g["name"].as_str().unwrap_or("");
            let eased = g["radius"].as_str().and_then(|x| x.strip_suffix(&hair)).filter(|_| g["suppressed"] == false);
            let gone = g["suppressed"] == true && self.left_out.iter().any(|x| x.0 == name);
            if eased.is_none() && !gone {
                continue;
            }
            let size = self.by_fname(name).and_then(round_size)?;
            let mut before = d.clone();
            before["features"].as_array_mut()?.truncate(at);
            let all = self.ev.edges(&before)?;
            let picked = |names: &Value| -> Option<Vec<Value>> {
                let names = names.as_array()?;
                let found: Vec<Value> = all.as_array()?.iter().filter(|e| names.contains(&e["name"])).cloned().collect();
                (!found.is_empty() && found.len() >= names.len()).then_some(found)
            };
            if let Some(full) = eased {
                let less = compare_less(size);
                let same = probe["features"].as_array_mut()?.iter_mut().find(|p| p["name"] == name && p["radius"] == g["radius"])?;
                same["radius"] = json!(format!("{full} - {less}"));
                fixed.push(Round::smaller(picked(&g["edge_names"])?, size, less));
            } else {
                let mut sets: Vec<Value> = vec![json!({"edges": g["edges"], "edge_names": g["edge_names"]})];
                sets.extend(self.left_out_sets.get(name).into_iter().flatten().filter(|s| s["edge_names"] != g["edge_names"]).cloned());
                open.push((at, size, sets.into_iter().filter_map(|s| { let e = picked(&s["edge_names"])?; Some((s, e)) }).collect()));
            }
        }
        if open.len() != self.left_out.len() || fixed.is_empty() && open.is_empty() {
            return None;
        }
        // volumes further apart than any such round makes: not worth cutting the solids from each
        // other, which can take SolidCraft minutes
        let own = |sets: &[(Value, Vec<Value>)], size: f64| sets.iter().filter_map(|s| most(&[Round::whole(s.1.clone(), size)])).fold(0.0, f64::max);
        let allowed = most(&fixed)? + open.iter().map(|o| own(&o.2, o.1)).sum::<f64>() + SHAPE_REL * volume.max(1.0);
        let apart = (r.volume? - volume).abs();
        if std::env::var_os("SW2SC_TRACE").is_some() {
            eprintln!("trace: without {:?}: {apart:.4} mm3 from the part, {allowed:.4} allowed", self.left_out.iter().map(|x| &x.0).collect::<Vec<_>>());
        }
        if apart > allowed {
            return None;
        }
        let reference = self.reference.clone();
        let mut pieces = self.ev.difference_pieces(&probe, &reference)?;
        pieces.extend(self.ev.difference_pieces(&reference, &probe)?);
        let ways: usize = open.iter().map(|o| o.2.len()).product();
        for way in 0..ways.min(64) {
            let mut n = way;
            let mut rounds: Vec<Round> = fixed.iter().map(|r| Round { edges: r.edges.clone(), ..*r }).collect();
            let mut out = d.clone();
            for (at, size, sets) in &open {
                let (set, edges) = &sets[n % sets.len()];
                n /= sets.len();
                rounds.push(Round::whole(edges.clone(), *size));
                for k in ["edges", "edge_names"] {
                    out["features"][at][k] = set[k].clone();
                }
            }
            if explains(&pieces, &rounds, volume) {
                return Some((way > 0).then_some(out));
            }
        }
        if std::env::var_os("SW2SC_TRACE").is_some() {
            eprintln!("trace: without {:?}: {} pieces differ, {:.4} mm3, not at its edges alone", self.left_out.iter().map(|x| &x.0).collect::<Vec<_>>(), pieces.len(), pieces.iter().map(|p| p.0).sum::<f64>());
        }
        None
    }

    fn by_fname(&self, n: &str) -> Option<&Feature> {
        self.feats.iter().find(|x| x.name == n)
    }
}

type Sink<'s> = dyn FnMut(&mut Ctx, Value) -> bool + 's;

/// The Cartesian product of `sizes` (each index running 0..size), in itertools.product's order,
/// one combination at a time: a part with many sketches has far more plane combinations than the
/// search ever tries (8 planes each for 11 sketches: 8.6 billion), so they are never all held at
/// once.
struct Product {
    sizes: Vec<usize>,
    next: Option<Vec<usize>>,
    last: Vec<usize>,
}

impl Product {
    fn new(sizes: Vec<usize>) -> Self {
        let next = (!sizes.contains(&0)).then(|| vec![0; sizes.len()]);
        Product { sizes, next, last: Vec::new() }
    }

    /// Go on past every combination that starts as the last one did, up to index `k` (None: past
    /// all of them).
    fn skip_past(&mut self, k: Option<usize>) {
        self.next = k.and_then(|k| self.after(&self.last, k));
    }

    /// The combination after all those that start as `cur` does, up to index `k`.
    fn after(&self, cur: &[usize], k: usize) -> Option<Vec<usize>> {
        let mut n = cur.to_vec();
        n.iter_mut().skip(k + 1).for_each(|v| *v = 0);
        for j in (0..=k).rev() {
            n[j] += 1;
            if n[j] < self.sizes[j] {
                return Some(n);
            }
            n[j] = 0;
        }
        None
    }
}

impl Iterator for Product {
    type Item = Vec<usize>;
    fn next(&mut self) -> Option<Vec<usize>> {
        let cur = self.next.take()?;
        // the last index runs fastest
        self.next = cur.len().checked_sub(1).and_then(|k| self.after(&cur, k));
        self.last.clone_from(&cur);
        Some(cur)
    }
}

/// A frame for each sketch, one set at a time: the full Cartesian product of their orders, with
/// recent sketch frame changes tried before it where `guided`.
struct PlaneSets {
    orders: Vec<Vec<usize>>,
    early: std::vec::IntoIter<Vec<usize>>,
    seen: HashSet<Vec<usize>>,
    product: Product,
    in_product: bool,
}

impl PlaneSets {
    fn new(orders: &[Vec<usize>], guided: bool) -> Self {
        let mut early = Vec::new();
        let mut seen = HashSet::new();
        let base: Option<Vec<usize>> = orders.iter().map(|o| o.first().copied()).collect();
        if let Some(base) = base.filter(|_| guided) {
            // The frame order already ranks the evidence. Try the best complete assignment first,
            // then the next-ranked alternatives of recent sketches before less likely frames.
            let changes: Vec<_> = orders.iter().enumerate().rev()
                .flat_map(|(i, o)| o.iter().skip(1).map(move |&k| (i, k))).take(64).collect();
            if seen.insert(base.clone()) { early.push(base.clone()); }
            for &(i, k) in &changes {
                let mut pc = base.clone(); pc[i] = k;
                if seen.insert(pc.clone()) { early.push(pc); }
            }
            for (i, k, j, v) in changes.iter().enumerate().flat_map(|(a, &(i, k))| {
                changes.iter().skip(a + 1).filter(move |&&(j, _)| i != j).map(move |&(j, v)| (i, k, j, v))
            }).take(32) {
                let mut pc = base.clone(); pc[i] = k; pc[j] = v;
                if seen.insert(pc.clone()) { early.push(pc); }
            }
        }
        PlaneSets {
            orders: orders.to_vec(),
            early: early.into_iter(),
            seen,
            product: Product::new(orders.iter().map(Vec::len).collect()),
            in_product: false,
        }
    }

    /// Go on past every set with the last one's frames for the sketches up to `k` (None: for none
    /// of them, so past all sets). With many sketches after them those are billions of sets, which
    /// skipped one by one used up the whole time.
    fn skip_past(&mut self, k: Option<usize>) {
        if self.in_product {
            self.product.skip_past(k);
        } else if k.is_none() {
            self.early = Vec::new().into_iter();
            self.product.next = None;
        }
    }
}

impl Iterator for PlaneSets {
    type Item = Vec<usize>;
    fn next(&mut self) -> Option<Vec<usize>> {
        if let Some(pc) = self.early.next() {
            return Some(pc);
        }
        self.in_product = true;
        loop {
            let pc: Vec<usize> = self.product.next()?.iter().zip(&self.orders).map(|(&k, o)| o[k]).collect();
            if !self.seen.contains(&pc) {
                return Some(pc);
            }
        }
    }
}

/// The choices a search stopped short with: each arc choice, frame and revolve choice made before
/// the feature it stopped at. What is built up to there depends only on those, so whatever is
/// chosen later stops there too.
struct Stuck {
    arcs: Vec<(String, Option<Vec<usize>>)>,
    frames: Vec<(usize, usize)>,
    revolves: Vec<(usize, usize)>,
}

type ArcChoice = [(String, Vec<usize>)];

fn arcs_of<'a>(ac: &'a ArcChoice, key: &str) -> Option<&'a Vec<usize>> {
    ac.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

impl Stuck {
    fn holds(&self, pc: &[usize], ac: &ArcChoice, rc: &[usize]) -> bool {
        self.frames.iter().all(|&(j, v)| pc[j] == v)
            && self.revolves.iter().all(|&(j, v)| rc[j] == v)
            && self.arcs.iter().all(|(k, v)| arcs_of(ac, k) == v.as_ref())
    }

    /// The last sketch whose frame it depends on.
    fn last_frame(&self) -> Option<usize> {
        self.frames.iter().map(|x| x.0).max()
    }
}

fn plane_source_rank(source: &str) -> usize {
    // A preceding reference may belong to the previous feature.
    usize::from(source.starts_with("plane reference before it:"))
}

/// Whether the sketch's own transform puts its profile in the part where the
/// face-derived frames put most of it outside. This only orders the search.
fn kept_plane_worth_trying(sk: &Sketch, lo: [f64; 3], hi: [f64; 3]) -> bool {
    let Some(kept) = sk.kept_plane.as_ref() else { return false };
    let pts = drawn_points(sk);
    if pts.is_empty() || sk.planes.is_empty() { return false; }
    let tol = REL * (0..3).map(|i| hi[i] - lo[i]).fold(1.0_f64, f64::max) + 1e-6;
    let outside = |([x, y, _], t): &crate::features::Frame| {
        pts.iter().filter(|(u, v)| (0..3).any(|i| {
            let w = (t[i] + u * x[i] + v * y[i]) * 1000.0;
            !w.is_finite() || w < lo[i] - tol || w > hi[i] + tol
        })).count()
    };
    outside(kept) == 0 && sk.planes.iter().all(|(p, _)| 2 * outside(p) > pts.len())
}

/// Offer a stored sketch transform early when every face-derived frame places
/// most of the profile outside the part's box. Keep all the original choices.
fn prefer_kept_planes(feats: &mut [Feature], lo: [f64; 3], hi: [f64; 3]) {
    for sk in feats.iter_mut().filter_map(|f| f.sketch.as_mut()) {
        if !kept_plane_worth_trying(sk, lo, hi) { continue; }
        if let Some(frame) = sk.kept_plane {
            sk.planes.retain(|(p, _)| !same_frame(p, &frame));
            sk.planes.push((frame, SKETCH_TRANSFORM.to_string()));
        }
    }
}

/// Where a sketch's drawn curves run through: the ends of its lines and arcs, its splines' points,
/// the centres of its circles and ellipses. An arc's own centre and the points kept for relations
/// can lie far off the part on the right plane. A sketch without such curves (a hole's) gives all
/// its points but those kept for relations only.
fn drawn_points(sk: &Sketch) -> Vec<(f64, f64)> {
    let mut ids: HashSet<u32> = HashSet::new();
    ids.extend(sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).flat_map(|(_, l)| [l.0, l.1]));
    ids.extend(sk.arcs.iter().enumerate().filter(|(n, _)| !sk.construction_arcs.contains(n) && !sk.arc_construction.contains(n)).flat_map(|(_, a)| [a.0, a.1]));
    ids.extend(sk.circles.iter().enumerate().filter(|(n, _)| !sk.construction_circles.contains(n)).map(|(_, c)| c.0));
    ids.extend(sk.splines.iter().flatten());
    ids.extend(sk.ellipses.iter().map(|e| e.0).chain(sk.conics.iter().flat_map(|c| [c.0, c.1])));
    let at = |keep: &dyn Fn(&u32) -> bool| sk.points.iter().filter(|(p, _)| keep(p)).map(|(_, at)| *at).collect::<Vec<_>>();
    let drawn = at(&|p| ids.contains(p));
    if drawn.is_empty() { at(&|p| !sk.raw_only.contains(p)) } else { drawn }
}

/// A candidate frame lies in a planar reference face. This only orders frames
/// already read from the file; every other frame remains a search candidate.
fn plane_has_reference_support(frame: &crate::features::Frame, planes: &[([f64; 3], f64)]) -> bool {
    let ([_, _, n], origin) = frame;
    let length = dot(n, n).sqrt();
    if !length.is_finite() || length < 1e-12 || origin.iter().any(|v| !v.is_finite()) { return false }
    let normal = n.map(|v| v / length);
    let offset = 1000.0 * dot(&normal, origin);
    planes.iter().any(|(n, d)| {
        let length = dot(n, n).sqrt();
        if !length.is_finite() || length < 1e-12 || !d.is_finite() { return false }
        let alignment = dot(&normal, n) / length;
        (alignment.abs() - 1.0).abs() < 1e-8 && (offset - alignment.signum() * d / length).abs() < 1e-3
    })
}

#[cfg(test)]
mod plane_support_tests {
    use super::*;

    #[test]
    fn support_requires_parallel_coincident_planes() {
        let frame = ([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], [0., 0., 0.13]);
        assert!(plane_has_reference_support(&frame, &[([0., 0., -1.], -130.)]));
        assert!(!plane_has_reference_support(&frame, &[([0., 0., 1.], 100.)]));
        assert!(!plane_has_reference_support(&frame, &[([1., 0., 0.], 130.)]));
        assert!(!plane_has_reference_support(&frame, &[]));
    }
}

/// A blind first extrusion's box centre lies halfway along its normal for
/// axis-aligned frames. Use a close match to order planes, keeping every
/// candidate available when the stored centre cannot distinguish them.
fn first_extrude_plane_matches(feats: &[Feature], sketch: &str, frame: &crate::features::Frame) -> bool {
    let Some(f) = feats.iter().find(|f| !matches!(f.kind.as_str(), "sketch" | "plane" | "absorbed" | "sheetrule")) else { return false };
    if f.kind != "boss" || f.profile.as_deref() != Some(sketch) || f.through_all || f.both_ways || matches!(f.end_type, Some(2..=5)) { return false; }
    let (Some(center), Some(depth)) = (f.bbox_center_mm, f.depth_mm.filter(|d| d.is_finite() && *d > 0.0)) else { return false };
    let ([_, _, normal], origin) = frame;
    let norm = dot(normal, normal).sqrt();
    if !norm.is_finite() || norm < 1e-9 || normal.iter().filter(|v| v.abs() / norm > 1e-9).count() != 1 {
        return false;
    }
    let offset = dot(&std::array::from_fn(|i| center[i] - origin[i] * 1000.0), normal) / norm;
    let half = if f.mid_plane { 0.0 } else { depth / 2.0 };
    (offset.abs() - half).abs() <= 0.05_f64.max(depth * 1e-5)
}

/// The sign of a corroborated centre also orders the two extrusion directions.
fn first_extrude_directions(feats: &[Feature], sketch: &str, frame: &crate::features::Frame) -> [&'static str; 3] {
    let normal_order = ["positive", "negative", "symmetric"];
    if !first_extrude_plane_matches(feats, sketch, frame) { return normal_order; }
    let Some(f) = feats.iter().find(|f| !matches!(f.kind.as_str(), "sketch" | "plane" | "absorbed" | "sheetrule")) else { return normal_order };
    let Some(center) = f.bbox_center_mm else { return normal_order };
    let ([_, _, normal], origin) = frame;
    let offset = dot(&std::array::from_fn(|i| center[i] - origin[i] * 1000.0), normal);
    if !f.mid_plane && offset < -0.05 { ["negative", "positive", "symmetric"] } else { normal_order }
}

/// For a referenced end face, prefer a directly recorded sketch face to an
/// inferred in-plane offset when the first blind extrusion's plane is known.
/// The other frames remain available if the rebuild does not match.
fn end_face_plane_rank(feats: &[Feature], sketch: &str, source: &str) -> usize {
    let referenced = feats.iter().any(|f| matches!(f.kind.as_str(), "boss" | "cut") && f.profile.as_deref() == Some(sketch)
        && f.end_face.is_some() && matches!(f.end_type, Some(4 | 5)));
    if !referenced { return 0; }
    let Some(first) = feats.iter().find(|f| !matches!(f.kind.as_str(), "sketch" | "plane" | "absorbed" | "sheetrule")) else { return 0; };
    let Some(first_profile) = first.profile.as_deref() else { return 0; };
    let corroborated = feats.iter().find(|f| f.name == first_profile).and_then(|f| f.sketch.as_ref())
        .is_some_and(|sk| sk.planes.iter().any(|(frame, _)| first_extrude_plane_matches(feats, first_profile, frame)));
    let face_source = |how: &str| how.starts_with("face it is on") || how.starts_with("face the sketch is on");
    let direct = |how: &str| face_source(how) && !how.contains("its offset in the plane's axes");
    let has_direct = feats.iter().find(|f| f.name == sketch).and_then(|f| f.sketch.as_ref())
        .is_some_and(|sk| sk.planes.iter().any(|(_, how)| direct(how)));
    usize::from(corroborated && has_direct && face_source(source) && source.contains("its offset in the plane's axes"))
}

/// Compare a recorded feature center with the rebuilt prefix's box center.
/// The record can describe a different extent for some end conditions, so
/// this is only a search preference. Missing or invalid data gives no advice.
fn prefix_center_matches(f: &Feature, r: &Eval) -> Option<bool> {
    if !matches!(f.kind.as_str(), "boss" | "cut") {
        return None;
    }
    let (center, lo, hi) = (f.bbox_center_mm?, r.lo?, r.hi?);
    if !(0..3).all(|i| center[i].is_finite() && lo[i].is_finite() && hi[i].is_finite() && hi[i] >= lo[i]) {
        return None;
    }
    let size = (0..3).map(|i| hi[i] - lo[i]).fold(1.0_f64, f64::max);
    let tol = 0.05_f64.max(size * 1e-5);
    Some((0..3).all(|i| (lo[i] + (hi[i] - lo[i]) * 0.5 - center[i]).abs() <= tol))
}

/// A later cut can trim a temporary box. Retain a prefix outside the final
/// box only when its recorded box center agrees and the first blind extrusion
/// has an independently corroborated sketch plane. The final shape is still checked.
fn temporary_box_matches_record(feats: &[Feature], planes: &HashMap<String, usize>, f: &Feature, r: &Eval, can_trim: bool) -> bool {
    if !can_trim || prefix_center_matches(f, r) != Some(true) { return false; }
    let Some(first) = feats.iter().find(|x| !matches!(x.kind.as_str(), "sketch" | "plane" | "absorbed" | "sheetrule")) else { return false; };
    let Some(profile) = first.profile.as_ref() else { return false; };
    let Some(sk) = feats.iter().find(|x| &x.name == profile).and_then(|x| x.sketch.as_ref()) else { return false; };
    let choice = planes.get(profile).copied().unwrap_or(0);
    let Some((frame, _)) = sk.planes.get(choice) else { return false; };
    first_extrude_plane_matches(feats, profile, frame)
}

/// Whether the first extrusion's outline is longer than the part's box from corner to corner,
/// with a cut to come that can trim it.
fn first_outline_outgrows(feats: &[Feature], rf: Option<&Eval>) -> bool {
    let Some((lo, hi)) = rf.and_then(|r| r.lo.zip(r.hi)) else { return false };
    let mut solid = feats.iter().filter(|f| !matches!(f.kind.as_str(), "sketch" | "plane" | "absorbed"));
    let Some(first) = solid.next().filter(|f| f.kind == "boss") else { return false };
    let Some(sk) = feats.iter().find(|x| Some(&x.name) == first.profile.as_ref()).and_then(|x| x.sketch.as_ref()) else { return false };
    if !solid.any(|f| f.kind == "cut") || feats.iter().any(|f| f.kind == "scale") {
        return false;
    }
    let points = drawn_points(sk);
    let across = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
    points.iter().enumerate().any(|(k, a)| points[..k].iter().any(|b| (a.0 - b.0).hypot(a.1 - b.1) * 1000.0 > across * (1.0 + REL)))
}

fn helix_needs_solid_reference(feats: &[Feature], rf: &Eval) -> bool {
    // A coil is a solid. An open reference cannot pass the solid/volume gate.
    let sketch = |name: &Option<String>| name.as_ref().and_then(|n| feats.iter()
        .find(|g| g.kind == "sketch" && g.name == *n)).and_then(|g| g.sketch.as_ref());
    rf.volume.is_none_or(|v| v == 0.0) && feats.iter().any(|f| {
        matches!(f.kind.as_str(), "sweep" | "sweepcut") && f.helix.is_some()
            && sketch(&f.path).is_some_and(|s| !s.circles.is_empty())
            && sketch(&f.profile).is_some_and(|s| !design::profile_loops(s).is_empty())
    })
}

/// Why no rebuild can match a reference that opens without a volume: the tree makes a solid, and a
/// solid never matches loose surfaces. Where the part's own geometry is written as a closed solid,
/// that it opens as surfaces is a fault of its own. A surface part whose tree deletes bodies can
/// still end as surfaces.
fn reference_has_no_volume(feats: &[Feature], reference: &Value, rf: &Eval) -> Option<&'static str> {
    let any = |kinds: &[&str]| feats.iter().any(|f| kinds.contains(&f.kind.as_str()));
    if rf.volume.is_some_and(|v| v != 0.0) || !any(&["boss", "revolve", "sweep", "loft", "rib", "sheetbase"]) {
        return None;
    }
    let closed = reference["features"].as_array().into_iter().flatten().filter_map(|f| f["step"].as_str())
        .any(|s| s.contains("MANIFOLD_SOLID_BREP") || s.contains("BREP_WITH_VOIDS"));
    if closed {
        Some("the part's own solid: SolidCraft opens it as surfaces, without a volume, though the file holds a closed solid (a fault in the geometry as written, not in the feature tree)")
    } else if any(&["deletebody", "split", "surfcut"]) {
        None
    } else {
        Some("the part's own geometry: it is surfaces without a volume, which a tree that makes a solid can't match")
    }
}

/// The feature tree as a SolidCraft design whose rebuild matches `reference` (a design with the
/// part's own solid), or None; and how the search went.
pub fn rebuild(feats: &mut Vec<Feature>, reference: &Value, name: &str, ev: &mut dyn Evaluator) -> (Option<Value>, Outcome) {
    rebuild_placed(feats, reference, name, ev, None)
}

/// `rebuild`, each design compared with the part's solid as `placing` delivers it
/// (`Outcome::checked`).
pub fn rebuild_placed(feats: &mut Vec<Feature>, reference: &Value, name: &str, ev: &mut dyn Evaluator, placing: Option<Placing>) -> (Option<Value>, Outcome) {
    let mut outcome = Outcome::default();
    if !fully_decoded(feats) {
        return (None, outcome);
    }
    let rf = ev.evaluate(reference);
    outcome.reference = rf.clone();
    let Some(rf) = rf.filter(|r| r.volume.is_some_and(|v| v != 0.0) || r.area.is_some_and(|a| a != 0.0)) else {
        return (None, outcome);
    };
    let keep_partial = ev.keep_partial();
    // nothing can match such a reference: no search, but a tree asked for is still built
    let blocked = reference_has_no_volume(feats, reference, &rf).or_else(|| {
        helix_needs_solid_reference(feats, &rf).then_some("helical sweep: verification requires a closed reference solid")
    });
    if let Some(why) = blocked {
        outcome.stuck = Some(why.into());
        outcome.not_compared = Some(why.into());
        if !keep_partial {
            return (None, outcome);
        }
    }
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: reference: volume {:?} area {:?} box {:?}..{:?} com {:?}", rf.volume, rf.area, rf.lo, rf.hi, rf.com);
    }
    // `SW2SC_BUDGET` (seconds): a shorter search, for surveying many parts (`SW2SC_TIME_BUDGET`,
    // the Python's name, as well)
    let whole = ["SW2SC_BUDGET", "SW2SC_TIME_BUDGET"]
        .iter()
        .find_map(|k| std::env::var(k).ok().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(TIME_BUDGET);
    let budget = if keep_partial { PARTIAL_SEARCH_SHARE * whole } else { whole };
    let partial_until = ev.now() + whole;
    let deadline = ev.now() + budget;
    if let (Some(lo), Some(hi)) = (rf.lo, rf.hi) {
        half_turned_planes(feats, lo, hi);
        prefer_kept_planes(feats, lo, hi);
    }
    let until = std::rc::Rc::new(std::cell::Cell::new(deadline));
    let mut timed = Timed { inner: ev, deadline: until.clone(), seen: HashMap::new(), evals: HashMap::new(), built: vec![], unlike: HashSet::new(), hits: 0, misses: 0 };
    let mut ctx = Ctx {
        name: name.into(), feats, planes: HashMap::new(), constraints: true, dimensions_only: false, ev: &mut timed, placing, rf: Some(rf), deadline: until, last_deadline: if keep_partial { deadline } else { deadline + budget }, out: outcome,
        relax_box: false, box_blocked: false, reach: None, unsupported: HashMap::new(), deepest: 0, fails: HashMap::new(),
        reference: reference.clone(),
        ref_faces: None, by_surfaces: false,
        ref_planes: None, dead_ends: HashMap::new(), missed: HashMap::new(), ref_edges: None, ref_edge_lengths: Vec::new(),
        solid: false, solid_wanted: false, first_until: deadline - 0.6 * budget, deep_at: deadline - budget, patience: 0.1 * budget,
        unclosed: HashSet::new(), by_curves: HashSet::new(), closed: HashSet::new(), hopeless: None,
        left_out: vec![], left_out_sets: HashMap::new(), instead: None, turns: 2, turning: false, flips: MASS_FLIPS, refused: HashSet::new(), refused_until: deadline - 0.5 * budget,
        keep_partial, best: None,
    };
    if blocked.is_some() {
        ctx.deadline.set(partial_until);
        ctx.out.partial = partial_tree(&mut ctx);
        return (None, ctx.out);
    }
    // a part with a surface cut discards pieces the box check can't foresee: the relaxed pass
    // (which admits them) goes first (a body delete alone keeps the usual order: `deletebody`)
    // (and so does a first extrusion wider than the part itself: only a later cut can bring it
    // back inside the part's box, so no way of the features before that cut passes the box check)
    let relax_first = ctx.feats.iter().any(|f| f.kind == "surfcut") || first_outline_outgrows(ctx.feats, ctx.rf.as_ref());
    let conflicting_extrude = ctx.feats.iter().any(|f| ["boss", "cut"].contains(&f.kind.as_str()) && f.alt_kind.is_some());
    for solid in [false, true] {
        if solid {
            if !ctx.solid_wanted || ctx.out.gave_up.is_some() || ctx.ev.now() > ctx.deadline.get() {
                break;
            }
            ctx.solid = true;
            ctx.out.timed_out = false;

            ctx.box_blocked = false;
        }
        for (constraints, dimensions_only) in [(true, false), (true, true), (false, false)] {
            // Preserve dimensions when geometric relations alone prevent a matching build.
            ctx.constraints = constraints;
            ctx.dimensions_only = dimensions_only;
            ctx.unclosed.clear();
            ctx.closed.clear();
            ctx.hopeless = None;
            if relax_first {
                ctx.relax_box = true;
                let found = search(&mut ctx, false);
                ctx.relax_box = false;
                ctx.box_blocked = false;
                if let Some(d) = found {
                    return (Some(sheet_again(&mut ctx, d)), ctx.out);
                }
            }
                if let Some(d) = search(&mut ctx, conflicting_extrude && !relax_first) {
                return (Some(sheet_again(&mut ctx, d)), ctx.out);
            }
            if ctx.box_blocked && !relax_first && ctx.hopeless.is_none() {
                ctx.relax_box = true;
                let found = search(&mut ctx, false);
                ctx.relax_box = false;
                ctx.box_blocked = false;
                if let Some(d) = found {
                    return (Some(sheet_again(&mut ctx, d)), ctx.out);
                }
            }
        }
    }
    if let Some(d) = turn_to_faces(&mut ctx, budget) {
        return (Some(sheet_again(&mut ctx, d)), ctx.out);
    }
    ctx.out.stuck = stuck_at(&ctx);
    ctx.out.refused = refused_most(&ctx);
    // a round SolidCraft can't build stopped it: the rest of the tree without that round, where
    // nothing else tells it from the part
    let (gave_up, timed_out) = (ctx.out.gave_up.clone(), ctx.out.timed_out);
    while ctx.left_out.len() < MAX_LEFT_OUT && ctx.ev.now() <= ctx.deadline.get() {
        let Some(round) = refused_round(&ctx) else { break };
        ctx.left_out.push(round);
        ctx.out.gave_up = None;
        if let Some(d) = search_again(&mut ctx, relax_first) {
            return (Some(d), ctx.out);
        }
    }
    if let Some(d) = by_kept_planes(&mut ctx, relax_first) {
        return (Some(sheet_again(&mut ctx, d)), ctx.out);
    }
    if let Some(d) = by_surfaces(&mut ctx, relax_first, deadline, budget) {
        return (Some(sheet_again(&mut ctx, d)), ctx.out);
    }
    ctx.out.gave_up = gave_up;
    ctx.out.timed_out |= timed_out;
    if ctx.keep_partial {
        ctx.deadline.set(partial_until);
        ctx.out.partial = partial_tree(&mut ctx);
    }
    (None, ctx.out)
}

/// The features that can be written into a tree at all: those read, and whose sketches are.
pub fn readable(feats: &[Feature]) -> (Vec<Feature>, Vec<(String, String)>) {
    let mut missing: Vec<(String, String)> = Vec::new();
    let mut gone: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    for f in feats {
        let sketch_bad = f.kind == "sketch" && f.sketch.as_ref().is_none_or(|s| s.planes.is_empty() || !s.problems.is_empty());
        let why = if f.kind == "tbd" || (!f.reason.is_empty() && f.kind != "absorbed") {
            Some(if f.reason.is_empty() { "not converted yet".to_string() } else { f.reason.clone() })
        } else if sketch_bad {
            Some("its sketch isn't read whole".to_string())
        } else if f.kind == "import" && f.import_body.is_none() {
            Some("its imported body isn't in the file".to_string())
        } else {
            [f.profile.as_deref(), f.path.as_deref()].into_iter().flatten().find(|p| gone.contains(p))
                .map(|p| format!("it needs {p}, which isn't in the tree"))
        };
        match why {
            Some(why) => {
                gone.insert(f.name.as_str());
                missing.push((f.name.clone(), why));
            }
            None => out.push(f.clone()),
        }
    }
    (out, missing)
}

fn suppress(d: &mut Value, names: &[(String, String)]) {
    for g in d["features"].as_array_mut().into_iter().flatten() {
        if names.iter().any(|x| g["name"] == x.0.as_str()) {
            g["suppressed"] = json!(true);
        }
    }
}

/// The tree built a feature at a time, each feature that doesn't build left suppressed, from the
/// choices the search got furthest with.
fn partial_tree(ctx: &mut Ctx) -> Option<Partial> {
    let (choices, mut picks) = match ctx.best.take() {
        Some(b) => {
            ctx.planes = b.planes;
            ctx.constraints = b.constraints;
            ctx.dimensions_only = b.dimensions_only;
            (b.choices, b.picks)
        }
        None => (Choices::new(), Picks::new()),
    };
    // a round the search had left out is tried again here, on each of its edge sets, so that it
    // is named with its reason if it stays suppressed
    let left: Vec<String> = picks.v.keys().filter_map(|k| k.strip_prefix("leave:").map(String::from)).collect();
    for name in &left {
        picks.v.shift_remove(&format!("leave:{name}"));
        picks.v.shift_remove(name);
    }
    ctx.left_out.clear();
    ctx.out.gave_up = None;
    ctx.hopeless = None;
    ctx.solid_wanted = false;
    ctx.refused_until = f64::INFINITY;
    // (the search's record of which face is which belongs to the last round it made: taken for
    // an earlier round it can leave that one with no edges)
    picks.known = None;
    let mut suppressed: Vec<(String, String)> = Vec::new();
    let mut missing: Vec<(String, String)> = Vec::new();
    let mut short: Vec<String> = Vec::new();
    let order: Vec<String> = ctx.feats.iter().filter(|f| f.kind != "sketch" && f.kind != "absorbed").map(|f| f.name.clone()).collect();
    // whether anything makes a solid so far
    let mut solid = false;
    let mut late = false;
    for name in &order {
        let Some(at) = ctx.feats.iter().position(|f| &f.name == name) else { continue };
        let f = ctx.feats[at].clone();
        if late {
            suppressed.push((name.clone(), "not tried: the time ran out".into()));
            continue;
        }
        let mut d = ctx.raw_design(&choices, &picks, Some(name));
        let pending = d.as_object_mut().and_then(|o| o.remove("pending"));
        if let Some(p) = pending.as_ref().and_then(Value::as_str) {
            if p != name || !["fillet", "chamfer"].contains(&f.kind.as_str()) {
                missing.push((name.clone(), "no way to make it was found".into()));
                ctx.feats.remove(at);
                continue;
            }
            // its edges: the first set that builds, else it stays suppressed on the first set
            let known = picks.known.clone();
            load_ref_edges(ctx);
            // (found on the body as built so far, without what already failed)
            suppress(&mut d, &suppressed);
            let mut cands = fillets::candidates(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()), ctx.ref_edges.as_deref().unwrap_or(&[]));
            // (as the search does: an edge it names may be gone before it)
            let less = cands.is_empty();
            if less {
                cands = fillets::candidates_less_one(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()));
            }
            let mut why = if ctx.ev.now() > ctx.deadline.get() { "not tried: the time ran out" } else { "its edges weren't found" }.to_string();
            let mut chosen = None;
            for (edges, amaps) in cands.iter().take(fillets::choice_limit(&f)) {
                let mut p2 = picks.with(name, edges_value(edges));
                p2.known = Some(Rc::new(amaps.clone()));
                let mut d = ctx.design(&choices, &p2, Some(name));
                suppress(&mut d, &suppressed);
                match ctx.ev.evaluate(&d) {
                    Some(e) if e.errors.is_empty() => {
                        chosen = Some(p2);
                        break;
                    }
                    Some(e) => why = format!("SolidCraft can't build it: {}", e.errors[0]),
                    None => {
                        why = "not tried: the time ran out".into();
                        late = true;
                        break;
                    }
                }
            }
            match chosen {
                Some(p2) => {
                    picks = p2;
                    if less {
                        short.push(name.clone());
                    }
                }
                None => {
                    let edges = cands.first().map_or_else(|| json!([]), |c| edges_value(&c.0));
                    picks = picks.with(name, edges);
                    suppressed.push((name.clone(), why));
                }
            }
            continue;
        }
        suppress(&mut d, &suppressed);
        match ctx.ev.evaluate(&d) {
            Some(e) if e.errors.is_empty() => solid |= e.volume.is_some_and(|v| v > 0.0),
            Some(e) => suppressed.push((name.clone(), format!("SolidCraft can't build it: {}", e.errors[0]))),
            None => {
                suppressed.push((name.clone(), "not tried: the time ran out".into()));
                late = true;
            }
        }
    }
    // the whole of it, less what a later pending feature cut off
    let mut design = loop {
        let mut d = ctx.raw_design(&choices, &picks, None);
        let pending = d.as_object_mut().and_then(|o| o.remove("pending"));
        let Some(p) = pending.as_ref().and_then(Value::as_str) else { break d };
        let at = ctx.feats.iter().position(|f| f.name == p)?;
        missing.push((p.to_string(), "no way to make it was found".into()));
        ctx.feats.remove(at);
    };
    suppress(&mut design, &suppressed);
    suppressed.retain(|x| design["features"].as_array().into_iter().flatten().any(|g| g["name"] == x.0.as_str()));
    solid.then_some(Partial { design, suppressed, missing, short })
}

/// The rebuild where nothing else matched, each step going on only from the few ways whose faces
/// lie most on the part's own surfaces: a wrong early step the box and volume let through is
/// otherwise never come back to. It has time of its own past the search's (`deadline`), except
/// where the host can't overrun (`Evaluator::may_overrun`): in the plugin, where an evaluation
/// takes much longer, that ran parts past the host's limit, and they came in as nothing rather
/// than as their solid.
fn by_surfaces(ctx: &mut Ctx, relax_first: bool, deadline: f64, budget: f64) -> Option<Value> {
    let until = if ctx.ev.may_overrun() && !ctx.keep_partial { ctx.ev.now() + 0.5 * budget } else { deadline };
    if ctx.ev.now() > until {
        return None;
    }
    ctx.deadline.set(until);
    ctx.last_deadline = until;
    ctx.first_until = until;
    ctx.refused_until = until;
    ctx.by_surfaces = true;
    ctx.left_out.clear();
    ctx.out.gave_up = None;
    ctx.hopeless = None;
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: ways ranked by the part's surfaces");
    }
    let found = search_again(ctx, relax_first);
    ctx.by_surfaces = false;
    found
}

/// The ways of constraining the sketches tried once more, after what they are tried with changed.
fn search_again(ctx: &mut Ctx, relax_first: bool) -> Option<Value> {
    ctx.solid = false;
    ctx.solid_wanted = false;
    ctx.dead_ends.clear();
    ctx.deepest = 0;
    ctx.deep_at = ctx.ev.now();
    for (constraints, dimensions_only) in [(true, false), (true, true), (false, false)] {
        ctx.constraints = constraints;
        ctx.dimensions_only = dimensions_only;
        ctx.unclosed.clear();
        ctx.closed.clear();
        ctx.hopeless = None;
        // (with the box check first, then without it where that check stopped something, as above)
        ctx.box_blocked = false;
        for relaxed in if relax_first { &[true][..] } else { &[false, true] } {
            if *relaxed && !relax_first && (!ctx.box_blocked || ctx.hopeless.is_some()) {
                break;
            }
            ctx.relax_box = *relaxed;
            let found = search(ctx, false);
            ctx.relax_box = false;
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

/// The rebuild with each sketch placed by the transform it keeps (`Sketch::kept_plane`), where no
/// other way matched. Tried from the start, those planes are one more choice for every sketch, and
/// searches that matched in seconds ran out of time.
fn by_kept_planes(ctx: &mut Ctx, relax_first: bool) -> Option<Value> {
    let new = |f: &Feature| f.sketch.as_ref().is_some_and(|sk| sk.kept_plane.is_some_and(|k| !sk.planes.first().is_some_and(|(p, _)| same_frame(p, &k))));
    if ctx.ev.now() > ctx.deadline.get() || !ctx.feats.iter().any(new) {
        return None;
    }
    let mut before = Vec::new();
    for (i, f) in ctx.feats.iter_mut().enumerate() {
        let Some(sk) = f.sketch.as_mut() else { continue };
        let Some(frame) = sk.kept_plane else { continue };
        before.push((i, sk.planes.clone()));
        sk.planes.retain(|(p, _)| !same_frame(p, &frame));
        sk.planes.insert(0, (frame, SKETCH_TRANSFORM.to_string()));
    }
    let gave_up = ctx.out.gave_up.take();
    ctx.left_out.clear();
    let found = search_again(ctx, relax_first);
    if found.is_none() {
        for (i, planes) in before {
            if let Some(sk) = ctx.feats[i].sketch.as_mut() {
                sk.planes = planes;
            }
        }
        ctx.out.gave_up = gave_up;
    }
    found
}

/// A point on each of the flat faces square to the sketch of `f` that lie farthest from its
/// plane, one on either side, among those of the body built before step `i`.
fn far_faces(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks, f: &Feature) -> Vec<Value> {
    let Some(sk) = ctx.by_fname(f.profile.as_deref().unwrap_or("")).cloned() else { return vec![] };
    let Some((n, t)) = sk.sketch.as_ref().and_then(|s| {
        let k = ctx.planes.get(&sk.name).copied().unwrap_or(0).min(s.planes.len().checked_sub(1)?);
        let ([_, _, n], t) = s.planes[k].0;
        Some((n, t))
    }) else { return vec![] };
    let d0 = design_before(ctx, sh, i, choices, picks);
    let faces = ctx.body_faces(&d0);
    let mut ends: [Option<(f64, Value)>; 2] = [None, None];
    for face in &faces {
        let Some(m) = face.get("plane_normal").filter(|v| !v.is_null()) else { continue };
        if (0..3).map(|k| m[k].as_f64().unwrap_or(0.0) * n[k]).sum::<f64>().abs() < 1.0 - 1e-8 {
            continue;
        }
        let height = (0..3).map(|k| (face["point"][k].as_f64().unwrap_or(0.0) - t[k] * 1000.0) * n[k]).sum::<f64>();
        if height.abs() <= 1e-6 {
            continue;
        }
        let end = &mut ends[usize::from(height < 0.0)];
        if end.as_ref().is_none_or(|e| height.abs() > e.0) {
            *end = Some((height.abs(), face["point"].clone()));
        }
    }
    ends.into_iter().flatten().map(|e| e.1).collect()
}

/// A matching design that ends on a solid copy of the sheet (`on_solid`), that body made sheet
/// metal again where SolidCraft recognises it and it still matches.
fn sheet_again(ctx: &mut Ctx, d: Value) -> Value {
    let Some(feats) = d["features"].as_array() else { return d };
    let Some(at) = feats.iter().rposition(|g| g["type"] == "combine" && g["name"].as_str().is_some_and(|n| n.ends_with(" (solid body)"))) else { return d };
    let body = feats[at]["target"].clone();
    if feats[at..].iter().any(|g| g["type"] == "sheet_recognize" && g["body"] == body) {
        return d;
    }
    let mut d2 = d.clone();
    let id = d["next_id"].as_i64().unwrap_or(0).max(feats.iter().filter_map(|g| g["id"].as_i64()).max().unwrap_or(0) + 1);
    let cut = feats[at]["name"].as_str().unwrap_or("").replace(" (solid body)", " (sheet)");
    d2["features"].as_array_mut().unwrap().push(json!({"id": id, "name": cut, "type": "sheet_recognize", "suppressed": false, "body": body}));
    d2["next_id"] = json!(id + 1);
    let r = ctx.ev.evaluate(&d2);
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: sheet metal again: volume {:?} errors {:?}", r.as_ref().and_then(|e| e.volume), r.as_ref().map(|e| e.errors.clone()));
    }
    if same(r.as_ref(), ctx.rf.as_ref()) {
        d2
    } else {
        d
    }
}

/// How a plane `half_turned_planes` adds is described (after how the plane it turns was read).
use crate::features::{same_frame, SKETCH_TRANSFORM};
const TURNED: &str = ", turned half round its normal";

/// A sketch every plane of which puts some of its points outside the part's box, where the same
/// planes turned half round their normals put them all inside: the face's axes the file gives can
/// run the other way from the sketch's (a cut on the side of a tube, drawn along it from the end
/// the tube starts at, landed beside it). Those turned planes are tried after the others. The
/// same is asked of the points the sketch's profile is drawn through alone: points of other
/// parts' edges brought into it may lie far off the part (a tab's sketch on a flange of a part
/// drawn in an assembly).
fn half_turned_planes(feats: &mut [Feature], lo: [f64; 3], hi: [f64; 3]) {
    let tol = REL * (0..3).map(|i| hi[i] - lo[i]).fold(f64::NEG_INFINITY, f64::max).max(1.0) + 1e-6;
    let outside = |pts: &[(f64, f64)], ([x, y, _], t): &crate::features::Frame| {
        pts.iter().filter(|(u, v)| (0..3).any(|i| {
            let w = (t[i] + u * x[i] + v * y[i]) * 1000.0;
            w < lo[i] - tol || w > hi[i] + tol
        })).count()
    };
    for f in feats.iter_mut().filter(|f| f.kind == "sketch") {
        let Some(sk) = f.sketch.as_mut() else { continue };
        if sk.planes.is_empty() || sk.points.is_empty() {
            continue;
        }
        let all: Vec<(f64, f64)> = sk.points.values().copied().collect();
        let mut on: BTreeSet<u32> = BTreeSet::new();
        for (n, (a, b)) in sk.lines.iter().enumerate() {
            if !sk.construction.contains(&n) {
                on.extend([*a, *b]);
            }
        }
        for (n, (c, a, b)) in sk.arcs.iter().enumerate() {
            if !sk.arc_construction.contains(&n) {
                on.extend([*c, *a, *b]);
            }
        }
        on.extend(sk.circles.iter().map(|(c, _)| *c));
        let drawn: Vec<(f64, f64)> = on.iter().filter_map(|k| sk.points.get(k).copied()).collect();
        // (each set of points asked only where no plane read keeps them all inside)
        let sets: Vec<&[(f64, f64)]> = [all.as_slice(), drawn.as_slice()]
            .into_iter()
            .filter(|pts| !pts.is_empty() && !sk.planes.iter().any(|(p, _)| outside(pts, p) == 0))
            .collect();
        if sets.is_empty() {
            continue;
        }
        let neg = |v: [f64; 3]| [-v[0], -v[1], -v[2]];
        let turned: Vec<_> = sk
            .planes
            .iter()
            .map(|(([x, y, n], t), how)| (([neg(*x), neg(*y), *n], *t), format!("{how}{TURNED}")))
            .filter(|(p, _)| sets.iter().any(|pts| outside(pts, p) == 0))
            .collect();
        sk.planes.extend(turned);
    }
}

/// Where a sketch on its plane `k` may be moved in that plane (mm along its x and y) for its
/// lines to lie on edges of the part's own solid: the moves that put a line on an edge of the
/// same length running the same way in the plane, those that put at least two lines on edges
/// first (at most three of them, none that leaves it where it is), each with how many lines it
/// puts on edges; and how many lie on edges where it is.
fn tab_shifts(ctx: &mut Ctx, prof: &str, k: usize) -> (usize, Vec<([f64; 2], usize)>) {
    load_ref_edges(ctx);
    let Some(sk) = ctx.by_fname(prof).and_then(|x| x.sketch.as_ref()) else { return (0, vec![]) };
    let Some((([x, y, n], t), _)) = sk.planes.get(k) else { return (0, vec![]) };
    let at = |p: (f64, f64)| [0, 1, 2].map(|i| (t[i] + p.0 * x[i] + p.1 * y[i]) * 1000.0);
    let lines: Vec<([f64; 3], [f64; 3])> = sk
        .lines
        .iter()
        .enumerate()
        .filter(|(m, _)| !sk.construction.contains(m))
        .filter_map(|(_, (a, b))| Some((at(*sk.points.get(a)?), at(*sk.points.get(b)?))))
        .filter(|(a, b)| dist(a, b) > 1.0)
        .collect();
    let edges: Vec<([f64; 3], [f64; 3])> = ctx.ref_edges.iter().flatten().map(|(s, e, _)| (*s, *e)).collect();
    let level = dot(n, &at((0.0, 0.0)));
    let on_edge = |a: &[f64; 3], b: &[f64; 3]| edges.iter().any(|(s, e)| (dist(s, a) < 0.05 && dist(e, b) < 0.05) || (dist(s, b) < 0.05 && dist(e, a) < 0.05));
    let mut cands: Vec<([f64; 3], usize)> = Vec::new();
    for (a, b) in &lines {
        for (s, e) in edges.iter().filter(|(s, e)| (dot(n, s) - level).abs() < 0.05 && (dot(n, e) - level).abs() < 0.05) {
            for (s, e) in [(s, e), (e, s)] {
                let d: [f64; 3] = [0, 1, 2].map(|i| s[i] - a[i]);
                if dist(&[0, 1, 2].map(|i| b[i] + d[i]), e) > 0.05 || d.iter().map(|c| c * c).sum::<f64>().sqrt() < 0.05 {
                    continue;
                }
                if cands.iter().any(|(c, _)| dist(c, &d) < 0.05) {
                    continue;
                }
                let moved = |p: &[f64; 3]| [0, 1, 2].map(|i| p[i] + d[i]);
                let score = lines.iter().filter(|(a, b)| on_edge(&moved(a), &moved(b))).count();
                cands.push((d, score));

            }
        }
    }
    let here = lines.iter().filter(|(a, b)| on_edge(a, b)).count();
    cands.retain(|(_, s)| *s >= 2);
    cands.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    (here, cands.iter().take(3).map(|(d, s)| ([round(dot(x, d), 6), round(dot(y, d), 6)], *s)).collect())
}

/// How much of a sketch's lines, the sketch on `plane`, lies along straight edges of the part's
/// own solid (mm in all): a line on the wrong plane seldom does.
fn along_edges(sk: &crate::features::Sketch, plane: &crate::features::Frame, edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> f64 {
    let ([x, y, _n], t) = plane;
    let at = |p: &(f64, f64)| [0, 1, 2].map(|i| (t[i] + p.0 * x[i] + p.1 * y[i]) * 1000.0);
    let mut sum = 0.0;
    for (_, (a, b)) in sk.lines.iter().enumerate().filter(|(m, _)| !sk.construction.contains(m)) {
        let (Some(a), Some(b)) = (sk.points.get(a).map(at), sk.points.get(b).map(at)) else { continue };
        let len = dist(&a, &b);
        if len < 1.0 {
            continue;
        }
        let d = [0, 1, 2].map(|i| (b[i] - a[i]) / len);
        // (how far along the line a point lies, where it lies on it)
        let on = |p: &[f64; 3]| {
            let v = [0, 1, 2].map(|i| p[i] - a[i]);
            let s = dot(&v, &d);
            (dist(p, &[0, 1, 2].map(|i| a[i] + s * d[i])) < 0.05).then_some(s)
        };
        let mut most: f64 = 0.0;
        for (s, e, m) in edges {
            if dist(m, &[0, 1, 2].map(|i| (s[i] + e[i]) / 2.0)) > 0.05 {
                continue;
            }
            if let (Some(p), Some(q)) = (on(s), on(e)) {
                most = most.max(p.max(q).min(len) - p.min(q).max(0.0));
            }
        }
        sum += most;
    }
    sum
}

/// How many of a sketch's points, placed on a plane, are ends of the part's own edges (mm).
fn corner_hits(pts: &[(f64, f64)], (axes, t): &([[f64; 3]; 3], [f64; 3]), edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> usize {
    pts.iter().filter(|(u, v)| {
        let w = [0, 1, 2].map(|i| (t[i] + u * axes[0][i] + v * axes[1][i]) * 1000.0);
        edges.iter().any(|(a, b, _)| [a, b].iter().any(|c| (0..3).all(|i| (c[i] - w[i]).abs() < 1e-3)))
    }).count()
}

/// Prefer frames that put more of the sketch's lines on edges of the reference solid.
/// The score is used only to order candidates. The complete solid still needs verification.
fn edge_alignment_rank(sk: &crate::features::Sketch, plane: &crate::features::Frame, edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> i64 {
    -(10.0 * along_edges(sk, plane, edges)).round() as i64
}

/// Which way a cut through all goes first, by the part's own solid: where the sketch's lines lie
/// along its edges before the sketch's plane and behind it (the cut runs through a wall on each
/// side), both ways; on one side only, that way. The usual order where its edges say nothing, and
/// where a mirror copies the cut (its edges on the other side are the copy's).
fn through_order(ctx: &mut Ctx, f: &Feature) -> [&'static str; 3] {
    let usual = ["positive", "negative", "symmetric"];
    if !f.through_all || f.kind != "cut" || ctx.feats.iter().any(|x| x.kind == "mirror" && (x.sources.is_empty() || x.sources.contains(&f.name))) {
        return usual;
    }
    let (levels, all) = levels_along(ctx, f);
    let cut_at = |along: f64| along > (0.2 * all).max(5.0);
    let (up, down) = (levels.iter().any(|l| l.0 > 0.05 && cut_at(l.1)), levels.iter().any(|l| l.0 < -0.05 && cut_at(l.1)));
    match (up, down) {
        (true, true) => ["symmetric", "positive", "negative"],
        (false, true) => ["negative", "positive", "symmetric"],
        _ => usual,
    }
}

/// Try a decoded equal-sided boss at its recorded span before exploring
/// one-sided alternatives. Other features retain the normal search order.
fn extrude_order(f: &Feature, usual: [&'static str; 3]) -> [&'static str; 3] {
    if !f.mid_plane && both_ways_spans(f).is_some() {
        ["symmetric", "positive", "negative"]
    } else {
        usual
    }
}

fn extrude_spans(f: &Feature, direction: &str, ends: &[(&str, f64)], spans: &HashMap<&str, f64>) -> Vec<Option<f64>> {
    let mut out = Vec::new();
    let recorded = (direction == "symmetric").then(|| both_ways_spans(f)).flatten().filter(|_| !f.mid_plane);
    if let Some(span) = recorded {
        out.push(Some(span));
    }
    out.extend(ends.iter().filter(|(dir, _)| *dir == direction).map(|(_, span)| Some(*span)));
    out.push(None);
    if let Some(span) = spans.get(direction).copied().filter(|v| *v > 1e-6) {
        if recorded != Some(span) {
            out.push(Some(span));
        }
    }
    out
}

/// The heights over a feature's sketch (mm along its normal) at which the part's own solid has
/// edges level with it, each with how much of the sketch's lines, moved there, lies along them
/// (mm); and how long those lines are in all.
fn levels_along(ctx: &mut Ctx, f: &Feature) -> (Vec<(f64, f64)>, f64) {
    load_ref_edges(ctx);
    let Some(sk_f) = ctx.by_fname(f.profile.as_deref().unwrap_or("")) else { return (vec![], 0.0) };
    let Some(sk) = sk_f.sketch.as_ref().filter(|s| !s.planes.is_empty()) else { return (vec![], 0.0) };
    let (([x, y, n], t), _) = &sk.planes[ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len() - 1)];
    let edges = ctx.ref_edges.as_deref().unwrap_or(&[]);
    let o = [0, 1, 2].map(|i| t[i] * 1000.0);
    let mut levels: Vec<f64> = Vec::new();
    for (a, b, _) in edges {
        let h = |p: &[f64; 3]| dot(&[0, 1, 2].map(|i| p[i] - o[i]), n);
        let (h0, h1) = (h(a), h(b));
        if (h0 - h1).abs() < 0.01 && !levels.iter().any(|l| (l - h0).abs() < 0.02) {
            levels.push(h0);
        }
    }
    let along = |h: f64| {
        let at = [0, 1, 2].map(|i| t[i] + h / 1000.0 * n[i]);
        along_edges(sk, &([*x, *y, *n], at), edges)
    };
    (levels.iter().map(|&h| (h, along(h))).collect(), along_whole(sk))
}

/// How long a sketch's lines are in all (mm), construction lines left out.
fn along_whole(sk: &crate::features::Sketch) -> f64 {
    let at = |p: &u32| sk.points.get(p).map(|q| (q.0 * 1000.0, q.1 * 1000.0));
    sk.lines
        .iter()
        .enumerate()
        .filter(|(m, _)| !sk.construction.contains(m))
        .filter_map(|(_, (a, b))| Some((at(a)?, at(b)?)))
        .map(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1))
        .sum()
}

/// Read edge coordinates and lengths together so their indices remain aligned.
fn reference_edge_data(records: &[Value]) -> (Vec<([f64; 3], [f64; 3], [f64; 3])>, Vec<Option<f64>>) {
    let point = |v: &Value| -> Option<[f64; 3]> {
        let a = v.as_array()?;
        if a.len() != 3 { return None; }
        let p = [a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?];
        p.iter().all(|x| x.is_finite()).then_some(p)
    };
    let mut edges = Vec::new();
    let mut lengths = Vec::new();
    for e in records {
        let (Some(a), Some(b), Some(m)) = (point(&e["start"]), point(&e["end"]), point(&e["mid"])) else { continue; };
        edges.push((a, b, m));
        lengths.push(e["length"].as_f64().filter(|v| v.is_finite()));
    }
    (edges, lengths)
}

/// Where each edge lies, however its curve was split: a closed one by its centre (it may start
/// anywhere on the curve), another by its middle; with its length.
fn edge_places(edges: &[([f64; 3], [f64; 3], [f64; 3])], lengths: &[Option<f64>]) -> Vec<(bool, [f64; 3], f64)> {
    edges.iter().zip(lengths).map(|((start, end, mid), length)| {
        let closed = dist(start, end) < 1e-6;
        let at = if closed { [0, 1, 2].map(|k| (start[k] + mid[k]) / 2.0) } else { *mid };
        (closed, at, length.unwrap_or(0.0))
    }).collect()
}

/// How many of the edges are edges of the reference too (within 0.01 mm).
fn edges_in_common(edges: &[(bool, [f64; 3], f64)], reference: &[(bool, [f64; 3], f64)]) -> usize {
    const TOL: f64 = 0.01;
    let cell = |at: &[f64; 3]| at.map(|c| (c / TOL).floor() as i64);
    let mut known: HashMap<(bool, [i64; 3]), Vec<&(bool, [f64; 3], f64)>> = HashMap::new();
    for e in reference {
        known.entry((e.0, cell(&e.1))).or_default().push(e);
    }
    edges.iter().filter(|(closed, at, length)| {
        let c = cell(at);
        (0..27).any(|n| {
            let near = [c[0] + n % 3 - 1, c[1] + n / 3 % 3 - 1, c[2] + n / 9 - 1];
            known.get(&(*closed, near)).into_iter().flatten().any(|q| dist(at, &q.1) <= TOL && (length - q.2).abs() <= TOL)
        })
    }).count()
}

/// The part's own solid's edges (start, end and middle, mm), read once.
fn load_ref_edges(ctx: &mut Ctx) {
    if ctx.ref_edges.is_none() {
        let reference = ctx.reference.clone();
        let all = ctx.ev.edges(&reference).and_then(|v| v.as_array().cloned()).unwrap_or_default();
        let (edges, lengths) = reference_edge_data(&all);
        ctx.ref_edge_lengths = lengths;
        ctx.ref_edges = Some(edges);
    }
}

/// Where a hole's sketch on its plane `k` may be moved in that plane (mm along its x and y) for
/// its points to lie on the axes of holes of radius `r` (mm) square to that plane in the part's
/// own solid (read from the arcs of its edges): the moves that put the most points there, more
/// than where it is and at least two (one for a sketch of one point), at most three of them.
fn hole_shifts(ctx: &mut Ctx, prof: &str, k: usize, r: f64) -> Vec<[f64; 2]> {
    load_ref_edges(ctx);
    let Some(sk) = ctx.by_fname(prof).and_then(|x| x.sketch.as_ref()) else { return vec![] };
    let Some((([x, y, n], t), _)) = sk.planes.get(k) else { return vec![] };
    let at = |p: (f64, f64)| [0, 1, 2].map(|i| (t[i] + p.0 * x[i] + p.1 * y[i]) * 1000.0);
    let mut pts: Vec<[f64; 3]> = Vec::new();
    for p in sk.points.values() {
        let w = at(*p);
        if !pts.iter().any(|q| dist(q, &w) < 0.05) {
            pts.push(w);
        }
    }
    let level = dot(n, &at((0.0, 0.0)));
    // the centres of the arcs of radius r whose circles are square to the plane, put on it
    let mut centres: Vec<[f64; 3]> = Vec::new();
    for (a, b, m) in ctx.ref_edges.iter().flatten() {
        let (u, w) = ([0, 1, 2].map(|i| m[i] - a[i]), [0, 1, 2].map(|i| b[i] - a[i]));
        let c = if dist(a, b) < 1e-6 {
            // a whole circle (it starts where it ends): its middle is across from its start
            if dot(&u, n).abs() > 1e-3 * dot(&u, &u).sqrt() {
                continue;
            }
            [0, 1, 2].map(|i| (a[i] + m[i]) / 2.0)
        } else {
            let nn = cross(&u, &w);
            let l2 = dot(&nn, &nn);
            if l2 < 1e-12 || dot(&nn, n).abs() < 0.999 * l2.sqrt() {
                continue;
            }
            let (uu, ww) = (dot(&u, &u), dot(&w, &w));
            let q = cross(&[0, 1, 2].map(|i| uu * w[i] - ww * u[i]), &nn);
            [0, 1, 2].map(|i| a[i] + q[i] / (2.0 * l2))
        };
        let off = dot(n, &c) - level;
        if (dist(&c, a) - r).abs() > 0.01 || off.abs() > 20.0 {
            continue;
        }
        let c = [0, 1, 2].map(|i| c[i] - off * n[i]);
        if !centres.iter().any(|q| dist(q, &c) < 0.05) {
            centres.push(c);
        }
    }
    let score = |d: &[f64; 3]| pts.iter().filter(|p| centres.iter().any(|c| dist(&[0, 1, 2].map(|i| p[i] + d[i]), c) < 0.05)).count();
    let here = score(&[0.0; 3]);
    let least = if pts.len() == 1 { 1 } else { 2 };
    let mut cands: Vec<([f64; 3], usize)> = Vec::new();
    for p in &pts {
        for c in &centres {
            let d = [0, 1, 2].map(|i| c[i] - p[i]);
            if dot(&d, &d) < 0.0025 || cands.iter().any(|(e, _)| dist(e, &d) < 0.05) {
                continue;
            }
            let s = score(&d);
            if s > here && s >= least {
                cands.push((d, s));
            }
        }
    }
    cands.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    cands.iter().take(3).map(|(d, _)| [round(dot(x, d), 6), round(dot(y, d), 6)]).collect()
}

fn dist(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum::<f64>().sqrt()
}

/// The body a cut was refused on where SolidCraft refuses it as sheet metal only (across a
/// bend, leaving walls not square to the sheet, ending inside a bend): the message's body name,
/// in backquotes.
fn refused_on_sheet(msg: &str) -> Option<String> {
    // (not other cuts SolidCraft refuses on sheet metal, such as one along a bore)
    let sheet_only = ["not supported yet at a slant, on a roll or across a bend", "leaves walls that are not square to the sheet", "leave walls that are not square to the sheet", "cut a fold of a wall of the cut on", "can't be kept in the sheet yet"];
    if !sheet_only.iter().any(|s| msg.contains(s)) {
        return None;
    }
    let rest = msg.strip_prefix('`')?;
    Some(rest[..rest.find("`:")?].to_string())
}

/// The feature SolidCraft refused most often as not supported yet, and its message.
fn refused_most(ctx: &Ctx) -> Option<String> {
    ctx.feats
        .iter()
        .filter_map(|f| {
            let (errs, _) = ctx.fails.get(&f.name)?;
            let (m, n) = errs.iter().filter(|(m, _)| m.contains("not supported yet")).max_by_key(|(m, n)| (**n, std::cmp::Reverse((*m).clone())))?;
            Some((*n, format!("{} ({}): refused {n}× ({m})", f.name, f.kind)))
        })
        .max_by_key(|(n, _)| *n)
        .map(|(_, s)| s)
}

/// How many rounds and chamfers a tree may leave out.
const MAX_LEFT_OUT: usize = 3;

/// The round or chamfer the search got no further than because SolidCraft refused it every way it
/// was tried, and its message (`left_out::refusal`; another edge set may be no edge to round).
fn refused_round(ctx: &Ctx) -> Option<(String, String)> {
    let f = ctx.feats.get(ctx.deepest).filter(|f| ["fillet", "chamfer"].contains(&f.kind.as_str()) && !f.full_round)?;
    let (errs, built) = ctx.fails.get(&f.name)?;
    if *built > 0 || ctx.left_out.iter().any(|x| x.0 == f.name) {
        return None;
    }
    let (m, _) = errs.iter().filter(|(m, _)| crate::left_out::refusal(m)).max_by_key(|(m, n)| (**n, std::cmp::Reverse((*m).clone())))?;
    Some((f.name.clone(), m.clone()))
}

/// The furthest feature the search got to, where no build matched, and what became of it: the
/// error SolidCraft gave it most often, or (where it built) that no build of it could still
/// become the part.
fn stuck_at(ctx: &Ctx) -> Option<String> {
    let f = ctx.feats.get(ctx.deepest)?;
    let (errs, built) = ctx.fails.get(&f.name).cloned().unwrap_or_default();
    let top = errs.iter().max_by_key(|(m, n)| (**n, std::cmp::Reverse((*m).clone()))).map(|(m, n)| (m.clone(), *n));
    let why = match top {
        Some((m, n)) if built == 0 => format!("never builds ({n}×: {m})"),
        Some((m, n)) => format!("builds {built}×, but never as the part (refused {n}×: {m})"),
        None if built > 0 => format!("builds {built}×, but never as the part (outside its box, or too much or too little material for what follows)"),
        None => "never tried".to_string(),
    };
    Some(format!("{} ({}): {}", f.name, f.kind, why))
}

/// Try the candidates the file leaves open (sketch planes, revolve axes and sides, extrude
/// directions); the first design whose rebuild matches, or None.
fn search(ctx: &mut Ctx, guided: bool) -> Option<Value> {
    let extr: Vec<String> = ctx.feats.iter().filter(|f| f.kind == "boss" || f.kind == "cut").map(|f| f.name.clone()).collect();
    let revs: Vec<String> = ctx.feats.iter().filter(|f| f.kind == "revolve" || f.kind == "revcut").map(|f| f.name.clone()).collect();
    let sk_list: Vec<(String, usize, Vec<usize>)> = ctx
        .feats
        .iter()
        .filter(|f| f.kind == "sketch")
        .map(|f| {
            let s = f.sketch.as_ref().unwrap();
            // (a sketched bend's sketch takes its plane as the bend is made: the one whose line
            // lies on the sheet)
            let folded = ctx.feats.iter().any(|x| x.kind == "sheetfold" && x.profile.as_deref() == Some(f.name.as_str()));
            (f.name.clone(), if folded { s.planes.len().min(1) } else { s.planes.len() }, s.alt_centres.keys().copied().collect())
        })
        .collect();
    let rev_opts: Vec<Vec<(usize, i64)>> = revs
        .iter()
        .map(|r| {
            let f = ctx.by_fname(r).unwrap();
            let sk = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|s| s.sketch.as_ref());
            let n = sk.map_or(0, |s| design::revolve_axis_options(s).len()).min(8);
            (0..n).flat_map(|a| [(a, 1), (a, -1)]).collect()
        })
        .collect();
    // arcs whose centre the file leaves open: none turned first, then each sketch's alone, then all
    let alts: Vec<&(String, usize, Vec<usize>)> = sk_list.iter().filter(|s| !s.2.is_empty()).collect();
    let mut arc_opts: Vec<Vec<(String, Vec<usize>)>> = vec![vec![]];
    for s in &alts {
        arc_opts.push(vec![(format!("arcs:{}", s.0), s.2.clone())]);
        if s.2.len() > 1 {
            for n in &s.2 {
                arc_opts.push(vec![(format!("arcs:{}", s.0), vec![*n])]);
            }
        }
    }
    if alts.len() > 1 {
        arc_opts.push(alts.iter().map(|s| (format!("arcs:{}", s.0), s.2.clone())).collect());
    }
    // every part is built in sequence (see the Python): plain extrude-and-cut parts used to try
    // direction sets only, and missed a boss read as a cut, starts from a face, stray loops
    let seq = true;
    let options = ["positive", "negative", "symmetric"];
    let mut tries = 0usize;
    let mut done: HashSet<String> = HashSet::new();
    let mut stuck: Vec<Stuck> = Vec::new();
    // each sketch's planes, those that put its points inside the part's box first (a sketch on a
    // face of the part lies on the part; a cut's outline may reach past it, so it only orders)
    let rbox = ctx.rf.as_ref().and_then(|r| r.lo.zip(r.hi));
    if ctx.feats.iter().any(|f| f.kind == "sheettab" || f.sketch.as_ref().is_some_and(|s| s.planes.len() > 1 && !s.lines.is_empty())) {
        load_ref_edges(ctx);
    }
    let next_sketches: HashSet<String> = ctx.feats.iter()
        .filter(|f| matches!(f.kind.as_str(), "boss" | "cut") && f.end_type == Some(2))
        .filter_map(|f| f.profile.clone()).collect();
    if ctx.ref_planes.is_none() && ctx.feats.iter().any(|f| next_sketches.contains(&f.name)
        && f.sketch.as_ref().is_some_and(|s| s.planes.len() > 1)) {
        let reference = ctx.reference.clone();
        ctx.ref_planes = Some(flat_planes(ctx.ev, &reference));
    }
    // the part's own round faces, where an extruded sketch has circles or arcs on more than one plane
    if ctx.ref_faces.is_none() && ctx.feats.iter().any(|f| f.sketch.as_ref().is_some_and(|s| s.planes.len() > 1 && !(s.circles.is_empty() && s.arcs.is_empty()))) {
        let reference = ctx.reference.clone();
        ctx.ref_faces = Some(fillets::body_faces(&reference, ctx.ev));
    }
    let plane_orders: Vec<Vec<usize>> = sk_list
        .iter()
        .map(|(name, n, _)| {
            let sk = ctx.by_fname(name).and_then(|f| f.sketch.as_ref()).unwrap();
            // (the points the file keeps for relations only, no curve through them, aren't counted:
            // one may lie far off the part)
            let pts = drawn_points(sk);
            // (how many points lie outside, then how far in all, to the next mm: a cut's outline
            // that reaches past the part on every plane is nearest it on its own)
            let outside = |k: usize| -> (usize, i64) {
                let Some(rf) = ctx.rf.as_ref() else { return (0, 0) };
                let (Some(lo), Some(hi)) = (rf.lo, rf.hi) else { return (0, 0) };
                // (two sketches of one name: the one found may have fewer planes)
                let Some(&(([x, y, _], t), _)) = sk.planes.get(k) else { return (usize::MAX, 0) };
                let tol = REL * (0..3).map(|i| hi[i] - lo[i]).fold(f64::NEG_INFINITY, f64::max).max(1.0) + 1e-6;
                let mut count = 0;
                let mut far = 0.0;
                for (u, v) in &pts {
                    let w = [0, 1, 2].map(|i| (t[i] + u * x[i] + v * y[i]) * 1000.0);
                    let past: f64 = (0..3).map(|i| (lo[i] - tol - w[i]).max(0.0) + (w[i] - hi[i] - tol).max(0.0)).sum();
                    if past > 0.0 {
                        count += 1;
                        far += past;
                    }
                }
                (count, far.round() as i64)
            };
            // a hole placed on a 3D sketch's points is drilled square to the plane the search gives
            // that sketch: the plane whose normal leaves its points on the part's outside along it
            // (the face the hole wizard put them on) first, to the next 0.1 mm
            let hole_sketch = ctx.feats.iter().any(|f| f.kind == "hole" && f.profile.as_deref() == Some(name.as_str()));
            let off_face = |k: usize| -> i64 {
                if !hole_sketch {
                    return 0;
                }
                let Some(rf) = ctx.rf.as_ref() else { return 0 };
                let (Some(lo), Some(hi)) = (rf.lo, rf.hi) else { return 0 };
                let Some(&(([x, y, _], t), _)) = sk.planes.get(k) else { return 0 };
                let nrm = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
                // the box's extent along the normal
                let (mut a, mut b) = (0.0, 0.0);
                for i in 0..3 {
                    let (p, q) = (lo[i] * nrm[i], hi[i] * nrm[i]);
                    a += p.min(q);
                    b += p.max(q);
                }
                let mut far = 0.0;
                for (u, v) in sk.points.values() {
                    let s: f64 = (0..3).map(|i| (t[i] + u * x[i] + v * y[i]) * 1000.0 * nrm[i]).sum();
                    far += (s - a).abs().min((b - s).abs());
                }
                (far * 10.0).round() as i64
            };
            // a sheet's plate in a part with sketched bends: the flat sheet reaches past the folded
            // part's box on every plane, but its faces are where the bends' sketches lie (on one
            // of their planes): those planes first
            let thick = ctx.feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm).unwrap_or(0.0) / 1000.0;
            let plate = ctx.feats.iter().any(|x| x.kind == "sheetbase" && x.profile.as_deref() == Some(name.as_str()));
            let folds: Vec<([f64; 3], f64)> = if plate {
                ctx.feats
                    .iter()
                    .filter(|x| x.kind == "sheetfold")
                    .filter_map(|x| ctx.by_fname(x.profile.as_deref().unwrap_or("")).and_then(|s| s.sketch.as_ref()))
                    .flat_map(|s| {
                        // (only the planes that put the bend's line inside the part: it lies on it)
                        let line: Vec<(f64, f64)> = (0..s.lines.len()).find(|n| !s.construction.contains(n)).map_or(vec![], |n| vec![s.points[&s.lines[n].0], s.points[&s.lines[n].1]]);
                        s.planes
                            .iter()
                            .filter(move |(([x, y, _], t), _)| {
                                let Some((lo, hi)) = rbox else { return true };
                                let tol = REL * (0..3).map(|i| hi[i] - lo[i]).fold(f64::NEG_INFINITY, f64::max).max(1.0) + 1e-6;
                                line.iter().all(|(u, v)| (0..3).all(|i| {
                                    let w = (t[i] + u * x[i] + v * y[i]) * 1000.0;
                                    w > lo[i] - tol && w < hi[i] + tol
                                }))
                            })
                            .map(|(([_, _, nn], t), _)| (*nn, nn[0] * t[0] + nn[1] * t[1] + nn[2] * t[2]))
                            .collect::<Vec<_>>()
                    })
                    .collect()
            } else {
                vec![]
            };
            let on_fold = |k: usize| -> usize {
                let Some(&(([_, _, nn], t), _)) = sk.planes.get(k) else { return 1 };
                let d = nn[0] * t[0] + nn[1] * t[1] + nn[2] * t[2];
                let hit = folds.iter().any(|(m, e)| {
                    let dot = nn[0] * m[0] + nn[1] * m[1] + nn[2] * m[2];
                    dot.abs() > 1.0 - 1e-9 && [0.0, thick, -thick].iter().any(|s| (dot.signum() * e - d - s).abs() < 1e-7)
                });
                usize::from(!folds.is_empty() && !hit)
            };
            // a tab's outline lies inside the part turned half round too: the plane that puts more
            // of it along the part's own edges first
            let tab = ctx.feats.iter().any(|x| x.kind == "sheettab" && x.profile.as_deref() == Some(name.as_str()));
            let off_edges = |k: usize| -> i64 {
                match (sk.planes.get(k), &ctx.ref_edges) {
                    (Some((p, _)), Some(e)) if tab => -(along_edges(sk, p, e).round() as i64),
                    _ => 0,
                }
            };
            let mut ks: Vec<usize> = (0..*n).collect();
            // (planes turned half round, see `half_turned_planes`, after all the file gives where
            // one of those keeps most of the sketch's points on the part: a cut's outline may
            // reach past the part on the right one; first where every one puts most beside it)
            let is_turned = |k: usize| sk.planes.get(k).is_some_and(|(_, how)| how.ends_with(TURNED));
            let beside = (0..*n).filter(|k| !is_turned(*k)).map(|k| outside(k).0).min().is_some_and(|c| 2 * c > pts.len());
            // (and the face the sketch is on turned, where that face as read puts all its points
            // beside the part and turned at most a quarter of them (a construction point may
            // reach past it): the face's axes run the other way, whatever another plane read for
            // it does)
            let face = |k: usize| sk.planes.get(k).is_some_and(|(_, how)| how.contains("face the sketch is on"));
            let face_turned = |k: usize| {
                let Some((_, how)) = sk.planes.get(k) else { return false };
                let base = how.trim_end_matches(TURNED);
                face(k) && 4 * outside(k).0 <= pts.len() && (0..*n).any(|j| !is_turned(j) && sk.planes.get(j).is_some_and(|(_, h)| h == base) && outside(j).0 == pts.len())
            };
            let turned = |k: usize| is_turned(k) && !beside && !face_turned(k);
            let aligned = |k: usize| match (sk.planes.get(k), &ctx.ref_edges) {
                (Some((p, _)), Some(e)) if !tab && !hole_sketch => edge_alignment_rank(sk, p, e),
                _ => 0,
            };
            // (a cut's outline may well reach past the part, so where enough of its lines lie
            // along the part's own edges, those say more than its points beside it)
            let users: Vec<&Feature> = ctx.feats.iter().filter(|f| f.kind != "sketch" && f.profile.as_deref() == Some(name.as_str())).collect();
            let cut_only = !users.is_empty() && users.iter().all(|f| f.kind == "cut" && f.alt_kind.is_none());
            let on_edges = |k: usize| -> i64 {
                let rank = aligned(k);
                if cut_only && -rank as f64 >= along_whole(sk) { rank } else { 0 }
            };
            // (before that, a cut's points on the part's own corners: most of them there is surer
            // than lines along edges, which a part's mirrored side often has too)
            let on_corners = |k: usize| -> i64 {
                match (sk.planes.get(k), &ctx.ref_edges) {
                    (Some((p, _)), Some(e)) if cut_only => {
                        let hits = corner_hits(&pts, p, e);
                        if hits >= 4 && 2 * hits >= pts.len() && along_edges(sk, &sk.planes[k].0, e) > 0.0 { -(hits as i64) } else { 0 }
                    }
                    _ => 0,
                }
            };
            let center_rank = |k: usize| !sk.planes.get(k).is_some_and(|(frame, _)| first_extrude_plane_matches(ctx.feats, name, frame));
            // (a sketch on an offset plane lies where no face need be)
            let unsupported = |k: usize| next_sketches.contains(name) && !sk.planes[k].1.ends_with("(on the offset plane)") && ctx.ref_planes.as_ref().is_some_and(|planes|
                !planes.is_empty() && !plane_has_reference_support(&sk.planes[k].0, planes));
            // circles and arcs drawn where the part has a round face of that size about their axis
            let extruded = users.iter().any(|f| matches!(f.kind.as_str(), "boss" | "cut"));
            let off_rounds = |k: usize| -> i64 {
                match (sk.planes.get(k), &ctx.ref_faces) {
                    (Some((p, _)), Some(faces)) if extruded => -(on_rounds(sk, p, faces) as i64),
                    _ => 0,
                }
            };
            // the ends of an extrusion's own depth say which plane it starts from
            let unrecorded = |k: usize| extrudeends::depth_misfit(ctx.feats, name, &sk.planes[k].0);
            // (the sketch's own transform before what was worked out from its plane)
            let worked_out = |k: usize| sk.planes.get(k).is_none_or(|(_, how)| how != SKETCH_TRANSFORM);
            ks.sort_by_cached_key(|k| ((unrecorded(*k), unsupported(*k)), worked_out(*k), turned(*k), on_fold(*k), center_rank(*k), end_face_plane_rank(ctx.feats, name, &sk.planes[*k].1), (off_rounds(*k), on_corners(*k), on_edges(*k)), outside(*k), off_edges(*k), off_face(*k), aligned(*k),
                if guided { plane_source_rank(&sk.planes[*k].1) } else { 0 })); // stable
            ks
        })
        .collect();
    let mut plane_sets = PlaneSets::new(&plane_orders, guided);
    let rev_sizes: Vec<usize> = rev_opts.iter().map(|o| o.len()).collect();

    // built in sequence, each extrude's direction is chosen as it is built: one set is enough
    let dir_sets: Vec<Vec<usize>> = if seq { vec![vec![0; extr.len()]] } else { Product::new(vec![3; extr.len()]).collect() };
    while let Some(pc) = plane_sets.next() {
        let pc = &pc;
        // the last sketch whose frame has to change for any of the arc and revolve choices to get
        // further than these did; None where one got through
        let mut all_stuck = Some(None::<usize>);
        for ac in &arc_opts {
            let mut revolve_sets = Product::new(rev_sizes.clone());
            while let Some(rc) = revolve_sets.next() {
                let rc = &rc;
                for dc in &dir_sets {
                    if ctx.late() {
                        return None;
                    }
                    let key = format!("{pc:?}|{ac:?}|{rc:?}");
                    if seq && done.contains(&key) {
                        continue; // directions are chosen in sequence: once per plane/arc/revolve choice
                    }
                    if let Some(s) = stuck.iter().find(|s| s.holds(pc, ac, rc)) {
                        all_stuck = all_stuck.map(|k| k.max(s.last_frame()));
                        revolve_sets.skip_past(s.revolves.last().map(|x| x.0));
                        continue;
                    }
                    tries += 1;
                    if tries > MAX_TRIES {
                        return None;
                    }
                    let mut choices: Choices = HashMap::new();
                    for (k, v) in ac {
                        choices.insert(k.clone(), json!(v));
                    }
                    for (f, c) in extr.iter().zip(dc) {
                        choices.insert(f.clone(), json!([options[*c], null]));
                    }
                    for ((f, i), opts) in revs.iter().zip(rc).zip(&rev_opts) {
                        let (a, s) = opts[*i];
                        choices.insert(f.clone(), json!([a, s]));
                    }
                    ctx.planes = sk_list.iter().zip(pc).map(|(s, i)| (s.0.clone(), *i)).collect();
                    let mut found: Option<Value> = None;
                    let mut count = tries;
                    let mut sink = |c: &mut Ctx, d: Value| -> bool {
                        if c.judge(&d) {
                            found = Some(c.instead.take().unwrap_or(d));
                            return true;
                        }
                        count += 1;
                        count > MAX_TRIES
                    };
                    if seq {
                        done.insert(key);
                        ctx.reach = None;
                        sequential(ctx, &choices, &mut sink);
                        let reached = ctx.reach.take();
                        match reached.filter(|&at| at < ctx.feats.len()) {
                            Some(at) if !ctx.late() => {
                                // (its own profile's frame and its own axis with those before it)
                                let before: HashSet<&str> = ctx.feats[..=at].iter().map(|x| x.name.as_str()).collect();
                                let s = Stuck {
                                    arcs: alts.iter().filter(|s| before.contains(s.0.as_str())).map(|s| {
                                        let key = format!("arcs:{}", s.0);
                                        let turned = arcs_of(ac, &key).cloned();
                                        (key, turned)
                                    }).collect(),
                                    frames: sk_list.iter().enumerate().filter(|(_, s)| before.contains(s.0.as_str())).map(|(j, _)| (j, pc[j])).collect(),
                                    revolves: revs.iter().enumerate().filter(|(_, r)| before.contains(r.as_str())).map(|(j, _)| (j, rc[j])).collect(),
                                };
                                all_stuck = all_stuck.map(|k| k.max(s.last_frame()));
                                revolve_sets.skip_past(s.revolves.last().map(|x| x.0));
                                stuck.push(s);
                            }
                            _ => all_stuck = None,
                        }
                    } else {
                        with_fillets(ctx, &choices, &Picks::new(), &mut sink);
                    }
                    tries = count;
                    if found.is_some() {
                        return found;
                    }
                    if tries > MAX_TRIES {
                        return None;
                    }
                }
            }
        }
        if let Some(k) = all_stuck {
            plane_sets.skip_past(k);
        }
    }
    None
}

/// The curves of the sketch's loops that reach past the part's box, the sketch on `plane`.
fn outside_loops(sk: &crate::features::Sketch, plane: &crate::features::Frame, rf: Option<&Eval>) -> Vec<String> {
    let Some(rf) = rf else { return vec![] };
    let (Some(rlo), Some(rhi)) = (rf.lo, rf.hi) else { return vec![] };
    let ([ax, ay, _n], t) = *plane;
    let tol = REL * (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0) + 1e-6;
    let mut out_ids: Vec<String> = Vec::new();
    for (ids, poly) in design::loops(sk) {
        for &(u, v) in &poly {
            let w = [0, 1, 2].map(|k| (t[k] + u * ax[k] + v * ay[k]) * 1000.0);
            if (0..3).any(|k| w[k] < rlo[k] - tol || w[k] > rhi[k] + tol) {
                out_ids.extend(ids.iter().cloned());
                break;
            }
        }
    }
    out_ids.sort();
    out_ids.dedup();
    out_ids
}

/// Alternative disk profiles for a sketch of concentric circles. The default
/// nesting uses the outer disk. A feature may instead select an inner disk,
/// with the other circles excluded from that feature's profile.
fn nested_circle_drops(sk: &Sketch) -> Vec<Vec<String>> {
    if sk.lines.iter().enumerate().any(|(i, _)| !sk.construction.contains(&i))
        || sk.arcs.iter().enumerate().any(|(i, _)| !sk.arc_construction.contains(&i) && !sk.construction_arcs.contains(&i))
        || !sk.ellipses.is_empty() || !sk.conics.is_empty() || !sk.splines.is_empty() {
        return vec![];
    }
    let mut circles = Vec::new();
    for (i, &(id, r)) in sk.circles.iter().enumerate() {
        if sk.construction_circles.contains(&i) { continue; }
        let Some(&p) = sk.points.get(&id) else { return vec![] };
        circles.push((i, p, r));
    }
    if !(2..=4).contains(&circles.len())
        || circles.iter().any(|(_, p, r)| !r.is_finite() || *r <= 0.0 || (p.0 - circles[0].1.0).hypot(p.1 - circles[0].1.1) > 1e-9
            || !p.0.is_finite() || !p.1.is_finite()) {
        return vec![];
    }
    let mut by_radius = circles.clone();
    by_radius.sort_by(|a, b| a.2.total_cmp(&b.2));
    if by_radius.windows(2).any(|w| w[1].2 - w[0].2 <= 1e-9) {
        return vec![];
    }
    // With three or more rings the default includes alternating regions, so
    // the outer disk alone is also a distinct candidate.
    let count = if by_radius.len() == 2 { 1 } else { by_radius.len() };
    by_radius.iter().take(count).map(|(keep, _, _)| {
        circles.iter().filter(|(i, _, _)| i != keep).map(|(i, _, _)| format!("c{}", i + 1)).collect()
    }).collect()
}

/// A saved feature can select the interior contour of a nested sketch. Try each
/// distinct boundary alone when the file has no explicit contour selection.
fn nested_loop_drops(sk: &Sketch) -> Vec<Vec<String>> {
    let loops = design::loops(sk);
    if !(2..=4).contains(&loops.len()) { return vec![]; }
    if !loops.iter().enumerate().any(|(i, (_, p))| loops.iter().enumerate().any(|(j, (_, q))|
        i != j
        // (most of it, not its first point alone: a circle inscribed in a square touches it there)
        && p.iter().filter(|&&v| design::inside(v, q)).count() * 2 > p.len())) { return vec![]; }
    let mut ids = HashSet::new();
    if loops.iter().flat_map(|(curves, _)| curves).any(|c| !ids.insert(c.clone())) { return vec![]; }
    loops.iter().enumerate().map(|(keep, _)| loops.iter().enumerate()
        .filter(|(i, _)| *i != keep).flat_map(|(_, (curves, _))| curves.iter().cloned()).collect()).collect()
}

/// The loop around all the others, to be left out: a sketch that repeats the part's own outline
/// round what it cuts (a plate's lettered pocket, leaving its rim).
fn outer_loop_drop(sk: &Sketch) -> Option<Vec<String>> {
    let loops = design::loops(sk);
    if loops.len() < 3 { return None; }
    let holds = |q: &[(f64, f64)], p: &[(f64, f64)]| p.iter().filter(|&&v| design::inside(v, q)).count() * 2 > p.len();
    let outer = (0..loops.len()).find(|&i| (0..loops.len()).all(|j| i == j || holds(&loops[i].1, &loops[j].1)))?;
    Some(loops[outer].0.clone())
}

/// Disks crossing separate straight-line contours. Such contours cannot be
/// classified as nested from a single test point.
fn overlapping_circle_drops(sk: &Sketch) -> Vec<(usize, Vec<String>)> {
    if sk.circles.is_empty() || sk.lines.is_empty() || sk.circles.len() > 4 || sk.lines.len() > 128 {
        return vec![];
    }
    let loops = design::loops(sk);
    if !(2..=4).contains(&loops.len()) { return vec![]; }
    let mut out = Vec::new();
    for (i, (curves, _)) in loops.iter().enumerate() {
        if curves.len() != 1 { continue; }
        let Some(c) = curves[0].strip_prefix('c').and_then(|s| s.parse::<usize>().ok()).and_then(|n| n.checked_sub(1)) else { continue };
        let Some(&(pid, radius)) = sk.circles.get(c) else { continue };
        let Some(&(cx, cy)) = sk.points.get(&pid) else { continue };
        if !radius.is_finite() || radius <= 0.0 { continue; }
        let others: Vec<_> = loops.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, (cs, _))| cs).collect();
        let line_index = |s: &str| s.strip_prefix('l').and_then(|v| v.parse::<usize>().ok()).and_then(|n| n.checked_sub(1));
        if !others.iter().all(|cs| !cs.is_empty() && cs.iter().all(|s| line_index(s).is_some())) { continue; }
        let crosses = |s: &str| {
            let Some(&(a, b)) = line_index(s).and_then(|n| sk.lines.get(n)) else { return false };
            let (Some(&(ax, ay)), Some(&(bx, by))) = (sk.points.get(&a), sk.points.get(&b)) else { return false };
            let (dx, dy) = (bx - ax, by - ay);
            let len2 = dx * dx + dy * dy;
            if len2 == 0.0 { return false; }
            let t = (((cx - ax) * dx + (cy - ay) * dy) / len2).clamp(0.0, 1.0);
            let nearest = (ax + t * dx - cx).hypot(ay + t * dy - cy);
            let farthest = (ax - cx).hypot(ay - cy).max((bx - cx).hypot(by - cy));
            nearest < radius - 1e-9 && farthest > radius + 1e-9
        };
        if others.iter().any(|cs| cs.iter().any(|s| crosses(s))) {
            out.push((c, others.iter().flat_map(|cs| cs.iter().cloned()).collect()));
        }
    }
    out
}

/// Order crossing disks using curved edges on the reference solid. This only
/// changes the order of alternatives, and requires a unique supported disk.
fn supported_circle_drop(
    sk: &Sketch, frame: &crate::features::Frame, edges: &[([f64; 3], [f64; 3], [f64; 3])],
    lengths: &[Option<f64>],
) -> Option<Vec<String>> {
    if edges.is_empty() { return None; }
    let ([x, y, normal], origin) = frame;
    if (dot(normal, normal) - 1.0).abs() > 1e-6 { return None; }
    let mut supported = Vec::new();
    for (c, drop) in overlapping_circle_drops(sk) {
        let (pid, radius) = sk.circles[c];
        let &(u, v) = sk.points.get(&pid)?;
        let center = [0, 1, 2].map(|j| (origin[j] + u * x[j] + v * y[j]) * 1000.0);
        let radius = radius * 1000.0;
        let matched = edges.iter().enumerate().any(|(i, (a, b, mid))| {
            if ![a, b, mid].iter().all(|p| p.iter().all(|v| v.is_finite())) { return false; }
            if dist(a, b) < 0.01 {
                // Closed rims have coincident endpoints. Require an antipodal
                // midpoint and a length agreeing with the circumference.
                let Some(length) = lengths.get(i).copied().flatten().filter(|v| v.is_finite()) else { return false; };
                if (length - 2.0 * std::f64::consts::PI * radius).abs() > 0.001_f64.max(radius * 1e-6) { return false; }
                let va = [0, 1, 2].map(|j| a[j] - center[j]);
                let vm = [0, 1, 2].map(|j| mid[j] - center[j]);
                let ha = dot(&va, normal);
                let hm = dot(&vm, normal);
                if (ha - hm).abs() >= 0.001
                    || dist(&[0, 1, 2].map(|j| va[j] + vm[j]), &[0, 1, 2].map(|j| 2.0 * ha * normal[j])) >= 0.001 {
                    return false;
                }
            } else if dist(mid, &[0, 1, 2].map(|j| (a[j] + b[j]) / 2.0)) < 0.001 { return false; }
            let mut axial = Vec::new();
            let mut radial = Vec::new();
            for p in [a, b, mid] {
                let w = [0, 1, 2].map(|j| p[j] - center[j]);
                let h = dot(&w, normal);
                axial.push(h);
                radial.push((dot(&w, &w) - h * h).max(0.0).sqrt());
            }
            let lo = axial.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = axial.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            hi - lo < 0.001 && radial.iter().all(|r| (r - radius).abs() < 0.001)
        });
        if matched { supported.push(drop); }
    }
    if supported.len() == 1 { supported.pop() } else { None }
}

/// Of the arcs whose way round the file doesn't settle, those the part's own edges show the other
/// way round: an edge level with the sketch runs on the arc's circle at some height, and only
/// beside the arc as drawn. An arc with edges both ways or none keeps its way.
fn turned_arcs(sk: &Sketch, plane: &crate::features::Frame, short: &[usize], edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> Vec<usize> {
    let ([x, y, normal], t) = plane;
    let full = 2.0 * std::f64::consts::PI;
    short.iter().copied().filter(|&n| {
        let (from, to) = design::arc_ends_at(sk, n);
        let (Some(c), Some(a), Some(b)) = (sk.points.get(&sk.arcs[n].2), sk.points.get(&from), sk.points.get(&to)) else { return false };
        let (radius, start) = ((a.0 - c.0).hypot(a.1 - c.1) * 1000.0, (a.1 - c.1).atan2(a.0 - c.0));
        let sweep = ((b.1 - c.1).atan2(b.0 - c.0) - start).rem_euclid(full);
        if radius < 1e-3 {
            return false;
        }
        let slack = 0.02 / radius;
        let centre = [0, 1, 2].map(|i| (t[i] + c.0 * x[i] + c.1 * y[i]) * 1000.0);
        let (mut on, mut beside) = (0, 0);
        for (p, q, m) in edges {
            let at = [p, q, m].map(|w| {
                let d = [0, 1, 2].map(|i| w[i] - centre[i]);
                (dot(&d, x), dot(&d, y), dot(&d, normal))
            });
            if at.iter().any(|w| (w.0.hypot(w.1) - radius).abs() > 0.02 || (w.2 - at[0].2).abs() > 0.02) {
                continue;
            }
            for (u, v, _) in at {
                let turn = (v.atan2(u) - start).rem_euclid(full);
                on += usize::from(turn > slack && turn < sweep - slack);
                beside += usize::from(turn > sweep + slack && turn < full - slack);
            }
        }
        on == 0 && beside > 0
    }).collect()
}

/// How much of a sketch's outline, moved `height` mm along its normal, lies on the part's own
/// edges (mm; an arc or circle by the chords of the edges on it).
fn outline_on_edges(sk: &Sketch, plane: &crate::features::Frame, height: f64, edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> f64 {
    let ([x, y, normal], t) = *plane;
    let at = ([x, y, normal], [0, 1, 2].map(|i| t[i] + height / 1000.0 * normal[i]));
    let mut total = along_edges(sk, &at, edges);
    let arcs = sk.arcs.iter().enumerate().filter(|(n, _)| !sk.construction_arcs.contains(n) && !sk.arc_construction.contains(n)).filter_map(|(_, &(a, _, c))| {
        let (p, q) = (sk.points.get(&a)?, sk.points.get(&c)?);
        Some((*q, (p.0 - q.0).hypot(p.1 - q.1)))
    });
    let circles = sk.circles.iter().enumerate().filter(|(n, _)| !sk.construction_circles.contains(n)).filter_map(|(_, &(c, r))| Some((*sk.points.get(&c)?, r)));
    for (c, r) in arcs.chain(circles) {
        let centre = [0, 1, 2].map(|i| (at.1[i] + c.0 * x[i] + c.1 * y[i]) * 1000.0);
        for (p, q, m) in edges {
            let on = [p, q, m].iter().all(|w| {
                let d = [0, 1, 2].map(|i| w[i] - centre[i]);
                dot(&d, &normal).abs() < 0.02 && (dot(&d, &x).hypot(dot(&d, &y)) - r * 1000.0).abs() < 0.02
            });
            if on {
                total += dist(p, m) + dist(m, q);
            }
        }
    }
    total
}

/// How far (mm) the loops of a sketch reach past the part's box at most (0 inside it).
/// Try the recorded short arcs before the alternative long sweeps. The caller may further
/// demote a sweep that extends beyond the reference's box.
/// Of the arcs whose way round is open, those their records draw the long way.
fn recorded_long(sk: &Sketch, short: &[usize]) -> Vec<usize> {
    short.iter().copied().filter(|&n| {
        let (from, to) = design::arc_ends_at(sk, n);
        sk.arc_senses.contains(&(to, from, sk.arcs[n].2))
    }).collect()
}

fn arc_orders(short: &[usize]) -> Vec<Option<Vec<usize>>> {
    let mut out = vec![None];
    if !short.is_empty() {
        out.push(Some(short.to_vec()));
        if (2..=4).contains(&short.len()) {
            out.extend(short.iter().map(|n| Some(vec![*n])));
        }
    }
    out
}

fn past_box(sk: &crate::features::Sketch, plane: &crate::features::Frame, rf: Option<&Eval>) -> f64 {
    let Some((rlo, rhi)) = rf.and_then(|rf| Some((rf.lo?, rf.hi?))) else { return 0.0 };
    let ([ax, ay, _n], t) = *plane;
    let mut most = 0.0_f64;
    for (_, poly) in design::loops(sk) {
        for &(u, v) in &poly {
            let w = [0, 1, 2].map(|k| (t[k] + u * ax[k] + v * ay[k]) * 1000.0);
            for k in 0..3 {
                most = most.max(rlo[k] - w[k]).max(w[k] - rhi[k]);
            }
        }
    }
    most
}

fn flips_for(f: &Feature, tol: f64) -> Vec<bool> {
    if f.kind == "chamfer" && (f.chamfer_mm2.is_some() || f.chamfer_deg.is_some_and(|a| (a - 45.0).abs() > tol)) {
        vec![false, true]
    } else {
        vec![false]
    }
}

/// The ways a round or chamfer is written on the edges found, as (flipped, by its angle). A
/// chamfer SolidWorks gives as a distance and 45 degrees is the same as two equal distances
/// between flat faces at right angles, and not on a curved face: there the distance and angle are
/// tried too, from either face.
fn ways_for(f: &Feature, tol: f64) -> Vec<(bool, bool)> {
    let mut ways: Vec<(bool, bool)> = flips_for(f, tol).into_iter().map(|flip| (flip, false)).collect();
    if f.kind == "chamfer" && f.chamfer_dim2 == ANGLE_RECORDED && f.chamfer_deg.is_some_and(|a| (a - 45.0).abs() <= 1e-9) {
        // (first: it is what SolidWorks was given)
        ways.splice(0..0, [(false, true), (true, true)]);
    }
    ways
}

/// The edges an edge flange may stand on, in the design built up to it: edges between a sheet
/// face (top or bottom) of the flange SolidWorks names and the face at the edge it names (an open
/// contour's closing face, `far`/`near`, or the flange's end, `end0`/`end1`), each one edge.
fn sheet_edge_candidates(ctx: &mut Ctx, d: &Value, f: &Feature) -> Vec<fillets::Solution> {
    let Some((sheet, _)) = f.edges.first() else { return vec![] };
    if ctx.feats.iter().any(|x| x.fid == sheet.fid && x.kind == "sheetconvert") {
        return converted_edge_candidates(ctx, d, f, None);
    }
    let Some(base) = ctx.feats.iter().find(|x| x.fid == sheet.fid).map(|x| x.name.clone()) else { return vec![] };
    let Some(id) = d["features"].as_array().and_then(|a| a.iter().find(|g| g["name"] == base.as_str())).and_then(|g| g["id"].as_i64()) else {
        return vec![];
    };
    let at = f.hole.get("edge_at").and_then(Value::as_str).unwrap_or("closing");
    let ends: &[&str] = match at {
        "end" => &["end0", "end1"],
        "side" => &["side"],
        // the file doesn't say which: every outer edge of that sheet
        "any" => &["far", "near", "end0", "end1", "side"],
        _ => &["far", "near"],
    };
    // (a flange from a single line, and a plate's arcs, name their faces by number only; an edge
    // flange's own faces name the edge it stands on, or nothing: `F7:top:F6:side:l1`, `F11:far`)
    let face = regex::Regex::new(&format!(r"^F{id}:(top|bottom|far|near|end0|end1|face|side)(?::([A-Za-z]*\d+|F\d+:[^#|]+))?(?:#\[[^\]]*\])?$")).unwrap();
    let Some(all) = ctx.ev.edges(d) else { return vec![] };
    // every edge between a sheet face and a face at an edge: (sheet side, edge face kind, its curve, the edge)
    let mut edges: Vec<(String, String, String, (Value, String))> = Vec::new();
    let mut length: HashMap<String, f64> = HashMap::new();
    let want: Vec<f64> = f.hole.get("edge_lengths").and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(Value::as_f64).collect());
    for e in all.as_array().cloned().unwrap_or_default() {
        let name = e["name"].as_str().unwrap_or("").to_string();
        if let Some(l) = e["length"].as_f64() {
            length.insert(name.clone(), l);
        }
        let parts: Vec<&str> = name.split('|').collect();
        if parts.len() != 2 {
            continue;
        }
        let kinds: Vec<Option<(String, String)>> = parts
            .iter()
            .map(|p| face.captures(p).map(|c| (c[1].to_string(), c.get(2).map_or(String::new(), |m| m.as_str().to_string()))))
            .collect();
        let (Some(a), Some(b)) = (&kinds[0], &kinds[1]) else { continue };
        for (s, other) in [(a, b), (b, a)] {
            if (s.0 == "top" || s.0 == "bottom") && (ends.contains(&other.0.as_str()) || other.0 == "face") {
                edges.push((s.0.clone(), other.0.clone(), other.1.clone(), (e["mid"].clone(), name.clone())));
            }
        }
    }
    // its walls: the bend records right after it (between it and the next feature that builds)
    let at_f = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(ctx.feats.len());
    let walls = ctx.feats.iter().skip(at_f + 1).take_while(|x| x.kind == "absorbed").filter(|x| x.cls == "moOneBend_c").count();
    // each edge SolidWorks names: a plate's side is the n-th curve of its sketch (`l3` for 3); its
    // sheet face 0 or 1 is the bottom or the top, or the other way round: both are tried
    let mut out: Vec<fillets::Solution> = Vec::new();
    for turn in [false, true] {
        let mut per: Vec<Vec<(Value, String)>> = Vec::new();
        for (s, e) in &f.edges {
            let side = if (s.v == 0) != turn { "bottom" } else { "top" };
            let fits = |x: &(String, String, String, (Value, String)), strict: bool| {
                x.0 == side
                    && ends.contains(&x.1.as_str())
                    && (!strict || at != "side" || x.2 == format!("l{}", e.v))
            };
            // the curve it names first, then the others (where arcs are counted with the lines,
            // the n-th curve isn't `ln`)
            let mut here: Vec<(Value, String)> = edges.iter().filter(|x| fits(x, true)).map(|x| x.3.clone()).collect();
            for x in edges.iter().filter(|x| fits(x, false)) {
                if !here.iter().any(|h| h.1 == x.3 .1) {
                    here.push(x.3.clone());
                }
            }
            if here.is_empty() {
                // a flange from a single line: the faces at its edges are numbered
                here = edges.iter().filter(|x| x.0 == side && x.1 == "face").map(|x| x.3.clone()).collect();
            }
            // as long as its profile sketch is wide, where that is known: those edges only, if any
            if let Some(w) = want.get(per.len()) {
                let off = |h: &(Value, String)| (length.get(&h.1).copied().unwrap_or(f64::INFINITY) - w).abs();
                let fit: Vec<(Value, String)> = here.iter().filter(|h| off(h) <= 0.5f64.max(w * 1e-3)).cloned().collect();
                if !fit.is_empty() {
                    here = fit;
                }
            }
            per.push(here);
        }
        // one SolidCraft edge for each SolidWorks one, at most 24 sets
        let sets_of = |per: &[&Vec<(Value, String)>], cap: usize| {
            let mut sets: Vec<Vec<(Value, String)>> = vec![vec![]];
            for opts in per {
                let mut next = Vec::new();
                for s in &sets {
                    for o in opts.iter() {
                        if !s.iter().any(|x| x.1 == o.1) && next.len() < cap {
                            let mut s2 = s.clone();
                            s2.push(o.clone());
                            next.push(s2);
                        }
                    }
                }
                sets = next;
            }
            sets
        };
        let mut sets: Vec<Vec<(Value, String)>> = Vec::new();
        // one edge more than the flange has bends (each wall its own bend record after it): the
        // edges without one of them first, the first two sets of each
        if walls > 0 && walls + 1 == per.len() {
            for j in 0..per.len() {
                let less: Vec<&Vec<(Value, String)>> = per.iter().enumerate().filter(|(k, _)| *k != j).map(|(_, p)| p).collect();
                sets.extend(sets_of(&less, 2));
            }
        }
        sets.extend(sets_of(&per.iter().collect::<Vec<_>>(), 24));
        for s in sets {
            if !s.is_empty() && !out.iter().any(|o| o.0 == s) {
                out.push((s, vec![]));
            }
        }
    }
    if out.is_empty() {
        // none by name: a tab grown into the panel it stands on, or a sheet recognised again after
        // a cut on a solid copy, keeps its edge faces' names but not its sheet faces' (`F51:far`
        // beside `F7:bottom`): found as on a converted sheet, those at the sheet it names first
        out = converted_edge_candidates(ctx, d, f, Some(&format!("F{id}:")));
    }
    out
}

/// The edges an edge flange on a solid made sheet metal may stand on (its references name faces
/// the conversion made, which the design's face names don't carry): each straight edge between a
/// face across the sheet (a flat strip as wide as the sheet is thick, as long as the edge) and a
/// larger flat face square to it; those as long as the flange's profile sketches are wide where
/// they are known, the longest first, at most 12 sets; those at a face of `own`, where given (the
/// start of its faces' names), before all others.
fn converted_edge_candidates(ctx: &mut Ctx, d: &Value, f: &Feature, own: Option<&str>) -> Vec<fillets::Solution> {
    let Some(t) = ctx.feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm) else { return vec![] };
    let faces = fillets::body_faces(d, ctx.ev);
    let Some(all) = ctx.ev.edges(d) else { return vec![] };
    let flat: HashMap<String, ([f64; 3], f64)> = faces
        .iter()
        .filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null()))
        .map(|x| (x["name"].as_str().unwrap_or("").to_string(), (v3(&x["plane_normal"]), x["area"].as_f64().unwrap_or(0.0))))
        .collect();
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let mut found: Vec<((Value, String), f64)> = Vec::new();
    for e in all.as_array().cloned().unwrap_or_default() {
        let name = e["name"].as_str().unwrap_or("").to_string();
        let p = fillets::split(&name);
        if p.len() != 2 {
            continue;
        }
        let (Some(&(n0, a0)), Some(&(n1, a1))) = (flat.get(&p[0]), flat.get(&p[1])) else { continue };
        let (a, b) = (v3(&e["start"]), v3(&e["end"]));
        let chord = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
        let len = e["length"].as_f64().unwrap_or(0.0);
        if len <= t || (chord - len).abs() > 1e-6 * len.max(1.0) || dot(n0, n1).abs() > 1e-6 {
            continue;
        }
        // one face the strip across the sheet at this edge, the other a face of the sheet
        let strip = |area: f64| (area - t * len).abs() <= 0.01 * t * len;
        if (strip(a0) && a1 > a0 * (1.0 + 1e-6)) || (strip(a1) && a0 > a1 * (1.0 + 1e-6)) {
            found.push(((e["mid"].clone(), name), len));
        }
    }
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    // where the flange's profile shows the line its edge runs along: those edges first
    if let Some(bases) = f.hole.get("profile_bases") {
        let ends: HashMap<String, ([f64; 3], [f64; 3])> = all.as_array().cloned().unwrap_or_default().iter()
            .filter_map(|e| Some((e["name"].as_str()?.to_string(), (v3(&e["start"]), v3(&e["end"])))))
            .collect();
        let on = |x: &((Value, String), f64)| ends.get(&x.0 .1).is_some_and(|(s, e)| base_setbacks(bases, *s, *e).is_some());
        let (mut a, b): (Vec<_>, Vec<_>) = found.into_iter().partition(|x| on(x));
        a.extend(b);
        found = a;
    }
    if let Some(own) = own {
        found.sort_by_key(|x| !fillets::split(&x.0 .1).iter().any(|p| p.starts_with(own))); // stable
    }
    let want: Vec<f64> = f.hole.get("edge_lengths").and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(Value::as_f64).collect());
    let per: Vec<Vec<(Value, String)>> = if want.is_empty() {
        vec![found.iter().map(|x| x.0.clone()).collect(); f.edges.len().max(1)]
    } else {
        want.iter()
            .map(|w| {
                let fit: Vec<(Value, String)> = found.iter().filter(|x| (x.1 - w).abs() <= 0.5f64.max(w * 1e-3)).map(|x| x.0.clone()).collect();
                if fit.is_empty() { found.iter().map(|x| x.0.clone()).collect() } else { fit }
            })
            .collect()
    };
    let mut sets: Vec<Vec<(Value, String)>> = vec![vec![]];
    for opts in &per {
        let mut next = Vec::new();
        for s in &sets {
            for o in opts {
                if !s.iter().any(|x| x.1 == o.1) && next.len() < 12 {
                    let mut s2 = s.clone();
                    s2.push(o.clone());
                    next.push(s2);
                }
            }
        }
        sets = next;
    }
    sets.into_iter().filter(|s| !s.is_empty()).map(|s| (s, vec![])).collect()
}

/// How far an edge flange is set back from each end of its edge (start, end) where the edge runs
/// along one of its profile's sides (`profile_bases`: their ends in the world, mm) and the profile
/// lies within the edge; none where it runs along none.
fn base_setbacks(bases: &Value, s: [f64; 3], e: [f64; 3]) -> Option<(f64, f64)> {
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    for b in bases.as_array()? {
        let (Some(p), Some(q)) = (b.get(0), b.get(1)) else { continue };
        let (p, q) = (v3(p), v3(q));
        let w = dot(sub(q, p), sub(q, p)).sqrt();
        if w < 1e-6 {
            continue;
        }
        let d = sub(q, p).map(|x| x / w);
        let off = |x: [f64; 3]| {
            let v = sub(x, p);
            let t = dot(v, d);
            (t, (dot(v, v) - t * t).max(0.0).sqrt())
        };
        let ((ts, ds), (te, de)) = (off(s), off(e));
        if ds > 0.05 || de > 0.05 || (te - ts).abs() < 1e-6 {
            continue;
        }
        // (from the edge's start to the profile's near end, and from its far end to the edge's end)
        let (a, z) = if ts < te { (-ts, te - w) } else { (ts - w, -te) };
        if a >= -0.05 && z >= -0.05 {
            return Some((a.max(0.0), z.max(0.0)));
        }
    }
    None
}

/// Which ends of this edge meet a round (SolidCraft runs a flange on such an edge on past the
/// round to the sharp corner the edge would make with the next straight one; SolidWorks' ends at
/// the round): for its start and end, the round that meets it on the same sheet face, as far as
/// its tangent reaches past the edge's end (rÂ·tan(Ï†/2)), 0 where none does; None where neither
/// end meets a round.
fn edge_setbacks(ctx: &mut Ctx, d: &Value, edge: &str) -> Option<(f64, f64)> {
    let all = ctx.ev.edges(d)?.as_array().cloned()?;
    let me = all.iter().find(|e| e["name"].as_str() == Some(edge))?;
    let mine = fillets::split(edge);
    let dist = |a: [f64; 3], b: [f64; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    let back = |p: [f64; 3]| -> f64 {
        for e in &all {
            let name = e["name"].as_str().unwrap_or("");
            if name == edge || !fillets::split(name).iter().any(|x| mine.contains(x)) {
                continue;
            }
            let (a, m, b) = (v3(&e["start"]), v3(&e["mid"]), v3(&e["end"]));
            if dist(a, p) > 1e-5 && dist(b, p) > 1e-5 {
                continue;
            }
            let len = e["length"].as_f64().unwrap_or(0.0);
            let (ab, am, mb) = (dist(a, b), dist(a, m), dist(m, b));
            if len - ab <= 1e-6 * len.max(1.0) {
                continue; // straight
            }
            // the circle through its ends and middle
            let (u, v) = ([m[0] - a[0], m[1] - a[1], m[2] - a[2]], [b[0] - a[0], b[1] - a[1], b[2] - a[2]]);
            let c = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let area2 = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
            if area2 <= 1e-12 {
                continue;
            }
            let r = ab * am * mb / (2.0 * area2);
            let phi = len / r;
            if phi >= std::f64::consts::PI - 1e-6 {
                continue;
            }
            return r * (phi / 2.0).tan();
        }
        0.0
    };
    let (s, e) = (back(v3(&me["start"])), back(v3(&me["end"])));
    (s > 1e-6 || e > 1e-6).then_some(((s * 1e6).round() / 1e6, (e * 1e6).round() / 1e6))
}

/// The corners a break corner may round, in the design built up to it: edges through the sheet's
/// thickness (as long as it is thick) between two faces at its outline, neither of them a sheet
/// face or a bend. All of them first, then those not next to a numbered face (an arc, which
/// mostly meets its neighbours smoothly), then each one alone (at most 12).
fn sheet_corner_candidates(ctx: &mut Ctx, d: &Value) -> Vec<fillets::Solution> {
    let Some(t) = ctx.feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm) else { return vec![] };
    let Some(all) = ctx.ev.edges(d) else { return vec![] };
    let outline = regex::Regex::new(r"^F(\d+):(side|face|end0|end1|far|near)(?::[^|]*)?$").unwrap();
    // the sheet's own features (its flanges and tabs): their corners are the outline's, a cut's
    // are a cut-out's
    let sheets: Vec<String> = d["features"]
        .as_array()
        .map_or(vec![], |a| a.iter().filter(|g| g["type"].as_str().is_some_and(|t| t.starts_with("sheet_"))).filter_map(|g| g["id"].as_i64()).map(|i| i.to_string()).collect());
    let (mut corners, mut inner): (Vec<(Value, String)>, Vec<(Value, String)>) = (Vec::new(), Vec::new());
    for e in all.as_array().cloned().unwrap_or_default() {
        let name = e["name"].as_str().unwrap_or("").to_string();
        let parts: Vec<&str> = name.split('|').collect();
        let len = e["length"].as_f64().unwrap_or(0.0);
        if parts.len() != 2 || (len - t).abs() > 1e-6 * t.max(1.0) + 1e-6 {
            continue;
        }
        let ids: Vec<Option<String>> = parts.iter().map(|p| outline.captures(p).map(|c| c[1].to_string())).collect();
        if ids.iter().any(Option::is_none) {
            continue;
        }
        if ids.iter().all(|i| i.as_ref().is_some_and(|i| sheets.contains(i))) {
            corners.push((e["mid"].clone(), name));
        } else {
            inner.push((e["mid"].clone(), name));
        }
    }
    let mut out: Vec<fillets::Solution> = Vec::new();
    let add = |s: Vec<(Value, String)>, out: &mut Vec<fillets::Solution>| {
        if !s.is_empty() && !out.iter().any(|o| o.0 == s) {
            out.push((s, vec![]));
        }
    };
    // the outline's corners, without those next to an arc, then the cut-outs' too, then each alone
    add(corners.clone(), &mut out);
    add(corners.iter().filter(|c| !c.1.contains(":face:")).cloned().collect(), &mut out);
    add(corners.iter().chain(inner.iter()).cloned().collect(), &mut out);
    let mut alone = corners.iter().chain(inner.iter()).take(12);
    for c in alone.by_ref().take(corners.len()) {
        add(vec![c.clone()], &mut out);
    }
    // the two corners at the ends of one side of the outline (a plate rounded at one end): after
    // the outline's corners each alone, so a design with several break corners, each found among
    // those, isn't held up by them; on a simple outline only, to stay within the choices tried
    for (k, a) in corners.iter().enumerate().filter(|_| corners.len() <= 8) {
        for b in &corners[k + 1..] {
            if a.1.split('|').any(|p| b.1.split('|').any(|q| p == q)) {
                add(vec![a.clone(), b.clone()], &mut out);
            }
        }
    }
    // then two of the outline's and the cut-outs' corners together, those on one face first (a
    // notch taken off one end before it was rounded leaves a corner of the cut on that end): a
    // seam of a hole has one face on both sides and is no corner
    let seam = |c: &(Value, String)| {
        let p: Vec<&str> = c.1.split('|').collect();
        outline.captures(p[0]).map(|x| x[1].to_string()) == outline.captures(p[1]).map(|x| x[1].to_string())
    };
    let pool: Vec<&(Value, String)> = corners.iter().chain(inner.iter().filter(|c| !seam(c))).collect();
    let pairs: Vec<(usize, usize)> = (0..pool.len()).flat_map(|a| (a + 1..pool.len()).map(move |b| (a, b))).collect();
    let shares = |&(a, b): &(usize, usize)| pool[a].1.split('|').any(|p| pool[b].1.split('|').any(|q| p == q));
    if pool.len() <= 8 {
        for &(a, b) in pairs.iter().filter(|p| shares(p)) {
            add(vec![pool[a].clone(), pool[b].clone()], &mut out);
        }
        // and any two (the corners at both ends of a notched side, a face apart)
        for &(a, b) in pairs.iter().filter(|p| !shares(p)) {
            add(vec![pool[a].clone(), pool[b].clone()], &mut out);
        }
    }
    for c in alone {
        add(vec![c.clone()], &mut out);
    }
    out
}

/// Pairs of bends that meet at a corner of the design built so far, nearest first: each bend by
/// its inner edge toward its leg (`F3:bend.inner:…|F3:top:…`, as a corner join names it), the
/// two not parallel and their ends within a few bend widths of each other.
fn sheet_close_pairs(ctx: &mut Ctx, d: &Value) -> Vec<(String, String)> {
    let rule = ctx.feats.iter().find(|x| x.kind == "sheetrule");
    let t = rule.and_then(|x| x.thin_mm).unwrap_or(1.0);
    let r = rule.and_then(|x| x.radius_mm).unwrap_or(t);
    let reach = 3.0 * (r + t) + 2.0;
    let Some(all) = ctx.ev.edges(d) else { return vec![] };
    let pt = |v: &Value| -> Option<[f64; 3]> {
        let a = v.as_array()?;
        Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
    };
    let mut bends: Vec<(String, [f64; 3], [f64; 3])> = Vec::new();
    for e in all.as_array().cloned().unwrap_or_default() {
        let name = e["name"].as_str().unwrap_or("").to_string();
        let parts: Vec<&str> = name.split('|').collect();
        if parts.len() != 2 {
            continue;
        }
        let id = |p: &str| p.split(':').next().unwrap_or("").to_string();
        let bend_leg = |a: &str, b: &str| {
            id(a) == id(b) && a.contains(":bend.inner:") && (b.starts_with(&format!("{}:top:", id(b))) || b.starts_with(&format!("{}:bottom:", id(b))))
        };
        if !(bend_leg(parts[0], parts[1]) || bend_leg(parts[1], parts[0])) {
            continue;
        }
        if let (Some(s), Some(en)) = (pt(&e["start"]), pt(&e["end"])) {
            bends.push((name, s, en));
        }
    }
    let dist = |a: [f64; 3], b: [f64; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    let dir = |s: [f64; 3], e: [f64; 3]| {
        let l = dist(s, e).max(1e-12);
        [(e[0] - s[0]) / l, (e[1] - s[1]) / l, (e[2] - s[2]) / l]
    };
    let mut pairs: Vec<(f64, String, String)> = Vec::new();
    for (i, a) in bends.iter().enumerate() {
        for b in &bends[i + 1..] {
            let (da, db) = (dir(a.1, a.2), dir(b.1, b.2));
            if (da[0] * db[0] + da[1] * db[1] + da[2] * db[2]).abs() > 0.9 {
                continue;
            }
            let near = [dist(a.1, b.1), dist(a.1, b.2), dist(a.2, b.1), dist(a.2, b.2)].into_iter().fold(f64::INFINITY, f64::min);
            if near <= reach {
                pairs.push((near, a.0.clone(), b.0.clone()));
            }
        }
    }
    pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
    pairs.into_iter().map(|(_, a, b)| (a, b)).collect()
}

/// Whether `longer` is `design` with nothing more than sketches after it, which make no solid.
fn only_sketches_more(design: &Value, longer: &Value) -> bool {
    let list = |d: &'_ Value, k: &str| d[k].as_array().cloned().unwrap_or_default();
    let (own, all) = (list(design, "features"), list(longer, "features"));
    let (params, more) = (list(design, "params"), list(longer, "params"));
    let rest = |d: &Value| {
        let mut d = d.clone();
        if let Some(o) = d.as_object_mut() {
            o.retain(|k, _| !matches!(k.as_str(), "features" | "params" | "next_id" | "pending"));
        }
        d
    };
    !own.is_empty() && all.starts_with(&own) && all[own.len()..].iter().all(|f| f["type"] == "sketch")
        && params.iter().all(|p| more.contains(p)) && rest(design) == rest(longer)
}

fn edges_value(edges: &[(Value, String)]) -> Value {
    Value::Array(edges.iter().map(|(m, n)| json!([m, n])).collect())
}

/// Every complete design for these choices, each fillet's edges found in the design built up to
/// it, trying the edge sets that fit (a few at most), in order. Returns true to stop.
fn with_fillets(ctx: &mut Ctx, choices: &Choices, picks: &Picks, sink: &mut Sink) -> bool {
    let mut d = ctx.raw_design(choices, picks, None);
    let pending = d.as_object_mut().and_then(|o| o.remove("pending"));
    let Some(pending) = pending.and_then(|p| p.as_str().map(String::from)) else {
        return sink(ctx, d);
    };
    // (once the time is up, or the first pass has had its share, no more: finding the edges takes
    // long)
    if ctx.late() {
        return false;
    }
    let f = ctx.by_fname(&pending).unwrap().clone();
    let known = picks.known.clone();
    let cands = fillets::candidates(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()), &[]);
    for (edges, amaps) in cands.into_iter().take(fillets::choice_limit(&f)) {
        if ctx.late() {
            return false;
        }
        let amaps: Rc<Vec<Amap>> = Rc::new(amaps);
        for (flip, angled) in ways_for(&f, 1e-9) {
            let mut p2 = picks.with(&pending, edges_value(&edges)).with(&format!("flip:{pending}"), json!(flip));
            if angled {
                p2 = p2.with(&format!("angled:{pending}"), json!(true));
            }
            p2.known = Some(amaps.clone());
            if with_fillets(ctx, choices, &p2, sink) {
                return true;
            }
        }
    }
    false
}

/// Planes a mirror may be about: those its record names, then the planar faces of the body built
/// so far whose name fits the face SolidWorks names, then every other planar face, then the
/// three planes through the origin.
/// Resolve a named face on the independently rebuilt prefix. An unknown side
/// index can identify only a unique face, or coplanar fragments of one plane.
fn split_face_tools(ctx: &mut Ctx, f: &Feature, choices: &Choices, picks: &Picks) -> Vec<Value> {
    let Some(reference) = f.mirror_face else { return vec![] };
    let d = ctx.design(choices, picks, Some(&f.name));
    let want = want_face(ctx, f, &d);
    let source_kind = ctx.feats.iter().find(|x| x.fid == reference.fid).map(|x| x.kind.clone());
    let faces: Vec<_> = ctx.body_faces(&d).into_iter().filter(|face| {
        if !fits_face(face, &want, &d) { return false; }
        if !reference.side && source_kind.as_deref().is_some_and(|k| matches!(k, "boss" | "cut" | "revolve" | "revcut")) {
            let named = face["name"].as_str().unwrap_or("");
            let which = fillets::faces_in(&format!("{named}|{named}"), &d).map(|p| p.0 .2);
            return which.as_deref().is_some_and(|w| match reference.v {
                0 => matches!(w, "start" | "bottom"),
                1 => matches!(w, "top" | "end"),
                _ => false,
            });
        }
        true
    }).collect();
    if faces.is_empty() { return vec![]; }
    if faces.iter().any(|face| face["plane_normal"].is_null()) {
        if faces.len() != 1 || faces[0]["surface_type"].as_str().is_none_or(|t| t == "plane") {
            return vec![];
        }
        let Some(point) = faces[0]["point"].as_array().filter(|p| p.len() == 3 && p.iter().all(|x| x.as_f64().is_some_and(f64::is_finite))) else {
            return vec![];
        };
        let Some(result) = ctx.ev.evaluate(&d) else { return vec![] };
        if !result.errors.is_empty() || result.bodies.len() != 1 { return vec![]; }
        return vec![json!({"tool": {"body": result.bodies[0], "point": point}})];
    }
    let mut out: Vec<Value> = Vec::new();
    for face in faces {
        let n = v3(&face["plane_normal"]);
        let a = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let dt = dot(&a, &n);
        let x = [a[0] - dt * n[0], a[1] - dt * n[1], a[2] - dt * n[2]];
        let ln = dot(&x, &x).sqrt();
        if ln < 1e-12 { return vec![]; }
        let x = x.map(|c| c / ln);
        let y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]];
        let pl = json!({"origin": v3(&face["centroid"]).map(|c| round(c, 9)),
                        "x_dir": x.map(|c| round(c, 12)), "y_dir": y.map(|c| round(c, 12))});
        let same_plane = |q: &Value| {
            let x = v3(&q["x_dir"]); let y = v3(&q["y_dir"]);
            let qn = [x[1]*y[2]-x[2]*y[1], x[2]*y[0]-x[0]*y[2], x[0]*y[1]-x[1]*y[0]];
            let origin = v3(&q["origin"]); let point = v3(&face["centroid"]);
            (dot(&n, &qn).abs() - 1.0).abs() < 1e-8
                && dot(&n, &[0, 1, 2].map(|i| point[i] - origin[i])).abs() < 1e-5
        };
        if !out.iter().any(same_plane) { out.push(pl); }
        if out.len() > 1 { return vec![]; }
    }
    out.into_iter().map(|plane| json!({"plane": plane})).collect()
}

fn mirror_planes(ctx: &mut Ctx, f: &Feature, choices: &Choices, picks: &Picks) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut add = |origin: [f64; 3], x: [f64; 3], y: [f64; 3]| {
        let pl = json!({"origin": origin.map(|c| round(c, 9)), "x_dir": x.map(|c| round(c, 12)), "y_dir": y.map(|c| round(c, 12))});
        if !out.contains(&pl) {
            out.push(pl);
        }
    };
    // (no plane nor face read: the planes the other mirrors are about first)
    let others: Vec<_> = if f.mirror_planes.is_empty() && f.mirror_face.is_none() {
        ctx.feats.iter().filter(|x| x.kind == "mirror").flat_map(|x| x.mirror_planes.clone()).collect()
    } else {
        vec![]
    };
    for ([x, y, n], t) in f.mirror_planes.iter().chain(&others) {
        // (a plane offset from one through the origin keeps its offset in its own axes, as a
        // sketch's does: where it reads as one along the plane, which would move nothing, that
        // first)
        let own = [0, 1, 2].map(|k| (t[0] * x[k] + t[1] * y[k] + t[2] * n[k]) * 1000.0);
        let read = [t[0] * 1000.0, t[1] * 1000.0, t[2] * 1000.0];
        let far = read.iter().any(|c| c.abs() > 1e-6);
        let along = far && dot(&read, n).abs() < 1e-6 && dot(&own, n).abs() > 1e-6;
        if along {
            add(own, *x, *y);
        }
        add(read, *x, *y);
        if far && !along {
            add(own, *x, *y);
        }
        // (and the other way along them: the translation may be kept inverted, as some sketch
        // planes' is)
        if far {
            add(own.map(|c| -c), *x, *y);
        }
    }
    let d = ctx.design(choices, picks, None);
    let faces = ctx.body_faces(&d);
    let want = want_face(ctx, f, &d);
    let mut planar: Vec<&Value> = faces.iter().filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null())).collect();
    planar.sort_by_key(|x| !fits_face(x, &want, &d)); // stable
    for face in planar {
        let n = v3(&face["plane_normal"]);
        let a = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let dt = a[0] * n[0] + a[1] * n[1] + a[2] * n[2];
        let x = [a[0] - dt * n[0], a[1] - dt * n[1], a[2] - dt * n[2]];
        let ln = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
        let x = [x[0] / ln, x[1] / ln, x[2] / ln];
        let y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]];
        add(v3(&face["centroid"]), x, y);
    }
    // (the planes through the origin always among those tried)
    let mut faces_only = out.split_off(out.len().min(21));
    let mut add = |origin: [f64; 3], x: [f64; 3], y: [f64; 3]| {
        let pl = json!({"origin": origin, "x_dir": x, "y_dir": y});
        if !out.contains(&pl) {
            out.push(pl);
        }
    };
    for (x, y) in [([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]), ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0])] {
        add([0.0; 3], x, y);
    }
    out.append(&mut faces_only);
    out.truncate(24);
    out
}

/// A fillet or the like on `edges` as `p` picks it, and what it builds. A round SolidCraft can't
/// keep in a sheet metal part (one on an inside corner, which adds material): the others of the set
/// without the edges it refuses.
fn rounds_kept(ctx: &mut Ctx, choices: &Choices, p: Picks, f: &Feature, edges: &[(Value, String)]) -> (Picks, Value, Option<Eval>) {
    let refused = |r: &Option<Eval>| r.as_ref().is_some_and(|e| e.errors.iter().any(|m| m.contains("can't be kept in the sheet")));
    let (d, r) = ctx.prefix(choices, &p, &f.name);
    if f.kind == "fillet" && !f.full_round && r.as_ref().is_some_and(|e| crate::left_out::as_wide_as_a_face(&e.errors)) {
        // exactly as wide as a round or bore beside its edge: a hair smaller
        let eased = p.with(&format!("ease:{}", f.name), json!(true));
        let (d2, r2) = ctx.prefix(choices, &eased, &f.name);
        if r2.as_ref().is_some_and(|e| e.errors.is_empty()) {
            return (eased, d2, r2);
        }
    }
    if f.kind == "chamfer" && r.as_ref().is_some_and(|e| !e.errors.is_empty()) {
        // the chain ran on along edges SolidWorks didn't name: without it, on every piece of
        // each circle's rim
        let mut before = d.clone();
        if let Some(features) = before["features"].as_array_mut() {
            features.pop();
        }
        let whole = fillets::whole_circles(&before, edges, ctx.ev);
        let alone = p.with(&f.name, edges_value(&whole)).with(&format!("nochain:{}", f.name), json!(true));
        let (d2, r2) = ctx.prefix(choices, &alone, &f.name);
        if r2.as_ref().is_some_and(|e| e.errors.is_empty()) {
            return (alone, d2, r2);
        }
    }
    // one picked edge SolidCraft says the round takes the whole of: the others without it (the
    // shape check then says whether SolidWorks rounded it)
    if f.kind == "fillet" && !f.full_round && edges.len() > 1 {
        if let Some(at) = r.as_ref().and_then(|e| e.errors.iter().find_map(|m| crate::left_out::whole_edge_at(m))) {
            let far = |e: &(Value, String)| (0..3).map(|k| (e.0[k].as_f64().unwrap_or(f64::MAX) - at[k]).powi(2)).sum::<f64>();
            if let Some(worst) = (0..edges.len()).min_by(|&a, &b| far(&edges[a]).total_cmp(&far(&edges[b]))).filter(|&n| far(&edges[n]) < 1e-4) {
                let mut rest = edges.to_vec();
                rest.remove(worst);
                let fewer = p.with(&f.name, edges_value(&rest));
                let (d2, r2) = ctx.prefix(choices, &fewer, &f.name);
                if r2.as_ref().is_some_and(|e| e.errors.is_empty()) {
                    return (fewer, d2, r2);
                }
            }
        }
    }
    let mixed = |r: &Option<Eval>| r.as_ref().is_some_and(|e| e.errors.iter().any(|m| m.contains("a convex and a concave round meeting")));
    if f.kind == "fillet" && mixed(&r) {
        // SolidCraft can't round the two kinds where they meet, and SolidWorks may have rounded
        // only some of them: the edges that build the volume nearest the part's
        if let Some(found) = fewer_edges(ctx, choices, &p, f, edges) {
            return found;
        }
    }
    if f.kind != "fillet" || edges.len() < 2 || !refused(&r) {
        return (p, d, r);
    }
    let mut keep = Vec::new();
    for e in edges {
        let one = p.with(&f.name, edges_value(std::slice::from_ref(e)));
        if !refused(&ctx.prefix(choices, &one, &f.name).1) {
            keep.push(e.clone());
        }
    }
    if keep.is_empty() || keep.len() == edges.len() {
        return (p, d, r);
    }
    let p = p.with(&f.name, edges_value(&keep));
    let (d, r) = ctx.prefix(choices, &p, &f.name);
    (p, d, r)
}

/// Of the sets of fewer edges, at most six picked, the one SolidCraft builds with the volume
/// nearest the part's, larger sets first where two are as near.
fn fewer_edges(ctx: &mut Ctx, choices: &Choices, p: &Picks, f: &Feature, edges: &[(Value, String)]) -> Option<(Picks, Value, Option<Eval>)> {
    let volume = ctx.rf.as_ref()?.volume?;
    let mut names: Vec<&String> = Vec::new();
    for e in edges {
        if !names.contains(&&e.1) {
            names.push(&e.1);
        }
    }
    if !(2..=6).contains(&names.len()) {
        return None;
    }
    let mut masks: Vec<u32> = (1..(1u32 << names.len()) - 1).collect();
    masks.sort_by_key(|m| std::cmp::Reverse(m.count_ones()));
    let mut best: Option<(f64, (Picks, Value, Option<Eval>))> = None;
    for mask in masks {
        if ctx.late() {
            break;
        }
        let keep: Vec<(Value, String)> = edges.iter().filter(|e| names.iter().position(|n| **n == e.1).is_some_and(|i| mask & (1 << i) != 0)).cloned().collect();
        let p2 = p.with(&f.name, edges_value(&keep));
        let (d, r) = ctx.prefix(choices, &p2, &f.name);
        let Some(off) = r.as_ref().filter(|e| e.errors.is_empty()).and_then(|e| e.volume).map(|v| (v - volume).abs()) else { continue };
        if best.as_ref().is_none_or(|b| off < b.0 - 1e-6) {
            best = Some((off, (p2, d, r)));
        }
    }
    best.map(|b| b.1)
}

/// The pairs of a fillet's picked edges whose rounds run into each other across the face between
/// them: straight, parallel, on one face and nearer than their two radii. SolidCraft refuses such
/// rounds picked with others, or rolls them off as one; in a round of their own
/// (`design::meeting_round`) they meet in a crease, as SolidWorks builds them. None where the
/// fillet has no such pair, or nothing but them of one size.
fn meeting_pairs(ctx: &mut Ctx, choices: &Choices, p: &Picks, f: &Feature, edges: &[(Value, String)]) -> Option<Vec<[String; 2]>> {
    let mut names: Vec<&String> = Vec::new();
    for e in edges {
        if !names.contains(&&e.1) {
            names.push(&e.1);
        }
    }
    let sizes: Vec<f64> = f.radius_mm.iter().copied().chain(f.variable_radii_mm.iter().map(|r| r.1)).collect();
    let which = p.get(&format!("radii:{}", f.name)).and_then(Value::as_array);
    let size = |i: usize| sizes.get(which.map_or(Some(0), |w| w.get(i)?.as_u64().map(|n| n as usize))?).copied();
    let mut before = ctx.design(choices, p, Some(&f.name));
    before["features"].as_array_mut()?.pop();
    let all = ctx.ev.edges(&before)?;
    // (each picked edge as a straight line: its start, unit direction and length, and its size)
    let lines: Vec<(&String, [f64; 3], [f64; 3], f64, f64)> = names.iter().enumerate().filter_map(|(i, &name)| {
        let e = all.as_array()?.iter().find(|e| e["name"] == name.as_str())?;
        let (a, b) = (v3(&e["start"]), v3(&e["end"]));
        let d = [0, 1, 2].map(|k| b[k] - a[k]);
        let l = d.iter().map(|x| x * x).sum::<f64>().sqrt();
        let straight = l > 1e-9 && e["length"].as_f64().is_some_and(|x| (x - l).abs() < 1e-6);
        straight.then(|| Some((name, a, d.map(|x| x / l), l, size(i)?)))?
    }).collect();
    let mut near: Vec<(f64, usize, usize)> = Vec::new();
    for (i, a) in lines.iter().enumerate() {
        for (j, b) in lines.iter().enumerate().skip(i + 1) {
            let dot = |x: [f64; 3], y: [f64; 3]| (0..3).map(|k| x[k] * y[k]).sum::<f64>();
            let to = [0, 1, 2].map(|k| b.1[k] - a.1[k]);
            let along = dot(to, a.2);
            let apart = (dot(to, to) - along * along).max(0.0).sqrt();
            // (side by side: their spans along the line overlap)
            let other = along + b.3 * dot(b.2, a.2);
            let beside = along.min(other) < a.3 - 1e-6 && along.max(other) > 1e-6;
            let one_face = fillets::split(a.0).iter().any(|x| fillets::split(b.0).contains(x));
            if dot(a.2, b.2).abs() > 1.0 - 1e-9 && beside && one_face && apart > 1e-6 && apart < a.4 + b.4 - 1e-6 {
                near.push((apart, i, j));
            }
        }
    }
    near.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut taken = HashSet::new();
    let pairs: Vec<[String; 2]> = near.into_iter().filter_map(|(_, i, j)| {
        if taken.contains(&i) || taken.contains(&j) {
            return None;
        }
        taken.extend([i, j]);
        Some([lines[i].0.clone(), lines[j].0.clone()])
    }).collect();
    (!pairs.is_empty() && pairs.len() * 2 < names.len()).then_some(pairs)
}

fn v3(v: &Value) -> [f64; 3] {
    [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0))
}

/// For each rip sketch, the faces its lines cut open, as [sketch, [points]]: each flat face square
/// to the sketch's normal on whose edges both ends of a line lie (the line projected onto it runs
/// across it from edge to edge), picked at the line's middle.
fn rip_faces(d: &Value, faces: &[Value], edges: &[Value], rips: &[String]) -> Value {
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    // whether q lies on the straight segment from a to b
    let on = |q: [f64; 3], a: [f64; 3], b: [f64; 3]| {
        let ab = sub(b, a);
        let l2 = dot(ab, ab);
        if l2 == 0.0 {
            return false;
        }
        let t = (dot(sub(q, a), ab) / l2).clamp(0.0, 1.0);
        let c = [a[0] + t * ab[0], a[1] + t * ab[1], a[2] + t * ab[2]];
        dot(sub(q, c), sub(q, c)).sqrt() < 1e-5
    };
    let feats = d["features"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    for name in rips {
        let Some(sf) = feats.iter().find(|g| g["type"] == "sketch" && g["name"] == name.as_str()) else { continue };
        let pl = &sf["plane"]["plane"];
        if sf["plane"]["type"] != "custom" {
            continue;
        }
        let (o, x, y) = (v3(&pl["origin"]), v3(&pl["x_dir"]), v3(&pl["y_dir"]));
        let n = cross(x, y);
        let pts = sf["sketch"]["points"].as_array().cloned().unwrap_or_default();
        let at = |k: &Value| -> Option<[f64; 3]> {
            let p = &pts.get(k.as_u64()? as usize)?["pos"];
            let (u, v) = (p[0].as_f64()?, p[1].as_f64()?);
            Some([0, 1, 2].map(|i| o[i] + u * x[i] + v * y[i]))
        };
        let mut picked: Vec<Value> = Vec::new();
        for c in sf["sketch"]["curves"].as_array().cloned().unwrap_or_default() {
            if c["type"] != "line" || c.get("construction").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let (Some(a), Some(b)) = (at(&c["a"]), at(&c["b"])) else { continue };
            for face in faces {
                let fname = face["name"].as_str().unwrap_or("");
                let Some(fnorm) = face.get("plane_normal").filter(|v| !v.is_null()).map(v3) else { continue };
                if dot(fnorm, n).abs() < 1.0 - 1e-9 {
                    continue;
                }
                let p = v3(&face["point"]);
                let lift = |q: [f64; 3]| {
                    let s = dot(sub(p, q), n);
                    [q[0] + s * n[0], q[1] + s * n[1], q[2] + s * n[2]]
                };
                let (a2, b2) = (lift(a), lift(b));
                let rim: Vec<([f64; 3], [f64; 3])> = edges
                    .iter()
                    .filter(|e| fillets::split(e["name"].as_str().unwrap_or("")).iter().any(|s| s == fname))
                    .map(|e| (v3(&e["start"]), v3(&e["end"])))
                    .collect();
                if rim.iter().any(|(s, t)| on(a2, *s, *t)) && rim.iter().any(|(s, t)| on(b2, *s, *t)) {
                    let mid: Vec<f64> = (0..3).map(|i| round((a2[i] + b2[i]) / 2.0, 9)).collect();
                    let mid = json!(mid);
                    if !picked.contains(&mid) {
                        picked.push(mid);
                    }
                }
            }
        }
        out.push(json!([name, picked]));
    }
    Value::Array(out)
}

/// Planes of a blind extrude, including an end no longer on the body.
fn extrude_end_planes(feature: &Value, prefix: &Value) -> Vec<Value> {
    let extent = &feature["extent"];
    let direction = extent["direction"].as_str().unwrap_or("");
    if feature["type"] != "extrude" || extent["convention"] != "total_distance"
        || extent["through_all"] == true || extent.get("to").is_some()
        || extent.get("distance2").is_some() || extent.get("start_offset").is_some()
        || !matches!(direction, "positive" | "negative" | "symmetric") { return vec![]; }
    let Some(sketch) = prefix["features"].as_array().and_then(|a| a.iter().find(|x|
        x["id"] == feature["sketch"] && x["type"] == "sketch")) else { return vec![] };
    let plane = &sketch["plane"]["plane"];
    let valid = |v: &Value| v.as_array().is_some_and(|a| a.len() == 3 && a.iter().all(|n| n.as_f64().is_some_and(f64::is_finite)));
    if !["origin", "x_dir", "y_dir"].iter().all(|k| valid(&plane[k])) { return vec![]; }
    let expr = &extent["distance"];
    let param = prefix["params"].as_array().and_then(|a| a.iter().find(|p| p["name"] == *expr))
        .map_or(expr, |p| &p["expr"]);
    let Some(distance) = param.as_f64().or_else(|| param.as_str()?.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0) else { return vec![] };
    let (o, x, y) = (v3(&plane["origin"]), v3(&plane["x_dir"]), v3(&plane["y_dir"]));
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| a[i]*b[i]).sum::<f64>();
    if (dot(x, x) - 1.0).abs() > 1e-6 || (dot(y, y) - 1.0).abs() > 1e-6 || dot(x, y).abs() > 1e-6 { return vec![]; }
    let n = [x[1]*y[2] - x[2]*y[1], x[2]*y[0] - x[0]*y[2], x[0]*y[1] - x[1]*y[0]];
    let offsets = if direction == "symmetric" { [-distance/2.0, distance/2.0] }
        else { [0.0, if direction == "positive" { distance } else { -distance }] };
    offsets.iter().map(|t| json!({"point": [o[0]+t*n[0], o[1]+t*n[1], o[2]+t*n[2]], "plane_normal": n})).collect()
}

/// Other picks for a recorded draft of one face whose point misses the body: a later mirror can
/// leave the point on its copy of the same plane. The source feature's faces on that plane,
/// nearest the neutral plane first.
fn recorded_draft_faces(d: &DraftRecord, feats: &[Feature], prefix: &Value, faces: &[Value]) -> Vec<Value> {
    let Some(original) = feats.iter().find(|x| d.sources.first() == Some(&x.fid)) else { return vec![] };
    let Some(id) = prefix["features"].as_array().and_then(|a| a.iter().find(|x| x["name"] == original.name))
        .and_then(|x| x["id"].as_i64()) else { return vec![] };
    if d.points.len() != 1 { return vec![]; }
    let along = |n: [f64; 3], p: [f64; 3], q: [f64; 3]| (0..3).map(|k| n[k] * (p[k] - q[k])).sum::<f64>().abs();
    let (point, stem) = (d.points[0], format!("F{id}:"));
    let mut found: Vec<(f64, &str, &Value)> = faces.iter().filter_map(|x| {
        let name = x["name"].as_str().filter(|n| n.starts_with(&stem))?;
        if !x["plane_normal"].is_array() || !x["point"].is_array() { return None; }
        let (n, q) = (v3(&x["plane_normal"]), v3(&x["point"]));
        if along(n, point, q) > 1e-4 || (0..3).all(|k| (point[k] - q[k]).abs() < 1e-9) { return None; }
        let middle = if x["centroid"].is_array() { v3(&x["centroid"]) } else { q };
        Some((round(along(d.pull, middle, d.origin), 6), name, &x["point"]))
    }).collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1)));
    found.into_iter().take(4).map(|(_, _, q)| json!([[q], d.origin, d.pull])).collect()
}

/// Candidate planar draft faces on the independently rebuilt prefix.
fn planar_draft_candidates(f: &Feature, feats: &[Feature], prefix: &Value, faces: &[Value]) -> Vec<Value> {
    let Some((source, count, neutral)) = f.draft_selection else { return vec![] };
    let Some(original) = feats.iter().find(|x| x.fid == source) else { return vec![] };
    let Some(neutral_original) = feats.iter().find(|x| x.fid == neutral) else { return vec![] };
    let Some(id) = prefix["features"].as_array().and_then(|a| a.iter().find(|x| x["name"] == original.name))
        .and_then(|x| x["id"].as_i64()) else { return vec![] };
    let stem = format!("F{id}:");
    let Some(neutral_id) = prefix["features"].as_array().and_then(|a| a.iter().find(|x| x["name"] == neutral_original.name))
        .and_then(|x| x["id"].as_i64()) else { return vec![] };
    let neutral_stem = format!("F{neutral_id}:");
    let sides: Vec<&Value> = faces.iter().filter(|x| x["name"].as_str().is_some_and(|s| s.starts_with(&(stem.clone() + "side:")))
        && x["plane_normal"].as_array().is_some_and(|a| a.len() == 3)
        && x["point"].as_array().is_some_and(|a| a.len() == 3)).collect();
    let mut ends: Vec<Value> = faces.iter().filter(|x| x["name"].as_str().and_then(|s| s.strip_prefix(&neutral_stem))
        .is_some_and(|s| matches!(s.split(':').next(), Some("start" | "top" | "bottom" | "end")))).cloned().collect();
    if ends.is_empty() {
        if let Some(feature) = prefix["features"].as_array().and_then(|a| a.iter().find(|x| x["id"] == neutral_id)) {
            ends = extrude_end_planes(feature, prefix);
        }
        // The consumed neutral face can be inherited from the side's extrusion.
        // Try its independently rebuilt ends as well as the named source's ends.
        if !ends.is_empty() && source != neutral {
            if let Some(feature) = prefix["features"].as_array().and_then(|a| a.iter().find(|x| x["id"] == id)) {
                let mut adjacent = extrude_end_planes(feature, prefix);
                let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| a[k]*b[k]).sum::<f64>();
                ends.retain(|e| !adjacent.iter().any(|a| {
                    let (n, m, p, q) = (v3(&e["plane_normal"]), v3(&a["plane_normal"]), v3(&e["point"]), v3(&a["point"]));
                    (dot(n, m).abs() - 1.0).abs() < 1e-6
                        && dot([p[0]-q[0], p[1]-q[1], p[2]-q[2]], n).abs() < 1e-6
                }));
                adjacent.extend(ends);
                ends = adjacent;
            }
        }
    }
    if count == 0 || count > sides.len() || ends.is_empty() { return vec![]; }
    fn groups<'a>(sides: &[&'a Value], count: usize, at: usize, cur: &mut Vec<&'a Value>, out: &mut Vec<Vec<&'a Value>>) {
        if out.len() > 8 { return; }
        if cur.len() == count { out.push(cur.clone()); return; }
        for i in at..sides.len() {
            cur.push(sides[i]);
            groups(sides, count, i + 1, cur, out);
            cur.pop();
            if out.len() > 8 { return; }
        }
    }
    let mut selections = Vec::new();
    groups(&sides, count, 0, &mut Vec::new(), &mut selections);
    if selections.len() > 8 { return vec![]; }
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| a[k] * b[k]).sum::<f64>();
    let mut out = Vec::new();
    for group in selections {
        for end in &ends {
            if !end["plane_normal"].as_array().is_some_and(|a| a.len() == 3) || !end["point"].as_array().is_some_and(|a| a.len() == 3) { continue; }
            let n = v3(&end["plane_normal"]);
            if (dot(n, n) - 1.0).abs() > 1e-6 || group.iter().any(|x| dot(n, v3(&x["plane_normal"])).abs() > 1e-6) { continue; }
            for sign in [1.0, -1.0] {
                let pull = n.map(|v| sign * v);
                out.push(json!([group.iter().map(|x| &x["point"]).collect::<Vec<_>>(), end["point"], pull]));
            }
        }
    }
    out
}

/// A translation along a selected plane leaves that plane unchanged. Try
/// orthogonal axes and offset only the parallel planes. The full solid check
/// decides whether a candidate represents the recorded direction.
fn translation_offsets(selected: &[&Value]) -> Vec<Value> {
    let mut normals = Vec::new();
    for face in selected {
        let Some(a) = face["plane_normal"].as_array().filter(|a| a.len() == 3) else { return vec![]; };
        let (Some(x), Some(y), Some(z)) = (a[0].as_f64(), a[1].as_f64(), a[2].as_f64()) else { return vec![]; };
        let n = [x, y, z];
        if !n.iter().all(|v| v.is_finite()) || (n.iter().map(|v| v*v).sum::<f64>() - 1.0).abs() > 1e-6 { return vec![]; }
        normals.push(n);
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for axis in &normals {
        let dots: Vec<f64> = normals.iter().map(|n| (0..3).map(|k| axis[k] * n[k]).sum()).collect();
        if dots.iter().any(|d| d.abs().min((d.abs() - 1.0).abs()) > 1e-6) { continue; }
        let positive = dots.iter().any(|d| *d > 0.5);
        let negative = dots.iter().any(|d| *d < -0.5);
        if positive == negative { continue; }
        let points: Vec<Value> = selected.iter().zip(&dots).filter(|(_, d)| d.abs() > 0.5)
            .map(|(f, _)| f["point"].clone()).collect();
        if seen.insert(json!(points).to_string()) {
            out.push(json!([points, 1]));
            out.push(json!([points, -1]));
        }
    }
    out
}

/// Planar candidates, grouped by the recorded source and face kind.
fn move_face_candidates(f: &Feature, feats: &[Feature], prefix: &Value, faces: &[Value]) -> Vec<Value> {
    if f.move_selection.is_empty() { return vec![]; }
    let Some(built) = prefix["features"].as_array() else { return vec![]; };
    let mut groups = BTreeMap::new();
    for &(fid, number, end) in &f.move_selection {
        let Some(source) = feats.iter().find(|x| x.fid == fid) else { return vec![]; };
        let Some(id) = built.iter().find(|x| x["name"] == source.name).and_then(|x| x["id"].as_i64()) else { return vec![]; };
        groups.entry((id, end)).or_insert_with(Vec::new).push(number);
    }
    fn combinations<'a>(available: &[&'a Value], count: usize, at: usize, current: &mut Vec<&'a Value>, out: &mut Vec<Vec<&'a Value>>) {
        if out.len() > 512 { return; }
        if current.len() == count { out.push(current.clone()); return; }
        if available.len().saturating_sub(at) < count - current.len() { return; }
        for i in at..available.len() {
            current.push(available[i]);
            combinations(available, count, i + 1, current, out);
            current.pop();
            if out.len() > 512 { return; }
        }
    }
    let mut selections: Vec<Vec<&Value>> = vec![vec![]];
    for ((id, end), mut numbers) in groups {
        let count = numbers.len();
        let stem = format!("F{id}:");
        let mut available: Vec<_> = faces.iter().filter(|face| {
            let kind = face["name"].as_str().and_then(|s| s.strip_prefix(&stem))
                .map(|s| s.split(':').next().unwrap_or("").split('#').next().unwrap_or(""));
            let correct = if end { matches!(kind, Some("start" | "top" | "bottom" | "end")) }
                else { kind == Some("side") };
            correct && face["plane_normal"].as_array().is_some_and(|a| a.len() == 3)
                && face["point"].as_array().is_some_and(|a| a.len() == 3)
        }).collect();
        available.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));
        if count > available.len() { return vec![]; }
        let mut choices = Vec::new();
        combinations(&available, count, 0, &mut Vec::new(), &mut choices);
        if selections.len().saturating_mul(choices.len()) > 512 { return vec![]; }
        if !end {
            numbers.sort_unstable();
            choices.sort_by_key(|group| {
                let mut ids: Vec<u32> = group.iter().map(|face| {
                    let name = face["name"].as_str().unwrap_or("");
                    let curve = name.split(":side:").nth(1).unwrap_or("");
                    let digits: String = curve.chars().skip_while(|c| c.is_ascii_alphabetic()).take_while(|c| c.is_ascii_digit()).collect();
                    digits.parse().unwrap_or(0)
                }).collect();
                ids.sort_unstable();
                ids.iter().zip(&numbers).map(|(a, b)| a.abs_diff(*b) as u64).sum::<u64>()
            });
        }
        selections = selections.iter().flat_map(|a| choices.iter().map(move |b| {
            a.iter().chain(b.iter()).copied().collect()
        })).collect();
    }
    if f.move_translation {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for selected in selections {
            for candidate in translation_offsets(&selected) {
                if seen.insert(candidate.to_string()) { out.push(candidate); }
                if out.len() >= 1024 { return out; }
            }
        }
        return out;
    }
    selections.into_iter().flat_map(|selected| {
        let points: Vec<_> = selected.iter().map(|v| &v["point"]).collect();
        [json!([points, 1]), json!([points, -1])]
    }).collect()
}

/// (kind, design id) of the face SolidWorks names for a mirror or shell, when its feature is in
/// the design.
fn want_face(ctx: &Ctx, f: &Feature, d: &Value) -> Option<(&'static str, Option<i64>)> {
    let mf = f.mirror_face?;
    let src = ctx.feats.iter().find(|x| x.fid == mf.fid).map(|x| x.name.clone());
    let id = src.and_then(|s| d["features"].as_array()?.iter().find(|g| g["name"] == s.as_str()).and_then(|g| g["id"].as_i64()));
    Some((mf.kind(), id))
}

fn fits_face(face: &Value, want: &Option<(&'static str, Option<i64>)>, d: &Value) -> bool {
    let Some((kind, id)) = want else { return false };
    let Some(name) = face.get("name").and_then(Value::as_str) else { return false };
    let Some(fc) = fillets::faces_in(&format!("{name}|{name}"), d) else { return false };
    fc.0 .0 == *kind && Some(fc.0 .1) == *id
}

/// Candidate points on the face named by an extrusion's end reference. A side
/// number belongs to the source format, so try the source feature's side faces
/// when there is no direct mapping to a sketch curve. The normal rebuild check
/// still decides whether any candidate is the selected face.
fn named_end_faces<'a>(f: &Feature, feats: &[Feature], d: &Value, faces: &'a [Value]) -> Vec<&'a Value> {
    let Some(reference) = f.end_face else { return vec![] };
    if !matches!(f.end_type, Some(4 | 5)) { return vec![]; }
    let mut sources = feats.iter().filter(|x| x.fid == reference.fid);
    let Some(source) = sources.next() else { return vec![] };
    if sources.next().is_some() { return vec![]; }
    let Some(id) = d["features"].as_array().and_then(|fs| fs.iter().find(|x| x["name"] == source.name).and_then(|x| x["id"].as_i64())) else { return vec![] };
    let mut out: Vec<&Value> = Vec::new();
    for face in faces {
        let Some(name) = face["name"].as_str() else { continue; };
        let Some(((kind, fid, which), _)) = fillets::faces_in(&format!("{name}|{name}"), d) else { continue; };
        if fid != id || kind != reference.kind() { continue; }
        if !reference.side && source_kind_has_ends(&source.kind) {
            let matches_end = match reference.v {
                0 => matches!(which.as_str(), "start" | "bottom"),
                1 => matches!(which.as_str(), "top" | "end"),
                _ => false,
            };
            if !matches_end { continue; }
        }
        let Some(point) = face["point"].as_array().filter(|p| p.len() == 3 && p.iter().all(|v| v.as_f64().is_some_and(f64::is_finite))) else { continue; };
        if !out.iter().any(|x| x["point"].as_array() == Some(point)) { out.push(face); }
    }
    if reference.side {
        // Side numbers are an ordering hint, since sketch and face numbering can differ.
        let wanted = format!("l{}", reference.v);
        out.sort_by_key(|face| {
            let name = face["name"].as_str().unwrap_or("");
            fillets::faces_in(&format!("{name}|{name}"), d).is_none_or(|x| x.0.2 != wanted)
        });
    }
    out
}

/// The selected sketch axis and its origin in millimetres.
fn extrusion_axis(f: &Feature, feats: &[Feature], planes: &HashMap<String, usize>) -> Option<([f64; 3], [f64; 3])> {
    let sk = feats.iter().find(|x| Some(&x.name) == f.profile.as_ref())?.sketch.as_ref()?;
    let choice = f.profile.as_ref().and_then(|n| planes.get(n)).copied().unwrap_or(0);
    let ([_x, _y, n], origin) = sk.planes.get(choice.min(sk.planes.len().saturating_sub(1)))?.0;
    let norm2: f64 = n.iter().map(|v| v*v).sum();
    if !norm2.is_finite() || (norm2-1.0).abs() > 1e-8 || origin.iter().any(|v| !v.is_finite()) { return None; }
    Some((n, origin.map(|v| v*1000.0)))
}

/// Only parallel planar faces establish a distance along the sketch normal.
fn face_axis_offset(face: &Value, n: [f64; 3], origin: [f64; 3]) -> Option<f64> {
    let vec3 = |v: &Value| -> Option<[f64; 3]> {
        let a = v.as_array().filter(|a| a.len() == 3)?;
        Some([a[0].as_f64().filter(|v| v.is_finite())?, a[1].as_f64().filter(|v| v.is_finite())?, a[2].as_f64().filter(|v| v.is_finite())?])
    };
    let (m, p) = (vec3(&face["plane_normal"])?, vec3(&face["point"])?);
    let norm = m.iter().map(|v| v*v).sum::<f64>().sqrt();
    let dot: f64 = (0..3).map(|i| n[i]*m[i]).sum();
    if norm < 1e-12 || (dot.abs()/norm-1.0).abs() > 1e-8 { return None; }
    let offset: f64 = (0..3).map(|i| n[i]*(p[i]-origin[i])).sum();
    offset.is_finite().then_some(offset)
}

/// Filter and order the source faces before applying the bound, so unrelated
/// curved or oblique faces cannot hide a later usable planar face.
fn named_end_offsets(f: &Feature, feats: &[Feature], d: &Value, faces: &[Value], axis: ([f64; 3], [f64; 3])) -> Vec<f64> {
    let mut offsets = Vec::new();
    for face in named_end_faces(f, feats, d, faces) {
        let Some(v) = face_axis_offset(face, axis.0, axis.1) else { continue; };
        if !offsets.iter().any(|w: &f64| (*w-v).abs() < 1e-6) {
            offsets.push(v);
            if offsets.len() == 8 { break; }
        }
    }
    offsets
}

fn end_offsets(f: &Feature) -> Vec<f64> {
    if f.end_type == Some(5) {
        let Some(v) = f.depth_mm.filter(|v| v.is_finite() && *v > 0.0) else { return vec![]; };
        vec![-v, v]
    } else { vec![0.0] }
}

/// An end a distance off a face that isn't named: the spans from the sketch plane to that
/// distance either side of each flat face across the extrude.
fn offset_face_spans(f: &Feature, feats: &[Feature], faces: &[Value], planes: &HashMap<String, usize>) -> Vec<(&'static str, f64)> {
    let mut out: Vec<(&str, f64)> = Vec::new();
    if f.end_type != Some(5) { return out; }
    let Some(axis) = extrusion_axis(f, feats, planes) else { return out; };
    for face in faces {
        let Some(v) = face_axis_offset(face, axis.0, axis.1) else { continue };
        for off in end_offsets(f) {
            let signed = v + off;
            let side = if signed > 0.0 { "positive" } else { "negative" };
            if signed.abs() > 1e-6 && out.len() < 16 && !out.iter().any(|(d, s)| *d == side && (*s - signed.abs()).abs() < 1e-6) {
                out.push((side, signed.abs()));
            }
        }
    }
    out
}

/// Prefer a span from the sketch plane to an explicitly named face.
fn named_end_spans(f: &Feature, feats: &[Feature], d: &Value, faces: &[Value], planes: &HashMap<String, usize>) -> Vec<(&'static str, f64)> {
    let Some(axis) = extrusion_axis(f, feats, planes) else { return vec![]; };
    let mut out: Vec<(&str, f64)> = Vec::new();
    for end in named_end_offsets(f, feats, d, faces, axis) {
        for off in end_offsets(f) {
            let signed = end+off;
            if signed.abs() < 1e-6 { continue; }
            let dir = if signed > 0.0 { "positive" } else { "negative" };
            let span = signed.abs();
            if !out.iter().any(|(d,v)| *d == dir && (*v-span).abs() < 1e-6) { out.push((dir, span)); }
        }
    }
    out
}

/// Pair a parallel prefix face with the named end face when a sketch-plane
/// span does not rebuild the solid. Alternate ends before consuming the bound.
fn named_end_pairs(f: &Feature, feats: &[Feature], d: &Value, faces: &[Value], planes: &HashMap<String, usize>) -> Vec<(&'static str, f64, f64)> {
    let Some(axis) = extrusion_axis(f, feats, planes) else { return vec![]; };
    let ends = named_end_offsets(f, feats, d, faces, axis);
    let mut starts: Vec<f64> = Vec::new();
    for face in faces {
        if let Some(v) = face_axis_offset(face, axis.0, axis.1) {
            if v.abs() > 1e-6 && !starts.iter().any(|w| (*w-v).abs() < 1e-6) { starts.push(v); }
        }
    }
    starts.sort_by(|a,b| a.abs().total_cmp(&b.abs()));
    starts.truncate(8);
    let mut out: Vec<(&str, f64, f64)> = Vec::new();
    for start in starts {
        for &end in &ends {
            for off in end_offsets(f) {
                let signed = (end+off)-start;
                if signed.abs() < 1e-6 { continue; }
                let direction = if signed > 0.0 { "positive" } else { "negative" };
                let span = signed.abs();
                if !out.iter().any(|(d,s,t)| *d == direction && (*s-span).abs() < 1e-6 && (*t-start).abs() < 1e-6) {
                    out.push((direction, span, start));
                    if out.len() == 12 { return out; }
                }
            }
        }
    }
    out
}

/// A named side and an opposing parallel side of the same source can bound
/// the extrusion. Require an exact side identifier for this ordering hint.
fn anchored_end_pair(f: &Feature, feats: &[Feature], d: &Value, faces: &[Value], planes: &HashMap<String, usize>) -> Option<((&'static str, f64), (&'static str, f64, f64))> {
    let reference = f.end_face.filter(|r| r.side && f.end_type == Some(4))?;
    let axis = extrusion_axis(f, feats, planes)?;
    let end = named_end_faces(f, feats, d, faces).into_iter().find(|face| {
        let name = face["name"].as_str().unwrap_or("");
        fillets::faces_in(&format!("{name}|{name}"), d).is_some_and(|x| x.0.2 == format!("l{}", reference.v))
            && face_axis_offset(face, axis.0, axis.1).is_some()
    })?;
    let end_offset = face_axis_offset(end, axis.0, axis.1)?;
    if end_offset.abs() < 1e-6 { return None; }
    let name = end["name"].as_str()?;
    let ((_, source_id, _), _) = fillets::faces_in(&format!("{name}|{name}"), d)?;
    let normal = |face: &Value| -> Option<[f64; 3]> {
        let n = face["plane_normal"].as_array()?;
        Some([n.get(0)?.as_f64()?, n.get(1)?.as_f64()?, n.get(2)?.as_f64()?])
    };
    let end_normal = normal(end)?;
    let mut starts = Vec::new();
    for face in faces {
        let name = face["name"].as_str().unwrap_or("");
        let Some(((kind, id, _), _)) = fillets::faces_in(&format!("{name}|{name}"), d) else { continue; };
        if kind != "side" || id != source_id { continue; }
        let (Some(start), Some(n)) = (face_axis_offset(face, axis.0, axis.1), normal(face)) else { continue; };
        let dot: f64 = (0..3).map(|i| n[i]*end_normal[i]).sum();
        let norm = (n.iter().map(|v| v*v).sum::<f64>() * end_normal.iter().map(|v| v*v).sum::<f64>()).sqrt();
        if norm < 1e-12 || dot/norm > -1.0+1e-8 || start.abs() < 1e-6 || start*end_offset <= 0.0 || start.abs() >= end_offset.abs()-1e-6 { continue; }
        starts.push(start);
    }
    let start = starts.into_iter().min_by(|a,b| a.abs().total_cmp(&b.abs()))?;
    let direction = |v: f64| if v > 0.0 { "positive" } else { "negative" };
    let signed = end_offset-start;
    Some(((direction(end_offset), end_offset.abs()), (direction(signed), signed.abs(), start)))
}

fn prefer_paired_prefix(plain: Option<&Eval>, pair: Option<&Eval>) -> bool {
    let valid = |r: &Eval| r.errors.is_empty() && r.volume.is_some_and(|v| v.is_finite() && v != 0.0)
        && r.area.is_some_and(f64::is_finite) && r.lo.is_some() && r.hi.is_some() && r.com.is_some();
    match (plain.filter(|r| valid(r)), pair.filter(|r| valid(r))) {
        (Some(a), Some(b)) => geometry_key(a) != geometry_key(b),
        (None, Some(_)) => true,
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn probe_extrude_span(ctx: &mut Ctx, choices: &Choices, picks: &Picks, f: &Feature,
                      way: &(Option<&str>, Option<f64>, Option<Vec<usize>>), op: Option<&str>,
                      direction: &str, span: f64, start: Option<f64>) -> Option<Eval> {
    let mut c = choices.clone();
    c.insert(f.name.clone(), json!([direction, op]));
    let mut p = picks.with(&format!("span:{}", f.name), json!(span));
    if let Some(start) = start { p = p.with(&format!("start:{}", f.name), json!(start)); }
    if let Some(side) = way.0 { p = p.with(&format!("thin:{}", f.name), json!(side)); }
    if let Some(open) = way.1 { p = p.with(&format!("open:{}", f.profile.as_deref().unwrap_or("")), json!(open)); }
    if let Some(long) = &way.2 { p = p.with(&format!("long:{}", f.profile.as_deref().unwrap_or("")), json!(long)); }
    ctx.prefix(&c, &p, &f.name).1
}

fn source_kind_has_ends(kind: &str) -> bool {
    matches!(kind, "boss" | "cut" | "revolve" | "revcut")
}

/// A From: Offset on a through-all feature moves its start while leaving its extent unbounded.
fn from_offset_span(f: &Feature, offset_mm: f64) -> Option<f64> {
    if f.through_all {
        None
    } else {
        f.depth_mm.filter(|d| *d != 0.0).is_none().then_some(offset_mm)
    }
}

fn from_pair_rank(recorded_direction: Option<&str>, direction: &str, edges_off: i64) -> (bool, i64) {
    (recorded_direction.is_some_and(|recorded| recorded != direction), edges_off)
}

/// Complete designs, built feature by feature (see the Python's `_sequential`).
fn sequential(ctx: &mut Ctx, choices: &Choices, sink: &mut Sink) -> bool {
    use std::f64::consts::PI;
    let order: Vec<Feature> = ctx
        .feats
        .iter()
        .filter(|f| {
            [
                "boss", "cut", "revolve", "revcut", "fillet", "chamfer", "hole", "mirror", "thread", "pattern", "dome", "rib", "split", "sweep", "sweepcut", "loft", "loftcut", "shell", "draft", "moveface", "scale",
                "sheetbase", "sheetconvert", "sheettab", "sheetedge", "sheetcorner", "sheetclose", "sheetfold", "surfcut", "deletebody", "thicken", "combine",
            ]
            .contains(&f.kind.as_str())
        })
        .cloned()
        .collect();
    // a through-all boss's depth is unbounded in principle, but it can't add more than its profile
    // swept across the whole part: bound it by the part's extent so the "too small" prune can fire
    // on a body a wrong choice has shrunk. Generous (2x the box diagonal, and depth <= diagonal),
    // so no correct body is pruned. See the Python.
    let ext = ctx.rf.as_ref().and_then(|r| match (r.lo, r.hi) {
        (Some(lo), Some(hi)) => Some(2.0 * ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt()),
        _ => None,
    });
    let most = |f: &Feature, feats: &[Feature]| -> Option<f64> {
        let sk = feats.iter().find(|x| Some(&x.name) == f.profile.as_ref()).and_then(|x| x.sketch.as_ref())?;
        if !(f.kind == "boss" || f.kind == "cut") || design::open_chain_ends(sk).is_some() {
            return None;
        }
        let loop_area = |loops: Vec<(Vec<String>, design::Poly)>| -> f64 { loops.into_iter().map(|(_ids, poly)| {
            let n = poly.len();
            (0..n).map(|i| poly[i].0 * poly[(i + 1) % n].1 - poly[(i + 1) % n].0 * poly[i].1).sum::<f64>().abs() * 0.5e6
        }).sum() };
        // An exterior at a junction can be larger than the ordinary loops.
        let mut area = loop_area(design::loops(sk)).max(loop_area(design::outer_line_loops(sk).unwrap_or_default()));
        if let Some(regions) = &f.regions {
            area = area.max(crate::features::regions::area(sk, regions) * 1e6);
        }
        let p = &sk.points;
        area += sk.arcs.iter().map(|(a, _b, c)| PI * ((p[a].0 - p[c].0).hypot(p[a].1 - p[c].1) * 1000.0).powi(2) / 2.0).sum::<f64>();
        area += sk.circles.iter().map(|(_c, r)| PI * (r * 1000.0).powi(2)).sum::<f64>();
        area += sk.ellipses.iter().map(|(c, m, r)| PI * (p[c].0 - p[m].0).hypot(p[c].1 - p[m].1) * r * 1e6).sum::<f64>();
        // An unread or open profile supplies no upper bound on the extrusion.
        if !area.is_finite() || area <= 0.0 { return None; }
        // (a wall may lie outside its profile, and a drafted side leans out of it)
        if f.thin_mm.is_some() || f.alt_thin_mm.is_some() || f.draft_deg.is_some() {
            return None;
        }
        // (a depth is the whole length only where the extrude ends by it)
        if f.through_all || f.both_ways || !matches!(f.end_type, None | Some(0) | Some(6)) || f.depth_mm.is_none_or(|d| d == 0.0) {
            return ext.map(|e| area * e);
        }
        Some(area * f.depth_mm.unwrap() * 1.05)
    };
    // what the features after each step can still add at most, or none where that isn't known
    let adds: Vec<Option<f64>> = (0..=order.len()).map(|i| (i..order.len()).map(|k| {
        let f = &order[k];
        match f.kind.as_str() {
            "boss" => most(f, ctx.feats),
            "cut" if f.alt_kind.as_deref() == Some("boss") => most(f, ctx.feats),
            "cut" | "hole" | "revcut" | "sweepcut" | "loftcut" | "shell" if f.alt_kind.is_none() || f.alt_kind.as_deref() == Some("cut") => Some(0.0),
            "fillet" | "chamfer" => ext.and_then(|e| rounds_fill(f, e / 2.0)),
            "pattern" | "mirror" => copies_nothing_added(&order, k).then_some(0.0),
            _ => None,
        }
    }).sum()).collect();
    // the same as is likely, with what they can take (`Shared::unlikely`)
    if order.iter().any(|f| f.kind == "fillet" || f.kind == "chamfer") {
        load_ref_edges(ctx);
    }
    let mut lengths: Vec<f64> = ctx.ref_edge_lengths.iter().flatten().copied().filter(|l| l.is_finite() && *l > 0.0).collect();
    lengths.sort_by(|a, b| b.total_cmp(a));
    let each: Vec<(Option<f64>, Option<f64>)> = (0..order.len()).map(|k| {
        let f = &order[k];
        match f.kind.as_str() {
            "boss" => (most(f, ctx.feats), f.alt_kind.is_none().then_some(0.0)),
            "hole" => (Some(0.0), hole_takes(f, ctx.feats)),
            "fillet" | "chamfer" => { let v = round_changes(f, &lengths); (v, v) }
            "cut" if f.alt_kind.as_deref() == Some("boss") => (most(f, ctx.feats), None),
            "cut" | "revcut" | "sweepcut" | "loftcut" | "shell" => (Some(0.0), None),
            "pattern" | "mirror" => (copies_nothing_added(&order, k).then_some(0.0), None),
            _ => (None, None),
        }
    }).collect();
    let likely: Vec<(Option<f64>, Option<f64>)> = (0..=order.len()).map(|i| (each[i..].iter().map(|x| x.0).sum(), each[i..].iter().map(|x| x.1).sum())).collect();
    // a scale changes the solid's size and place: before it, neither the volume bounds nor the
    // part's box say anything about the solid built so far
    let first_scale = order.iter().position(|f| f.kind == "scale").unwrap_or(order.len());
    // whether a cut is still to come after each step: material outside the part's box can still go
    // (a pattern or mirror of the cut before it, or a round on the corners that stick out, also
    // takes it: notches round a ring, the first cut alone and the others a pattern of it)
    let cut_after: Vec<bool> = order
        .iter()
        .map(|f| {
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            ctx.feats[at + 1..].iter().any(|x| {
                ["cut", "hole", "revcut", "sweepcut", "loftcut", "fillet", "chamfer", "draft", "sheetconvert", "deletebody", "thicken", "split", "surfcut", "combine"].contains(&x.kind.as_str())
                    || x.alt_kind.as_deref() == Some("cut")
                    || (["pattern", "mirror"].contains(&x.kind.as_str()) && ctx.feats[..=at].iter().any(|y| ["cut", "hole"].contains(&y.kind.as_str())))
            })
        })
        .collect();
    // whether anything still to come after each step can add material (and so grow the solid's
    // box): cuts, holes, fillets, chamfers and shells never reach past the solid they work on
    // (a pattern copies features: one with nothing before it that adds material but the first
    // solid only copies cuts, holes and rounds, and adds none)
    let adds_kind = |x: &Feature| {
        ["boss", "revolve", "sweep", "loft", "mirror", "thread", "dome", "rib", "scale", "draft", "moveface", "import", "thicken", "sheetbase", "sheetconvert", "sheettab", "sheetedge", "sheetclose"]
            .contains(&x.kind.as_str())
            || x.alt_kind.as_deref() == Some("boss")
    };
    let add_after: Vec<bool> = order
        .iter()
        .map(|f| {
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            ctx.feats.iter().enumerate().skip(at + 1).any(|(k, x)| adds_kind(x) || (x.kind == "pattern" && ctx.feats[..k].iter().filter(|y| adds_kind(y)).count() > 1))
        })
        .collect();
    let flat: Vec<bool> = order
        .iter()
        .map(|f| {
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            let before = &ctx.feats[..at];
            before.iter().filter(|x| x.kind == "sheetunfold").count() > before.iter().filter(|x| x.kind == "sheetrefold").count()
        })
        .collect();
    // before a sketched bend the sheet lies flat: outside the folded part's box, and its volume
    // still to change by what the bend takes up
    let fold_after: Vec<bool> = (0..order.len()).map(|i| order[i + 1..].iter().any(|f| f.kind == "sheetfold")).collect();
    let flat: Vec<bool> = flat.iter().zip(&fold_after).map(|(a, b)| *a || *b).collect();
    let takes_only: Vec<bool> = order.iter().map(|f| {
        let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
        only_takes_away(&ctx.feats[at + 1..])
    }).collect();
    let move_after: Vec<bool> = order.iter().map(|f| moved_after(ctx.feats, &f.name)).collect();
    let holes_after: Vec<Option<Vec<Drilled>>> = order.iter().map(|f| {
        let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
        holes_only(&ctx.feats[at + 1..], ctx.feats)
    }).collect();
    let (mut adds, mut likely, mut takes_only, mut holes_after) = (adds, likely, takes_only, holes_after);
    for (k, f) in order.iter().enumerate().filter(|(_, f)| ctx.left_out.iter().any(|x| x.0 == f.name)) {
        // what a round left out would add or take stays missing to the end
        let most = ext.and_then(|e| rounds_fill(f, e / 2.0));
        for i in k + 1..=order.len() {
            adds[i] = adds[i].zip(most).map(|(a, b)| a + b);
            likely[i] = (likely[i].0.zip(each[k].0).map(|(a, b)| a + b), likely[i].1.zip(each[k].1).map(|(a, b)| a + b));
        }
        for i in k..order.len() {
            takes_only[i] = false;
            holes_after[i] = None;
        }
    }
    let shared = Shared { holes_after, flat, order, adds, likely, first_scale, cut_after, add_after, fold_after, takes_only, move_after };
    step(ctx, &shared, 0, choices, &Picks::new(), None, sink)
}

struct Shared {
    /// Where only holes follow a step: those holes (`holes_only`).
    holes_after: Vec<Option<Vec<Drilled>>>,
    /// Whether the sheet is unfolded at each step (between an unfold and the fold after it).
    flat: Vec<bool>,
    first_scale: usize,
    /// Whether every feature after each step can only take material away.
    takes_only: Vec<bool>,
    move_after: Vec<bool>,
    cut_after: Vec<bool>,
    add_after: Vec<bool>,
    fold_after: Vec<bool>,
    order: Vec<Feature>,
    adds: Vec<Option<f64>>,
    /// What the features from each step on are likely to add and to take at most.
    likely: Vec<(Option<f64>, Option<f64>)>,
}

impl Shared {
    /// The part's own numbers for the box check at step i, or none while a scale is still to
    /// come (or, in the second pass, a cut that could trim it).
    fn box_rf<'a>(&self, rf: Option<&'a Eval>, i: usize, relax: bool) -> Option<&'a Eval> {
        // (an unfolded sheet lies outside the folded part's box until it is folded again; a
        // split or surface cut still to come may leave pieces outside it for a body delete)
        if self.first_scale != self.order.len()
            || (relax && self.cut_after[i])
            || self.flat[i]
            || self.move_after[i]
            || self.order.get(i + 1..).is_some_and(|r| r.iter().any(|x| ["split", "surfcut"].contains(&x.kind.as_str())))
        {
            None
        } else {
            rf
        }
    }

    /// Whether the volume after step i says nothing of the part's yet: a scale, a fold or a move is
    /// still to come.
    fn volume_apart(&self, i: usize) -> bool {
        let at = |v: &[bool]| v.get(i).copied().unwrap_or(false);
        self.first_scale != self.order.len() && i < self.first_scale || at(&self.flat) || at(&self.move_after) || at(&self.fold_after)
    }

    /// Whether the features after step i would have to add or take more than is likely: left for
    /// the second pass, so the search goes back to what is wrong before them, not through every
    /// way of the last ones.
    fn unlikely(&self, want: f64, have: f64, i: usize) -> bool {
        let Some((add, take)) = self.likely.get(i + 1) else { return false };
        !self.volume_apart(i) && (add.is_some_and(|a| have + a < want * (1.0 - REL)) || take.is_some_and(|t| have - t > want * (1.0 + REL)))
    }

    /// Can the solid after step i still become the part?
    fn reachable(&self, rf: Option<&Eval>, r: &Eval, i: usize) -> bool {
        if self.volume_apart(i) {
            return true;
        }
        let Some(target) = rf.and_then(|x| x.volume).filter(|v| *v != 0.0) else { return true };
        let v = r.volume.unwrap_or(0.0);
        self.adds.get(i + 1).copied().flatten().is_none_or(|a| v + a >= target * (1.0 - REL))
    }
}

/// The paths a curve-driven pattern may run along, each with the spacing (mm) to use on it: each
/// construction line of the path sketch, its copies spread equally from end to end (SolidWorks'
/// equal spacing, where the recorded spacing is not what was used), longest first, then the
/// connected curve chains at the recorded spacing.
fn curve_pattern_paths(sk: &crate::features::Sketch, count: f64, spacing: f64) -> Vec<(Vec<String>, f64)> {
    let gaps = count.trunc() - 1.0;
    let length = |n: usize| {
        let (a, b) = sk.lines[n];
        sk.points.get(&a).zip(sk.points.get(&b)).map(|(p, q)| (p.0 - q.0).hypot(p.1 - q.1) * 1000.0)
    };
    let mut even: Vec<(usize, f64)> = sk.construction.iter()
        .filter_map(|&n| (n < sk.lines.len()).then(|| length(n)).flatten().map(|l| (n, l)))
        .filter(|&(_, l)| gaps >= 1.0 && l > 0.0)
        .collect();
    even.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    even.into_iter().map(|(n, l)| (vec![format!("l{}", n + 1)], l / gaps))
        .chain(design::connected_curve_chains(sk).into_iter().map(|c| (c, spacing)))
        .collect()
}

/// Whether a feature after this one moves a body: until then the body lies elsewhere than in the
/// part, and its box says nothing.
fn moved_after(feats: &[Feature], name: &str) -> bool {
    let at = feats.iter().position(|x| x.name == name).map_or(0, |k| k + 1);
    feats[at..].iter().any(|x| x.kind == "move")
}

/// Whether these features can only take material away. A fillet or chamfer fills an inside corner,
/// and a pattern or mirror may copy a boss: they may add.
fn only_takes_away(rest: &[Feature]) -> bool {
    rest.iter().all(|f| match f.kind.as_str() {
        "sketch" | "absorbed" | "plane" => true,
        "cut" => f.alt_kind.as_deref() != Some("boss"),
        "hole" | "revcut" | "sweepcut" | "loftcut" | "shell" | "surfcut" => true,
        _ => false,
    })
}

/// The most a hole feature can take: the area (mm²) of its circle at its widest, for every point it
/// may be drilled at together, and the ways it may run (its sketch's normal on each plane the
/// sketch may lie on; none given: any way).
struct Drilled {
    area: f64,
    along: Vec<[f64; 3]>,
}

/// These features where they are holes and nothing else that changes the solid.
fn holes_only(rest: &[Feature], feats: &[Feature]) -> Option<Vec<Drilled>> {
    let mut out = Vec::new();
    for f in rest {
        match f.kind.as_str() {
            "sketch" | "absorbed" | "plane" => {}
            "hole" => {
                if f.hole.contains_key("slot_length") {
                    return None;
                }
                let wide = ["diameter", "cs_diameter", "cb_diameter"].iter().filter_map(|k| f.hole.get(*k)).map(|v| v.as_f64().filter(|d| d.is_finite() && *d > 0.0))
                    .collect::<Option<Vec<f64>>>()?.into_iter().reduce(f64::max)?;
                let mut along = Vec::new();
                let points = if !f.points3d.is_empty() { f.points3d.len() } else {
                    let sk = feats.iter().find(|x| Some(&x.name) == f.profile.as_ref())?.sketch.as_ref()?;
                    // (its sketch's own points, not those of curves, unless it has no other; and
                    // the origin)
                    let on_curve: HashSet<u32> = sk.lines.iter().flat_map(|l| [l.0, l.1]).chain(sk.arcs.iter().flat_map(|a| [a.0, a.1, a.2])).chain(sk.circles.iter().map(|c| c.0)).collect();
                    let own = sk.points.keys().filter(|q| !on_curve.contains(q) || sk.placed_points.contains(q)).count();
                    // (one on a 3D sketch's point may run square to the face there instead)
                    if !sk.planes.iter().any(|p| p.1.starts_with("a 3D sketch")) {
                        along = sk.planes.iter().map(|(([_, _, n], _), _)| *n).collect();
                    }
                    1 + if own > 1 { own } else { sk.points.len() }
                };
                out.push(Drilled { area: points as f64 * std::f64::consts::PI * (wide / 2.0).powi(2), along });
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Whether a build holds more material than the part and these holes, the only features left, can't
/// take the rest away: none is longer than the build's box is along it, in each of its bodies.
fn too_much_for_holes(holes: Option<&[Drilled]>, want: f64, r: &Eval) -> bool {
    let (Some(holes), Some(have), Some(lo), Some(hi)) = (holes, r.volume, r.lo, r.hi) else { return false };
    let size = [0, 1, 2].map(|k| hi[k] - lo[k]);
    let across = size.iter().map(|s| s * s).sum::<f64>().sqrt();
    let most: f64 = holes.iter().map(|h| {
        let long = h.along.iter().map(|n| (0..3).map(|k| n[k].abs() * size[k]).sum::<f64>() / n.iter().map(|c| c * c).sum::<f64>().sqrt())
            .reduce(f64::max).filter(|l| l.is_finite()).unwrap_or(across);
        h.area * long
    }).sum();
    have - most * r.names.len().max(1) as f64 > want * (1.0 + REL)
}

/// The most a fillet or chamfer can add, filling inside corners: none of its edges is longer than
/// a circle round the part, `across` wide, and across an edge it fills no more than half the
/// square on its size (a fillet in a square corner fills 0.21 of it, a chamfer 0.5).
fn rounds_fill(f: &Feature, across: f64) -> Option<f64> {
    if f.edges.is_empty() || f.full_round {
        return None;
    }
    let size = round_size(f)?;
    Some(f.edges.len() as f64 * std::f64::consts::PI * across * size * size / 2.0)
}

/// For a fillet of several sizes, which size each of its edges takes (0 the fillet's own, then
/// `variable_radii_mm` in order): that of the part's cylinder of one of those radii nearest the edge.
fn sizes_beside(ctx: &mut Ctx, f: &Feature, edges: &[(Value, String)]) -> Option<Vec<usize>> {
    let sizes: Vec<f64> = f.radius_mm.iter().copied().chain(f.variable_radii_mm.iter().map(|r| r.1)).collect();
    if sizes.len() != f.variable_radii_mm.len() + 1 {
        return None;
    }
    let reference = ctx.reference.clone();
    let cylinders: Vec<(f64, [f64; 3], [f64; 3])> = ctx.ev.faces(&reference)?.as_array()?.iter()
        .filter_map(|c| c.get("cylinder").filter(|v| !v.is_null()))
        .filter_map(|cy| Some((cy["radius"].as_f64()?, v3(&cy["origin"]), v3(&cy["axis"]))))
        .collect();
    edges.iter().map(|(at, _)| {
        at.as_array()?;
        let m = v3(at);
        cylinders.iter()
            .filter_map(|&(radius, origin, axis)| {
                let size = sizes.iter().position(|s| (s - radius).abs() < 1e-6)?;
                let d = [0, 1, 2].map(|k| m[k] - origin[k]);
                let along: f64 = (0..3).map(|k| d[k] * axis[k]).sum();
                let off = (0..3).map(|k| (d[k] - along * axis[k]).powi(2)).sum::<f64>().sqrt();
                // (the edge lay outside the round: no nearer its axis than the radius)
                (off > radius * 1.01 && off < radius * 4.0).then_some((off - radius, size))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| x.1)
    }).collect()
}

/// The size a round's or chamfer's record gives it: the largest where it has more than one.
fn round_size(f: &Feature) -> Option<f64> {
    let mut sizes: Vec<f64> = f.radius_mm.iter().chain(&f.chamfer_mm2).copied().chain(f.variable_radii_mm.iter().map(|r| r.1)).collect();
    if let (Some(d), Some(a)) = (f.radius_mm, f.chamfer_deg) {
        sizes.push(d * a.to_radians().tan().abs());
    }
    sizes.into_iter().reduce(f64::max).filter(|s| s.is_finite() && *s > 0.0)
}

/// What a fillet or chamfer is likely to add or take at most: its edges as long as the part's
/// longest, each corner a little sharper than square. `lengths`: the part's edges, longest first.
fn round_changes(f: &Feature, lengths: &[f64]) -> Option<f64> {
    if f.edges.is_empty() || f.full_round || lengths.is_empty() {
        return None;
    }
    let long: f64 = (0..f.edges.len()).map(|k| lengths[k.min(lengths.len() - 1)]).sum();
    Some(long * round_size(f)?.powi(2) * if f.kind == "fillet" { 0.25 } else { 0.5 })
}

/// What a hole of a recorded depth is likely to take at most: its widest circle, as deep as it is
/// with its tip, at every point it may be drilled at.
fn hole_takes(f: &Feature, feats: &[Feature]) -> Option<f64> {
    let area = holes_only(std::slice::from_ref(f), feats)?.first()?.area;
    let size = |k: &str| f.hole.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0);
    Some(area * (size("depth")? + size("diameter")?))
}

/// Whether a pattern or mirror repeats only what takes material away: no boss, and no fillet or
/// chamfer, which may fill a corner.
fn copies_nothing_added(order: &[Feature], k: usize) -> bool {
    let takes = |x: &Feature| ["cut", "hole", "revcut", "sweepcut", "loftcut"].contains(&x.kind.as_str()) && x.alt_kind.as_deref() != Some("boss");
    sources(&order[k], &order[..k]).is_some_and(|names| {
        names.iter().all(|n| (0..k).any(|j| order[j].name == *n && (takes(&order[j]) || ["pattern", "mirror"].contains(&order[j].kind.as_str()) && copies_nothing_added(order, j))))
    })
}

/// Whether a build holds less material than the part with nothing left that could add any.
fn cannot_grow_back(takes_only: bool, want: f64, have: f64) -> bool {
    takes_only && have < want * (1.0 - REL)
}

/// `ok` at step i, noting when the box check alone stopped a build a later cut could trim.
fn ok_at(ctx: &mut Ctx, sh: &Shared, r: &Option<Eval>, i: usize) -> bool {
    let rf = ctx.rf.clone();
    let box_ok = ok(sh.box_rf(rf.as_ref(), i, ctx.relax_box), r);
    // This narrow exception lets the corroborated first extrusion and its
    // matching prefixes reach a later cut without relaxing every candidate.
    let temporary = !box_ok && r.as_ref().is_some_and(|r| {
        r.errors.is_empty() && r.volume.is_some_and(|v| v.is_finite() && v != 0.0)
            && temporary_box_matches_record(ctx.feats, &ctx.planes, &sh.order[i], r, sh.cut_after[i])
    });
    if box_ok || temporary {
        // with only cuts left, a build with less material than the part can't become the part (a
        // wrong choice before its last fillet)
        if let (Some(want), Some(have)) = (rf.as_ref().and_then(|e| e.volume).filter(|v| *v > 0.0), r.as_ref().and_then(|e| e.volume)) {
            if !sh.flat[i] && cannot_grow_back(sh.takes_only[i], want, have) {
                return false;
            }
            // with only holes left, nor can one with far more (a cut before them that took too
            // little): the ways of the holes needn't be tried on it
            if !sh.flat[i] && r.as_ref().is_some_and(|r| too_much_for_holes(sh.holes_after[i].as_deref(), want, r)) {
                return false;
            }
            if !ctx.relax_box && sh.unlikely(want, have, i) {
                ctx.box_blocked = true;
                return false;
            }
        }
        // with nothing left that adds material, a build that falls short of the part's box can't
        // become the part (a boss read as a cut: the part goes on past it)
        if let (Some(rf), Some(r)) = (rf.as_ref(), r.as_ref()) {
            if let (Some(rlo), Some(rhi), Some(lo), Some(hi)) = (rf.lo, rf.hi, r.lo, r.hi) {
                if sh.first_scale == sh.order.len() && !sh.add_after[i] && !sh.flat[i] && !sh.move_after[i] {
                    let tol = REL * (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0);
                    if (0..3).any(|k| lo[k] > rlo[k] + tol || hi[k] < rhi[k] - tol) {
                        return false;
                    }
                }
            }
        }
        return true;
    }
    if sh.cut_after[i] && ok(None, r) {
        // on the part's box at five sides and a little past it at the sixth: a cut after it trims
        // that side (a tab cut short at its end), so it goes on now rather than in the second pass
        // (which a search with many ways before it never reaches)
        // (a tab: four, as a flange after it may still reach the part's sixth side)
        let need = if sh.order[i].kind == "sheettab" { 4 } else { 5 };
        if sh.box_rf(rf.as_ref(), i, false).is_some() && box_sides_shared(rf.as_ref(), r.as_ref()) >= need && past_one_side(rf.as_ref(), r.as_ref(), 0.1) {
            return true;
        }
        ctx.box_blocked = true;
    }
    false
}

/// Whether a build lies past the part's box at one side only, by at most `most` of the part's size.
fn past_one_side(rf: Option<&Eval>, r: Option<&Eval>, most: f64) -> bool {
    let (Some(rf), Some(r)) = (rf, r) else { return false };
    let (Some(rlo), Some(rhi), Some(lo), Some(hi)) = (rf.lo, rf.hi, r.lo, r.hi) else { return false };
    let size = (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0);
    let tol = REL * size;
    let past: Vec<f64> = (0..3).flat_map(|k| [rlo[k] - lo[k], hi[k] - rhi[k]]).filter(|d| *d > tol).collect();
    past.len() == 1 && past[0] <= most * size
}

/// A partial build that can still become the part: it built, and lies inside the part's box.
fn ok(rf: Option<&Eval>, r: &Option<Eval>) -> bool {
    let Some(r) = r else { return false };
    if !r.errors.is_empty() || r.volume.is_none_or(|v| v == 0.0) {
        return false;
    }
    if let (Some(rf), Some(lo), Some(hi)) = (rf, r.lo, r.hi) {
        if let (Some(rlo), Some(rhi)) = (rf.lo, rf.hi) {
            let size = (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0);
            let tol = REL * size;
            if (0..3).any(|k| lo[k] < rlo[k] - tol || hi[k] > rhi[k] + tol) {
                return false;
            }
        }
    }
    true
}

/// How many of the six sides of a build's box lie on the part's (none for a build that failed).
/// The planes of a design's flat faces (unit normal, distance from the origin in mm), each once.
fn flat_planes(ev: &mut dyn Evaluator, d: &Value) -> Vec<([f64; 3], f64)> {
    let mut out: Vec<([f64; 3], f64)> = Vec::new();
    for x in fillets::body_faces(d, ev) {
        let Some(n) = x.get("plane_normal").and_then(Value::as_array) else { continue };
        let n: Vec<f64> = n.iter().filter_map(Value::as_f64).collect();
        let p: Vec<f64> = x.get("point").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
        if n.len() != 3 || p.len() != 3 {
            continue;
        }
        let n = [n[0], n[1], n[2]];
        let pl = (n, n[0] * p[0] + n[1] * p[1] + n[2] * p[2]);
        if !out.iter().any(|q| same_plane(q, &pl)) {
            out.push(pl);
        }
    }
    out
}

fn same_plane(a: &([f64; 3], f64), b: &([f64; 3], f64)) -> bool {
    a.0[0] * b.0[0] + a.0[1] * b.0[1] + a.0[2] * b.0[2] > 1.0 - 1e-6 && (a.1 - b.1).abs() < 1e-3
}

/// How many planes of a partial build's flat faces the part's own solid has no face in.
fn planes_missed(ctx: &mut Ctx, d: &Value) -> usize {
    let key = d.to_string();
    if let Some(&m) = ctx.missed.get(&key) {
        return m;
    }
    if ctx.ref_planes.is_none() {
        let r = ctx.reference.clone();
        ctx.ref_planes = Some(flat_planes(ctx.ev, &r));
    }
    let mine = flat_planes(ctx.ev, d);
    let theirs = ctx.ref_planes.as_ref().unwrap();
    let m = mine.iter().filter(|p| !theirs.iter().any(|q| same_plane(p, q))).count();
    ctx.missed.insert(key, m);
    m
}

/// Whether two faces lie on one surface: the same flat plane facing the same way, the same
/// cylinder or the same torus.
fn same_surface(a: &Value, b: &Value) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() < 1e-2;
    let at = |v: &Value| v3(v);
    if let (Some(n), Some(m)) = (a.get("plane_normal").filter(|v| v.is_array()), b.get("plane_normal").filter(|v| v.is_array())) {
        let (n, m) = (at(n), at(m));
        return dot(&n, &m) > 1.0 - 1e-6 && near(dot(&n, &at(&a["point"])), dot(&m, &at(&b["point"])));
    }
    // (the same line, whichever way its axis is written)
    let on_axis = |p: [f64; 3], q: [f64; 3], axis: [f64; 3]| {
        let d = [0, 1, 2].map(|k| q[k] - p[k]);
        let t = dot(&d, &axis);
        (0..3).all(|k| near(d[k], t * axis[k]))
    };
    for kind in ["cylinder", "torus"] {
        let (Some(x), Some(y)) = (a.get(kind).filter(|v| v.is_object()), b.get(kind).filter(|v| v.is_object())) else { continue };
        let (u, v) = (at(&x["axis"]), at(&y["axis"]));
        if dot(&u, &v).abs() < 1.0 - 1e-6 {
            return false;
        }
        let num = |c: &Value, k: &str| c[k].as_f64().unwrap_or(0.0);
        return if kind == "cylinder" {
            near(num(x, "radius"), num(y, "radius")) && on_axis(at(&x["origin"]), at(&y["origin"]), u)
        } else {
            let (c, d) = (at(&x["center"]), at(&y["center"]));
            (0..3).all(|k| near(c[k], d[k])) && near(num(x, "major"), num(y, "major")) && near(num(x, "minor"), num(y, "minor"))
        };
    }
    false
}

/// The area (mm2) of a partial build's flat, cylindrical and round faces on surfaces the part's own
/// solid doesn't have, then (negated) that of its faces on surfaces it does: the less, the likelier
/// the part was made that way (a later feature trims faces, and seldom makes one on a new surface
/// where the part has none). Most for a build with no faces.
fn surfaces_off(ctx: &mut Ctx, d: &Value) -> (i64, i64) {
    if ctx.ref_faces.is_none() {
        let r = ctx.reference.clone();
        ctx.ref_faces = Some(fillets::body_faces(&r, ctx.ev));
    }
    let mine = fillets::body_faces(d, ctx.ev);
    if mine.is_empty() {
        return (i64::MAX, 0);
    }
    let theirs = ctx.ref_faces.as_deref().unwrap_or(&[]);
    let (mut off, mut on) = (0.0, 0.0);
    for f in &mine {
        let area = f["area"].as_f64().unwrap_or(0.0);
        if theirs.iter().any(|g| same_surface(f, g)) { on += area } else { off += area }
    }
    (off.round() as i64, -(on.round() as i64))
}

/// A chamfer's edge sets, checked against the chamfers' own faces in the part's solid. Edges that
/// fit this chamfer's faces are added to each set that has room, and an edge that fits a later
/// chamfer's faces (and none of this one's) may be taken out: SolidWorks can keep naming an edge
/// that was since given to another chamfer. Those that could have made more of this one's faces go
/// first, then those with fewer of a later one's edges, then those with more edges, then those
/// with fewer edges that made no face (a face may be gone since).
fn by_own_faces(ctx: &mut Ctx, d: &Value, f: &Feature, cands: &mut Vec<fillets::Solution>) {
    let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
    let later: Vec<Feature> = ctx.feats[at + 1..].iter().filter(|x| x.kind == "chamfer" && !x.own_faces.is_empty()).cloned().collect();
    if f.own_faces.is_empty() && later.is_empty() {
        return;
    }
    let backs = |f: &Feature| {
        let d1 = f.radius_mm.unwrap_or(0.0);
        [d1, f.chamfer_mm2.unwrap_or_else(|| f.chamfer_deg.map_or(d1, |a| d1 * a.to_radians().tan()))]
    };
    let listed = ctx.ev.edges(d).and_then(|a| a.as_array().cloned()).unwrap_or_default();
    let edges: IndexMap<String, (Value, [f64; 3], [f64; 3])> = listed.iter()
        .filter_map(|e| Some((e["name"].as_str()?.to_string(), (e["mid"].clone(), v3(&e["start"]), v3(&e["end"])))))
        .collect();
    let fits = |g: &Feature, name: &str| edges.get(name).is_some_and(|e| g.own_faces.iter().any(|face| made_by(face, &(e.1, e.2), backs(g))));
    let own: Vec<&String> = edges.keys().filter(|n| fits(f, n)).collect();
    let claimed: HashSet<&String> = edges.keys().filter(|n| !own.contains(n) && later.iter().any(|g| fits(g, n))).collect();
    let names = |s: &fillets::Solution| s.0.iter().map(|e| e.1.clone()).collect::<std::collections::BTreeSet<String>>();
    let count = f.edges.len();
    let mut more: Vec<fillets::Solution> = Vec::new();
    let alone: (Vec<(Value, String)>, Vec<Amap>) = (vec![], vec![]);
    for c in cands.iter().chain(std::iter::once(&alone)) {
        let mut set: Vec<(Value, String)> = c.0.iter().filter(|e| !claimed.contains(&e.1)).cloned().collect();
        for n in &own {
            if !set.iter().any(|e| &e.1 == *n) {
                set.push((edges[*n].0.clone(), (*n).clone()));
            }
        }
        let s = (set, c.1.clone());
        let n = names(&s).len();
        if n > 0 && n <= count && !cands.iter().chain(&more).any(|o| names(o) == names(&s)) {
            more.push(s);
        }
    }
    // a face of this chamfer that no edge here could have made it on: none at all means an earlier
    // step left the edges gone (not held to in the last pass, which ranks steps by surfaces)
    // (a face a later step trimmed may reach no setback from its edge: looked for loosely here)
    let near = |e: &(Value, [f64; 3], [f64; 3])| f.own_faces.iter().any(|face| near_edge(face, &(e.1, e.2), 3.0 * backs(f)[0].max(backs(f)[1])));
    if !f.own_faces.is_empty() && !edges.values().any(near) && !ctx.by_surfaces {
        cands.clear();
        return;
    }
    cands.extend(more);
    cands.sort_by_cached_key(|s| {
        let set = names(s);
        let lines: Vec<_> = set.iter().filter_map(|n| edges.get(n)).map(|e| (e.1, e.2)).collect();
        let back = backs(f);
        let lost = f.own_faces.iter().filter(|face| !lines.iter().any(|l| made_by(face, l, back))).count();
        let taken = set.iter().filter(|n| claimed.contains(n)).count();
        let idle = set.iter().filter(|n| !own.contains(n)).count();
        (lost, taken, std::cmp::Reverse(set.len().min(count)), idle)
    }); // stable
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: {}: {} own faces, edges that fit them {own:?}, later chamfers' {claimed:?}; first sets {:?}", f.name, f.own_faces.len(),
            cands.iter().take(3).map(|c| c.0.iter().map(|e| &e.1).collect::<Vec<_>>()).collect::<Vec<_>>());
    }
}

/// Whether a built face lies in the plane of one of the part's faces.
fn on_plane(built: &Value, face: &crate::features::OwnFace) -> bool {
    built["plane_normal"].is_array() && {
        let n = v3(&built["plane_normal"]);
        dot(&n, &face.1).abs() > 1.0 - 1e-6 && dot(&[0, 1, 2].map(|i| v3(&built["point"])[i] - face.0[i]), &face.1).abs() < 1e-2
    }
}

/// Whether chamfering the straight edge from `ends.0` to `ends.1`, set back by `back`, could have
/// left this flat face: the edge runs along the face's plane, just off it, and no corner of the
/// face is further from the edge than the setback, with one that far.
fn made_by(face: &crate::features::OwnFace, ends: &([f64; 3], [f64; 3]), back: [f64; 2]) -> bool {
    near_edge(face, ends, back[0].max(back[1])) && back.iter().any(|d| (furthest(face, ends) - d).abs() < 0.01)
}

/// How far the furthest corner of a face is from the line of an edge.
fn furthest(face: &crate::features::OwnFace, ends: &([f64; 3], [f64; 3])) -> f64 {
    let sub = |a: &[f64; 3], b: &[f64; 3]| [0, 1, 2].map(|i| a[i] - b[i]);
    let along = sub(&ends.1, &ends.0);
    let u = along.map(|x| x / dot(&along, &along).sqrt());
    face.2.iter().map(|c| {
        let r = sub(c, &ends.0);
        (dot(&r, &r) - dot(&r, &u).powi(2)).max(0.0).sqrt()
    }).fold(0.0, f64::max)
}

/// Whether a straight edge runs along a face's plane, just off it, with all the face's corners
/// within `reach` of it and some of the face beside it.
fn near_edge(face: &crate::features::OwnFace, ends: &([f64; 3], [f64; 3]), reach: f64) -> bool {
    const TOL: f64 = 0.01;
    let (p, n, corners) = face;
    let sub = |a: &[f64; 3], b: &[f64; 3]| [0, 1, 2].map(|i| a[i] - b[i]);
    let (a, b) = ends;
    let along = sub(b, a);
    let len = dot(&along, &along).sqrt();
    if len < 1e-6 || corners.is_empty() {
        return false;
    }
    let u = along.map(|x| x / len);
    let off = dot(&sub(a, p), n).abs();
    if dot(&u, n).abs() > 1e-5 || off < TOL || off > reach - TOL {
        return false;
    }
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for c in corners {
        let t = dot(&sub(c, a), &u);
        (lo, hi) = (lo.min(t), hi.max(t));
    }
    furthest(face, ends) < reach + TOL && hi > TOL && lo < len - TOL
}

/// The names of the edges whose chamfer lies on the part's surfaces only the other way round
/// (SolidCraft takes one direction for a whole feature, SolidWorks' goes with each edge's own
/// faces): each edge chamfered alone both ways. None where one way does for all of them.
fn mixed_flips(ctx: &mut Ctx, choices: &Choices, picks: &Picks, f: &Feature, edges: &[(Value, String)], amaps: &Rc<Vec<Amap>>) -> Option<Value> {
    let ways = ways_for(f, 1e-6);
    if f.kind != "chamfer" || !ways.iter().any(|w| w.0) {
        return None;
    }
    let angled = ways[0].1;
    let mut seen: Vec<&str> = Vec::new();
    let mut other: Vec<&str> = Vec::new();
    for e in edges {
        if seen.contains(&e.1.as_str()) {
            continue;
        }
        seen.push(&e.1);
        if seen.len() > 24 || ctx.late() {
            return None;
        }
        let [kept, turned] = [false, true].map(|flip| {
            let mut p = picks
                .with(&f.name, edges_value(std::slice::from_ref(e)))
                .with(&format!("flip:{}", f.name), json!(flip))
                .with(&format!("nochain:{}", f.name), json!(true));
            if angled {
                p = p.with(&format!("angled:{}", f.name), json!(true));
            }
            p.known = Some(amaps.clone());
            let (d, r) = ctx.prefix(choices, &p, &f.name);
            r.filter(|r| r.errors.is_empty()).map(|_| surfaces_off(ctx, &d))
        });
        if turned.is_some_and(|t| kept.is_none_or(|k| t < k)) {
            other.push(&e.1);
        }
    }
    if std::env::var_os("SW2SC_TRACE").is_some() {
        eprintln!("trace: {}: {} of {} edges the other way round", f.name, other.len(), seen.len());
    }
    (!other.is_empty() && other.len() < seen.len()).then(|| json!(other))
}

/// How many of a sketch's circles and arcs, on `plane`, lie about the axis of a cylinder of the same
/// radius among `faces`.
fn on_rounds(sk: &Sketch, plane: &crate::features::Frame, faces: &[Value]) -> usize {
    let ([x, y, n], t) = *plane;
    let circles = sk.circles.iter().enumerate().filter(|(i, _)| !sk.construction_circles.contains(i))
        .filter_map(|(_, &(c, r))| Some((*sk.points.get(&c)?, r)));
    let arcs = sk.arcs.iter().enumerate().filter(|(i, _)| !sk.construction_arcs.contains(i) && !sk.arc_construction.contains(i))
        .filter_map(|(_, &(a, _, c))| {
            let (p, q) = (sk.points.get(&a)?, *sk.points.get(&c)?);
            Some((q, (p.0 - q.0).hypot(p.1 - q.1)))
        });
    circles.chain(arcs).filter(|&(c, r)| {
        let centre = [0, 1, 2].map(|i| (t[i] + c.0 * x[i] + c.1 * y[i]) * 1000.0);
        faces.iter().any(|f| {
            let cyl = &f["cylinder"];
            if !cyl.is_object() || (cyl["radius"].as_f64().unwrap_or(0.0) - r * 1000.0).abs() > 0.01 {
                return false;
            }
            let (axis, o) = (v3(&cyl["axis"]), v3(&cyl["origin"]));
            let d = [0, 1, 2].map(|i| centre[i] - o[i]);
            let along = dot(&d, &axis);
            dot(&axis, &n).abs() > 1.0 - 1e-6 && (dot(&d, &d) - along * along).max(0.0).sqrt() < 0.01
        })
    }).count()
}

/// How many of the ways of a step are gone on from when they are ranked by the part's surfaces.
const BY_SURFACES_WAYS: usize = 3;

/// How much longer (mm) the edges of a partial build are that aren't on edges of the part's own
/// solid than those that are: the less, the more of it the part still has.
fn edges_off(ctx: &mut Ctx, d: &Value) -> i64 {
    load_ref_edges(ctx);
    let mine = ctx.ev.edges(d).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    if mine.is_empty() {
        return i64::MAX;
    }
    let edges = ctx.ref_edges.as_deref().unwrap_or(&[]);
    let sum: f64 = mine
        .iter()
        .map(|e| {
            let len = e["length"].as_f64().unwrap_or(0.0);
            len - 2.0 * on_edges(&(v3(&e["start"]), v3(&e["end"]), v3(&e["mid"])), len, edges)
        })
        .sum();
    sum.round() as i64
}

/// One way of a boss or cut: its thin side, its open chain's side, the arcs the long way round, the
/// face it goes up to, its operation, its direction, its span, its start and the loops left out.
type Attempt = (Option<&'static str>, Option<f64>, Option<Vec<usize>>, Option<Value>, Option<&'static str>, &'static str, Option<f64>, Option<f64>, Option<Vec<String>>);

/// The ways of a cut with nothing chosen but its direction and, at most the sheet's thickness `t`
/// off its plane, its start: put first, those whose build leaves more edges the part has
/// (`edges_off`) before the others, in the order given where they leave as much. The order given
/// stays where none leaves more than the build before it, up to `prev`, has: a window whose corners
/// are rounded and whose sides get tabs later has none of its edges yet, and cut through one wall
/// looks better than through both.
fn by_edges(ctx: &mut Ctx, f: &Feature, prev: &str, choices: &Choices, picks: &Picks, attempts: &mut Vec<Attempt>, t: f64) {
    let Some((_, _, long0, ..)) = attempts.first().cloned() else { return };
    let plain = |a: &Attempt| a.2 == long0 && a.3.is_none() && a.4.is_none() && a.6.is_none() && a.7.is_none_or(|s| s.abs() < t + 0.01) && a.8.is_none();
    let given = attempts.clone();
    let (d0, _) = ctx.prefix(choices, picks, prev);
    let before = edges_off(ctx, &d0);
    let (tried, rest): (Vec<Attempt>, Vec<Attempt>) = attempts.drain(..).partition(plain);
    // a depth the file keeps though the cut goes through all (its end changed since): the ways
    // through all too, where one leaves more of the part's edges than every one that deep
    // (and one through all only because the file shows no depth for it: ended where the part has
    // edges along its sketch's lines, the four heights with most of them, from its plane and from
    // the sheet's other side, as a cut from the plane alone can leave the sheet itself whole)
    let through: Vec<Attempt> = if f.through_all {
        let mut levels = levels_along(ctx, f).0;
        levels.retain(|l| l.0.abs() > t + 0.01 && l.1 > 5.0);
        levels.sort_by(|a, b| b.1.total_cmp(&a.1));
        let way = |h: f64| if h > 0.0 { "positive" } else { "negative" };
        let deep = |h: f64, from: f64| Some(((h - from).abs() * 1e6).round() / 1e6);
        levels
            .iter()
            .take(4)
            .flat_map(|l| {
                let back = -l.0.signum() * t;
                [(None, 0.0), (Some(back), back)].map(|(start, from)| (given[0].0, given[0].1, long0.clone(), None, None, way(l.0), deep(l.0, from), start, None))
            })
            .collect()
    } else { tried.iter().filter(|a| a.7.is_none()).map(|a| (a.0, a.1, a.2.clone(), Some(json!("all")), a.4, a.5, a.6, a.7, None)).collect() };
    let mut ranked: Vec<(i64, Attempt)> = Vec::new();
    let mut deep = i64::MAX;
    for a in tried.into_iter().chain(through) {
        let mut c2 = choices.clone();
        c2.insert(f.name.clone(), json!([a.5, Value::Null]));
        let mut p = picks.clone();
        if let Some(all) = &a.3 {
            p = p.with(&format!("to:{}", f.name), all.clone());
        }
        if let Some(sp) = a.6 {
            p = p.with(&format!("span:{}", f.name), json!(sp));
        }
        if let Some(st) = a.7 {
            p = p.with(&format!("start:{}", f.name), json!(st));
        }
        let (mut d, mut r) = ctx.prefix(&c2, &p, &f.name);
        if let Some(p3) = on_solid(ctx, f, &p, &r) {
            (d, r) = ctx.prefix(&c2, &p3, &f.name);
        }
        let off = if r.is_some_and(|e| e.errors.is_empty()) { edges_off(ctx, &d) } else { i64::MAX };
        if std::env::var_os("SW2SC_TRACE").is_some() && off < i64::MAX {
            eprintln!("trace: {}: {} from {:?}{}: {off} mm of edges off the part", f.name, a.5, a.7, a.6.map_or(if a.3.is_some() { " through all".to_string() } else { String::new() }, |s| format!(" {s} deep")));
        }
        if a.3.is_none() && a.6.is_none() {
            deep = deep.min(off);
        } else if off >= deep.saturating_sub(5) {
            continue;
        }
        ranked.push((off, a));
    }
    ranked.sort_by_key(|x| x.0); // stable
    if ranked.first().is_none_or(|x| x.0 >= before) {
        *attempts = given;
        return;
    }
    attempts.extend(ranked.into_iter().map(|x| x.1).chain(rest));
}

/// How much of an edge (start, end, middle; mm) lies on edges of the part: of a straight one what
/// straight ones there cover, of another all of it where one has the same middle.
fn on_edges(e: &([f64; 3], [f64; 3], [f64; 3]), length: f64, edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> f64 {
    let straight = |e: &([f64; 3], [f64; 3], [f64; 3])| (dist(&e.0, &e.2) + dist(&e.2, &e.1) - dist(&e.0, &e.1)).abs() < 1e-3 && dist(&e.0, &e.1) > 1e-6;
    if !straight(e) {
        return if edges.iter().any(|r| dist(&r.2, &e.2) < 0.05) { length } else { 0.0 };
    }
    let len = dist(&e.0, &e.1);
    let d = [0, 1, 2].map(|i| (e.1[i] - e.0[i]) / len);
    let along = |p: &[f64; 3]| {
        let s = dot(&[0, 1, 2].map(|i| p[i] - e.0[i]), &d);
        (dist(p, &[0, 1, 2].map(|i| e.0[i] + s * d[i])) < 0.05).then_some(s)
    };
    let covered: f64 = edges
        .iter()
        .filter(|r| straight(r))
        .filter_map(|r| Some((along(&r.0)?, along(&r.1)?)))
        .map(|(p, q)| (p.max(q).min(len) - p.min(q).max(0.0)).max(0.0))
        .sum();
    covered.min(len)
}

/// How far a partial build reaches past the part's box, over its six sides together (hundredths
/// of a mm, so that rounding doesn't order two builds).
fn reach_past(rf: Option<&Eval>, r: Option<&Eval>) -> i64 {
    let (Some((rlo, rhi)), Some((lo, hi))) = (rf.and_then(|e| Some((e.lo?, e.hi?))), r.and_then(|e| Some((e.lo?, e.hi?)))) else { return i64::MAX };
    let past: f64 = (0..3).map(|k| (rlo[k] - lo[k]).max(0.0) + (hi[k] - rhi[k]).max(0.0)).sum();
    (past * 100.0).round() as i64
}

/// Whether a linear pattern's row, either way it goes, is longer than the body is along it.
fn row_outgrows(p: &Value, body: Option<&Eval>) -> bool {
    let Some((lo, hi)) = body.and_then(|e| e.lo.zip(e.hi)) else { return false };
    ["1", "2"].iter().any(|n| {
        let num = |k: &str| p[format!("{k}{n}")].as_str().and_then(|v| v.parse::<f64>().ok());
        let (Some(count), Some(spacing)) = (num("count"), num("spacing")) else { return false };
        let along = |k: usize| p[format!("dir{n}")][k].as_f64().unwrap_or(0.0).abs() * (hi[k] - lo[k]);
        (count - 1.0) * spacing.abs() > (0..3).map(along).sum::<f64>() * (1.0 + REL)
    })
}

fn box_sides_shared(rf: Option<&Eval>, r: Option<&Eval>) -> usize {
    let (Some(rf), Some(r)) = (rf, r) else { return 0 };
    let (Some(rlo), Some(rhi), Some(lo), Some(hi)) = (rf.lo, rf.hi, r.lo, r.hi) else { return 0 };
    if !r.errors.is_empty() {
        return 0;
    }
    let tol = REL * (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0);
    (0..3).map(|k| usize::from((lo[k] - rlo[k]).abs() <= tol) + usize::from((hi[k] - rhi[k]).abs() <= tol)).sum()
}

/// The ways a draft or a move face can have been made, most faces first, found by where its
/// faces end up (see the Python `verify.face_moves`): a draft as [face points, a point of its
/// neutral plane, its pull], a move face as [face points, +1 out / -1 in].
pub fn face_moves(f: &Feature, faces: &[Value], lo: Option<[f64; 3]>, hi: Option<[f64; 3]>) -> Vec<Value> {
    let v3 = |v: &Value| -> [f64; 3] { [0, 1, 2].map(|k| v[k].as_f64().unwrap_or(0.0)) };
    let dot = |a: &[f64; 3], b: &[f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let near = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|k| (a[k] - b[k]).abs()).fold(0.0, f64::max) < 1e-5;
    let size = match (lo, hi) {
        (Some(l), Some(h)) => (0..3).map(|k| h[k] - l[k]).fold(1.0, f64::max),
        _ => 1000.0,
    };
    let tol = 1e-6 * size + 1e-4;
    let fin = &f.final_planes;
    let faces: Vec<([f64; 3], [f64; 3])> = faces.iter().map(|x| (v3(&x["plane_normal"]), v3(&x["point"]))).collect();
    if f.kind == "draft" {
        let t = f.draft_deg.unwrap_or(0.0).to_radians();
        // (axis, sign, level as round(level, 4)) -> points, in the order first found
        let mut groups: Vec<((usize, i64, i64), f64, Vec<[f64; 3]>)> = Vec::new();
        for (m, q) in &faces {
            for ax in 0..3 {
                if m[ax].abs() > 1e-6 {
                    continue;
                }
                for s in [1i64, -1] {
                    let mut e = [0.0; 3];
                    e[ax] = s as f64;
                    let n = [0, 1, 2].map(|k| m[k] * t.cos() + e[k] * t.sin());
                    for (nn, r) in fin {
                        if !near(nn, &n) {
                            continue;
                        }
                        let h = dot(&n, &[r[0] - q[0], r[1] - q[1], r[2] - q[2]]) / t.sin();
                        let level = q[ax] + s as f64 * h;
                        if let (Some(l), Some(hh)) = (lo, hi) {
                            if !(l[ax] - tol <= level && level <= hh[ax] + tol) {
                                continue;
                            }
                        }
                        let key = (ax, s, (crate::features::py_round(level, 4) * 1e4).round() as i64);
                        let gi = match groups.iter().position(|g| g.0 == key) {
                            Some(gi) => gi,
                            None => {
                                groups.push((key, crate::features::py_round(level, 4), Vec::new()));
                                groups.len() - 1
                            }
                        };
                        if !groups[gi].2.iter().any(|p| near(p, q)) {
                            groups[gi].2.push(*q);
                        }
                    }
                }
            }
        }
        // most faces first; ties in key order (as the Python's sorted dict items)
        groups.sort_by(|a, b| b.2.len().cmp(&a.2.len()).then(a.0.cmp(&b.0)));
        return groups
            .into_iter()
            .map(|((ax, s, _), level, pts)| {
                let mut o = [0.0; 3];
                o[ax] = level;
                let mut pull = [0.0; 3];
                pull[ax] = s as f64;
                json!([pts, o, pull])
            })
            .collect();
    }
    let d = f.move_mm.unwrap_or(0.0);
    let (mut strict, mut loose): (Vec<Vec<[f64; 3]>>, Vec<Vec<[f64; 3]>>) = (vec![vec![], vec![]], vec![vec![], vec![]]);
    for (m, q) in &faces {
        let here = dot(m, q);
        let stays = fin.iter().any(|(nn, r)| near(nn, m) && (dot(nn, r) - here).abs() < tol);
        for (si, sgn) in [1.0, -1.0].into_iter().enumerate() {
            if fin.iter().any(|(nn, r)| near(nn, m) && (dot(nn, r) - here - sgn * d).abs() < tol) {
                loose[si].push(*q);
                if !stays {
                    strict[si].push(*q);
                }
            }
        }
    }
    let mut out: Vec<(Vec<[f64; 3]>, f64, bool)> = Vec::new();
    for (si, sgn) in [1.0, -1.0].into_iter().enumerate() {
        for (pts, st) in [(&strict[si], true), (&loose[si], false)] {
            if !pts.is_empty() && !out.iter().any(|o| &o.0 == pts && o.1 == sgn) {
                out.push((pts.clone(), sgn, st));
            }
        }
    }
    out.sort_by(|a, b| (!a.2).cmp(&!b.2).then(b.0.len().cmp(&a.0.len())));
    out.into_iter().map(|(pts, sgn, _)| json!([pts, sgn as i64])).collect()
}

/// Try a pick for step i: build up to the feature, and go on with it when it is a new solid that
/// can still become the part. Returns true to stop.
#[allow(clippy::too_many_arguments)]
fn try_pick(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, p2: Picks, seen: &mut Vec<GeoKey>, reach: bool, sink: &mut Sink) -> bool {
    let f = &sh.order[i];
    let (_d, r) = ctx.prefix(choices, &p2, &f.name.clone());
    go_on(ctx, sh, i, choices, p2, r, seen, reach, sink)
}

/// A cut SolidCraft refused on sheet metal only as sheet metal (across a bend, leaving walls not
/// square to the sheet), a pattern of such cuts, or a fillet (one that rounds an inside corner,
/// adding material): the same
/// way on a solid copy of the body, as SolidWorks cuts the folded part (`solid:` in the design),
/// to try once every way on the sheet has been.
fn on_solid(ctx: &mut Ctx, f: &Feature, p: &Picks, r: &Option<Eval>) -> Option<Picks> {
    let key = format!("solid:{}", f.name);
    if !["cut", "fillet", "pattern"].contains(&f.kind.as_str()) || p.get(&key).is_some_and(|v| !v.is_null()) {
        return None;
    }
    let b = r.as_ref()?.errors.iter().find_map(|m| refused_on_sheet(m))?;
    if !ctx.solid {
        ctx.solid_wanted = true;
        return None;
    }
    Some(p.with(&key, json!(b)))
}

/// The features a mirror's or pattern's record says it copies, where all of them are built.
fn sources(f: &Feature, built: &[Feature]) -> Option<Vec<String>> {
    (!f.sources.is_empty() && f.sources.iter().all(|s| built.iter().any(|x| x.name == *s))).then(|| f.sources.clone())
}

/// The features and, for each mirror or pattern among them, what it copies, all the way down, in
/// the tree's order: repeating a pattern repeats its original with its copies.
fn with_originals(sources: &[String], built: &[Feature]) -> Vec<String> {
    let mut names: HashSet<&String> = sources.iter().collect();
    for g in built.iter().rev() {
        if (g.kind == "mirror" || g.kind == "pattern") && names.contains(&g.name) {
            names.extend(g.sources.iter());
        }
    }
    built.iter().filter(|g| names.contains(&g.name)).map(|g| g.name.clone()).collect()
}

/// The pattern as its record places it: the direction of each row, or the axis (the way round it
/// is not read, so both, and the angle as the step or as the whole).
fn recorded_patterns(f: &Feature) -> Vec<Value> {
    let pt = &f.pattern;
    let num = |k: &str| pt.get(k).and_then(Value::as_f64);
    let vec = |k: &str, sign: f64, nd: usize| pt.get(k).filter(|v| v.is_array()).map(|v| v3(v).map(|c| round(sign * c, nd) + 0.0));
    let n = num("count1").unwrap_or(0.0).trunc() as i64;
    let mut out = Vec::new();
    if pt.get("kind").and_then(Value::as_str) == Some("linear") {
        let (Some(dir1), Some(spacing1)) = (vec("dir1", 1.0, 12), num("spacing1")) else { return out };
        let mut p = json!({"type": "rectangular", "dir1": dir1, "count1": n.to_string(), "spacing1": repr(spacing1)});
        let n2 = num("count2").unwrap_or(1.0).max(1.0);
        if n2 > 1.0 {
            let (Some(dir2), Some(spacing2)) = (vec("dir2", 1.0, 12), num("spacing2")) else { return out };
            p["dir2"] = json!(dir2);
            p["count2"] = json!((n2.trunc() as i64).to_string());
            p["spacing2"] = json!(repr(spacing2));
        }
        let skip: Vec<Value> = skipped(f).into_iter().filter(|(i, j)| *i < n && (*j as f64) < n2).map(|(i, j)| json!([[0, i, j]])).collect();
        if !skip.is_empty() {
            p["skip"] = json!(skip);
        }
        out.push(p);
        return out;
    }
    let (Some(origin), Some(step)) = (vec("origin", 1.0, 9), num("angle")) else { return out };
    let whole = step * (n - 1) as f64;
    for tot in if n > 1 && whole < 360.0 { vec![whole, step] } else { vec![step] } {
        for sign in [1.0, -1.0] {
            let Some(axis) = vec("axis", sign, 12) else { return vec![] };
            out.push(json!({"type": "circular", "origin": origin, "axis": axis, "count": n.to_string(), "angle": format!("{} deg", g(tot))}));
        }
    }
    let skip: Vec<Value> = skipped(f).into_iter().filter(|(i, _)| *i < n).map(|(i, _)| json!([[0, i, 0]])).collect();
    if !skip.is_empty() {
        let mut with = out.clone();
        with.iter_mut().for_each(|p| p["skip"] = json!(skip));
        with.extend(out);
        out = with;
    }
    out
}

/// Directions of a common sketch frame for the explicitly recorded sources.
/// Conflicting or missing profiles leave the ordinary axis search unchanged.
fn source_pattern_axes(f: &Feature, feats: &[Feature], built: &[Feature], planes: &HashMap<String, usize>) -> Vec<[f64; 3]> {
    if f.path.is_some() || sources(f, built).is_none() { return vec![]; }
    let mut frame: Option<[[f64; 3]; 2]> = None;
    for name in &f.sources {
        let Some(source) = feats.iter().find(|g| g.name == *name) else { return vec![]; };
        let Some(profile) = source.profile.as_ref().and_then(|n| feats.iter().find(|g| g.name == *n)) else { return vec![]; };
        let Some(sk) = profile.sketch.as_ref() else { return vec![]; };
        let Some((plane, _)) = sk.planes.get(planes.get(&profile.name).copied().unwrap_or(0)) else { return vec![]; };
        let axes = [plane.0[0], plane.0[1]];
        if axes.iter().flatten().any(|v| !v.is_finite()) || axes.iter().any(|v| (dot(v, v) - 1.0).abs() > 1e-9)
            || dot(&axes[0], &axes[1]).abs() > 1e-9 { return vec![]; }
        if frame.is_some_and(|old| (0..2).any(|k| (dot(&old[k], &axes[k]).abs() - 1.0).abs() > 1e-9)) { return vec![]; }
        frame = Some(axes);
    }
    frame.map(|[x, y]| vec![x, x.map(|v| -v), y, y.map(|v| -v)]).unwrap_or_default()
}

fn same_pattern_axis(a: &[f64; 3], b: &[f64; 3]) -> bool {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>() < 1e-18
}

#[cfg(test)]
mod source_pattern_axes_tests {
    use super::{source_pattern_axes, Feature, HashMap, Sketch};

    fn source(name: &str, axes: [[f64; 3]; 3]) -> (Feature, Feature) {
        let mut sketch = Sketch::new(&format!("{name}Sketch"), 0);
        sketch.add_plane(&(axes, [0.0; 3]), "synthetic", false);
        let mut profile = Feature::new("sketch", &sketch.name, 0, "");
        profile.sketch = Some(sketch);
        let mut cut = Feature::new("cut", name, 1, "");
        cut.profile = Some(profile.name.clone());
        (profile, cut)
    }

    #[test]
    fn recorded_sources_must_share_a_valid_frame() {
        let rotated = [[0.6, 0.8, 0.0], [-0.8, 0.6, 0.0], [0.0, 0.0, 1.0]];
        let (sk, cut) = source("Cut", rotated);
        let mut pattern = Feature::new("pattern", "Repeat", 2, "");
        pattern.sources = vec![cut.name.clone()];
        let planes = HashMap::new();
        let feats = vec![sk.clone(), cut.clone()];
        assert_eq!(source_pattern_axes(&pattern, &feats, &[cut.clone()], &planes),
                   vec![rotated[0], [-0.6, -0.8, 0.0], rotated[1], [0.8, -0.6, -0.0]]);
        pattern.path = Some("Path".into());
        assert!(source_pattern_axes(&pattern, &feats, &[cut.clone()], &planes).is_empty());
        pattern.path = None;
        let (other_sk, other) = source("Other", [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        pattern.sources.push(other.name.clone());
        let all = vec![sk, cut.clone(), other_sk, other.clone()];
        assert!(source_pattern_axes(&pattern, &all, &[cut.clone(), other], &planes).is_empty());
        pattern.sources = vec!["Missing".into()];
        assert!(source_pattern_axes(&pattern, &all, &[cut], &planes).is_empty());
    }
}

/// Candidate feature sets or the whole body to mirror. A body-mirror record
/// identifies the body as the source, so try that interpretation first.
fn mirror_targets(f: &Feature, built: &[Feature]) -> Vec<Value> {
    let solid: Vec<&Feature> = built.iter().filter(|x| ["boss", "cut", "hole", "fillet", "chamfer"].contains(&x.kind.as_str())).collect();
    let last_boss = solid.iter().enumerate().filter(|(_, x)| x.kind == "boss").map(|(k, _)| k).max().unwrap_or(0);
    let names = |s: &[&Feature]| s.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
    let sets = [names(&solid[(last_boss + 1).min(solid.len())..]), names(&solid[1.min(solid.len())..]), names(&solid[solid.len().saturating_sub(1)..])];
    let mut whats: Vec<Value> = Vec::new();
    for (k, s) in sets.iter().enumerate() {
        if !s.is_empty() && !sets[..k].contains(s) { whats.push(json!(s)); }
    }
    whats.push(json!("body"));
    if let Some(s) = sources(f, built) {
        // (first with what a mirror or pattern among them copies, as for patterns: a part was seen
        // whose mirrored pattern has its original mirrored too, though only the pattern is named)
        let all = with_originals(&s, built);
        whats.retain(|w| *w != json!(s) && *w != json!(all));
        whats.insert(0, json!(s));
        if all != s {
            whats.insert(0, json!(all));
        }
    }
    if f.cls == "moMirrorSolid_c" {
        if let Some(i) = whats.iter().position(|w| w == "body") {
            let body = whats.remove(i);
            whats.insert(0, body);
        }
    }
    whats
}

/// `p` with a solid copy of the sheet made for the tab `name`, unless there is one already.
fn on_solid_tab(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, p: &Picks, name: &str) -> Picks {
    let Some(prev) = i.checked_sub(1).map(|k| sh.order[k].name.clone()) else { return p.clone() };
    let (d, r) = ctx.prefix(choices, p, &prev);
    let solid = d["features"].as_array().into_iter().flatten().rev().find_map(|g| match g["type"].as_str() {
        Some("sheet_recognize") => Some(false),
        Some("box") if g["name"].as_str().is_some_and(|n| n.ends_with(" (solid)")) => Some(true),
        _ => None,
    });
    match r.and_then(|e| e.names.first().cloned()) {
        Some(body) if solid != Some(true) => p.with(&format!("solid:{name}"), json!(body)),
        _ => p.clone(),
    }
}

/// The tab of step `i` as a block as thick as the sheet on a solid copy of it, to either side of its
/// sketch: first the side that leaves fewer flat faces in planes the part has none in. In the
/// second pass only (see `Ctx::solid`).
fn tab_as_block(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, p0: &Picks, sink: &mut Sink) -> bool {
    if !ctx.solid {
        ctx.solid_wanted = true;
        return false;
    }
    let name = sh.order[i].name.clone();
    let base = on_solid_tab(ctx, sh, i, choices, p0, &name);
    let mut ways: Vec<(usize, Picks, Option<Eval>)> = Vec::new();
    for way in ["positive", "negative"] {
        let p1 = base.with(&format!("block:{name}"), json!(way));
        let (d, r) = ctx.prefix(choices, &p1, &name);
        if r.as_ref().is_some_and(|e| e.errors.is_empty()) {
            ways.push((planes_missed(ctx, &d), p1, r));
        }
    }
    ways.sort_by_key(|w| w.0); // stable
    let mut seen = Vec::new();
    ways.into_iter().any(|(_, p1, r)| go_on(ctx, sh, i, choices, p1, r, &mut seen, true, sink))
}

/// Whether the sheet is a solid copy where `name` comes, and SolidCraft refuses to make it sheet
/// metal again, or leaves some of it out when it does (a tab joined on over a bend, without a word).
fn not_sheet_again(ctx: &mut Ctx, choices: &Choices, picks: &Picks, name: &str) -> bool {
    let d = ctx.design(choices, picks, Some(name));
    let Some(at) = d["features"].as_array().and_then(|a| a.iter().rposition(|g| g["type"].as_str() == Some("sheet_recognize") && g["name"].as_str() == Some(&format!("{name} (sheet)")))) else { return false };
    let mut d = d;
    if let Some(a) = d["features"].as_array_mut() {
        a.truncate(at + 1);
    }
    let Some(after) = ctx.ev.evaluate(&d) else { return false };
    if after.failed.contains(&at) {
        return true;
    }
    if let Some(a) = d["features"].as_array_mut() {
        a.truncate(at);
    }
    let before = ctx.ev.evaluate(&d).and_then(|e| e.volume);
    matches!((before, after.volume), (Some(b), Some(a)) if b - a > 1e-5 * b.max(1.0))
}

/// The build up to a mirror or pattern: where its only refusals are tabs' copies that add nothing
/// (they lie inside the face already, which SolidWorks passes over), without those.
fn copies_that_add(ctx: &mut Ctx, choices: &Choices, p: Picks, name: &str) -> (Picks, Option<Eval>) {
    let (d, r) = ctx.prefix(choices, &p, name);
    let Some(e) = r.as_ref().filter(|e| !e.errors.is_empty() && e.errors.iter().all(|m| m.contains("the tab adds no material"))) else { return (p, r) };
    let idle: Vec<i64> = e.failed.iter().filter_map(|&k| d["features"][k]["id"].as_i64()).collect();
    let p = p.with(&format!("idle:{name}"), json!(idle));
    let r = ctx.prefix(choices, &p, name).1;
    (p, r)
}

/// The copies a pattern's record leaves out, as steps along its directions (none along the second
/// counted as 0).
fn skipped(f: &Feature) -> Vec<(i64, i64)> {
    let all = f.pattern.get("skip").and_then(Value::as_array).cloned().unwrap_or_default();
    all.iter().filter_map(|s| Some((s.get(0)?.as_i64()?, s.get(1)?.as_i64()?.max(0)))).filter(|(i, j)| i + j > 0).collect()
}

/// `try_pick` on a partial build already evaluated.
#[allow(clippy::too_many_arguments)]
fn go_on(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, p2: Picks, r: Option<Eval>, seen: &mut Vec<GeoKey>, reach: bool, sink: &mut Sink) -> bool {
    if !ok_at(ctx, sh, &r, i) {
        return false;
    }
    let r = r.unwrap();
    if reach && !sh.reachable(ctx.rf.as_ref(), &r, i) {
        return false;
    }
    let mut key = geometry_key(&r);
    if matches!(sh.order[i].kind.as_str(), "pattern" | "mirror") {
        key = key.of_copies();
    }
    if seen.contains(&key) {
        return false;
    }
    seen.push(key);
    step(ctx, sh, i + 1, choices, &p2, r.volume, sink)
}

/// What a search from step `i` on goes by, but for the solid built so far: the planes of the
/// sketches still to be used, and every choice made so far except how the cuts before it were made
/// (their direction, start and end, which show in that solid alone). None where a feature still to
/// come repeats another as it was made, or bends the sheet.
fn going_on_from(ctx: &Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks, vol: Option<f64>) -> Option<String> {
    let (done, left) = sh.order.split_at_checked(i).filter(|(done, left)| !done.is_empty() && !left.is_empty())?;
    if !left.iter().all(|f| ["boss", "cut", "hole", "fillet", "chamfer"].contains(&f.kind.as_str())) || ctx.feats.iter().any(|f| f.kind.starts_with("sheet")) {
        return None;
    }
    let cuts: HashSet<&str> = done.iter().filter(|f| f.kind == "cut").map(|f| f.name.as_str()).collect();
    let made = |k: &str| k.split_once(':').is_some_and(|(what, name)| ["start", "span", "to", "flipside", "draftout"].contains(&what) && cuts.contains(name));
    let mut parts: Vec<String> = ctx.planes.iter().filter(|(n, _)| left.iter().any(|f| f.profile.as_ref() == Some(*n))).map(|(n, k)| format!("on {n}={k}")).collect();
    parts.extend(choices.iter().filter(|(k, _)| !cuts.contains(k.as_str())).map(|(k, v)| format!("way {k}={v}")));
    parts.extend(picks.v.iter().filter(|(k, _)| !made(k)).map(|(k, v)| format!("pick {k}={v}")));
    for m in picks.known.iter().flat_map(|k| k.iter()) {
        let mut faces: Vec<String> = m.iter().map(|(r, f)| format!("{r:?}={f:?}")).collect();
        faces.sort();
        parts.push(format!("faces {}", faces.join(",")));
    }
    parts.sort();
    Some(format!("{i} {:?} {} {}", (ctx.constraints, ctx.dimensions_only, ctx.relax_box, ctx.solid), k6(vol), parts.join("|")))
}

/// A design's solid as the steps after it see it: each edge of its body, by name and place, its
/// sketches' curves, its features and parameters. How a cut was made is left out, as in `going_on_from`, and so
/// is the plane of a sketch that only cuts use.
fn solid_key(d: &Value, edges: &Value) -> String {
    fn put(v: &Value, out: &mut String) {
        match v {
            Value::Number(n) if n.is_f64() => out.push_str(&k6(n.as_f64()).to_string()),
            Value::Array(a) => a.iter().for_each(|x| { put(x, out); out.push(','); }),
            Value::Object(o) => o.iter().for_each(|(k, x)| { out.push_str(k); out.push(':'); put(x, out); out.push(','); }),
            _ => out.push_str(&v.to_string()),
        }
    }
    let mut out = String::new();
    put(edges, &mut out);
    put(&d["params"], &mut out);
    let feats = d["features"].as_array().map_or(&[][..], |a| a.as_slice());
    let cut = |f: &Value| f["type"] == "extrude" && f["operation"] == "cut";
    for f in feats {
        let part = if f["type"] == "sketch" {
            let mut users = feats.iter().filter(|g| g["sketch"] == f["id"]).peekable();
            let plane = if users.peek().is_some() && users.all(cut) { &Value::Null } else { &f["plane"] };
            json!([f["id"], f["name"], plane, f["sketch"]["points"], f["sketch"]["curves"]])
        } else if cut(f) {
            json!([f["id"], f["name"], f["sketch"]])
        } else {
            f.clone()
        };
        out.push('|');
        put(&part, &mut out);
    }
    out
}

/// A step of the search, once for each solid built so far: different ways to make its cuts often
/// come to the same one, and where no way on from it made the part, none will.
#[allow(clippy::too_many_arguments)]
fn step(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks, vol: Option<f64>, sink: &mut Sink) -> bool {
    let Some(key) = going_on_from(ctx, sh, i, choices, picks, vol) else { return step_on(ctx, sh, i, choices, picks, vol, sink) };
    if ctx.late() {
        return false;
    }
    let mut d = ctx.design(choices, picks, Some(&sh.order[i - 1].name.clone()));
    let mut solid = None;
    if let Some(mut before) = ctx.dead_ends.remove(&key) {
        solid = ctx.ev.edges(&d).map(|e| solid_key(&d, &e));
        for x in before.iter_mut().filter(|_| solid.is_some()) {
            if x.1.is_none() {
                x.1 = ctx.ev.edges(&x.0).map(|e| solid_key(&x.0, &e));
            }
        }
        let known = before.iter().find(|x| x.1.is_some() && x.1 == solid).map(|x| x.2);
        ctx.dead_ends.insert(key.clone(), before);
        if let Some(reach) = known {
            // (as far as the search from it got: what the planes to skip go by)
            ctx.reach = ctx.reach.max(reach);
            return false;
        }
    }
    let before = ctx.reach.take();
    let found = step_on(ctx, sh, i, choices, picks, vol, sink);
    let reach = ctx.reach;
    ctx.reach = before.max(reach);
    // (only a search that ran to its end says so)
    if !found && !ctx.late() {
        if solid.is_some() {
            d = Value::Null;
        }
        ctx.dead_ends.entry(key).or_default().push((d, solid, reach));
    }
    found
}

/// Step `i` again with its profile on each of the other frames the file records for it, none of
/// them used by the features before it. `mark` goes in the picks as `plane_retry:`.
#[allow(clippy::too_many_arguments)]
fn retry_planes(ctx: &mut Ctx, sh: &Shared, i: usize, f: &Feature, choices: &Choices, picks: &Picks, vol: Option<f64>, mark: Value, sink: &mut Sink) -> bool {
    let Some(profile) = f.profile.as_ref() else { return false };
    let previous = ctx.planes.get(profile).copied();
    for k in profile_plane_alternatives(ctx.feats, f, &ctx.planes) {
        if ctx.late() { break; }
        ctx.planes.insert(profile.clone(), k);
        let p2 = picks.with(&format!("plane_retry:{}", f.name), mark.clone());
        let found = step(ctx, sh, i, choices, &p2, vol, sink);
        if let Some(old) = previous { ctx.planes.insert(profile.clone(), old); }
        else { ctx.planes.remove(profile); }
        if found { return true; }
    }
    false
}

/// Another of the sketch's recorded planes on which a cut, run the other way from the other end,
/// takes as much as on this one and leaves at least a fifth fewer edges off the part: a sketch
/// mirrored on its face takes the same volume, and only the part's edges tell it apart.
fn mirrored_plane(ctx: &mut Ctx, f: &Feature, choices: &Choices, picks: &Picks, vol: Option<f64>, ranked: &[((bool, i64), Attempt, GeoKey)]) -> Option<usize> {
    let others = profile_plane_alternatives(ctx.feats, f, &ctx.planes);
    let before = vol?;
    let mut order: Vec<&((bool, i64), Attempt, GeoKey)> = ranked.iter().collect();
    order.sort_by_key(|x| x.0);
    // (the best of this plane's ways that takes material)
    let (off, a, volume) = order.into_iter().find_map(|(rank, a, _)| {
        let mut c2 = choices.clone();
        c2.insert(f.name.clone(), json!([a.5, a.4]));
        let mut p = picks.clone();
        if let Some(st) = a.7 { p = p.with(&format!("start:{}", f.name), json!(st)); }
        if let Some(sp) = a.6 { p = p.with(&format!("span:{}", f.name), json!(sp)); }
        let volume = ctx.prefix(&c2, &p, &f.name).1.filter(|e| e.errors.is_empty())?.volume?;
        (!extrude_unchanged(before, volume, "cut", None)).then_some((rank.1, a, volume))
    })?;
    let other_way = match a.5 { "positive" => "negative", "negative" => "positive", _ => return None };
    let profile = f.profile.clone()?;
    let mut best: Option<(i64, usize)> = None;
    for k in others {
        if ctx.late() { break; }
        let previous = ctx.planes.insert(profile.clone(), k);
        let mut c2 = choices.clone();
        c2.insert(f.name.clone(), json!([other_way, a.4]));
        let mut p = picks.with(&format!("start:{}", f.name), json!(a.7.map_or(0.0, |s| -s)));
        if let Some(sp) = a.6 { p = p.with(&format!("span:{}", f.name), json!(sp)); }
        let (d, r) = ctx.prefix(&c2, &p, &f.name);
        let same = r.is_some_and(|e| e.errors.is_empty() && e.volume.is_some_and(|v| (v - volume).abs() <= 1e-7 * volume.abs().max(1.0)));
        if same {
            let there = edges_off(ctx, &d);
            if there.saturating_mul(5) <= off.saturating_mul(4) && best.is_none_or(|b| there < b.0) {
                best = Some((there, k));
            }
        }
        match previous { Some(old) => ctx.planes.insert(profile.clone(), old), None => ctx.planes.remove(&profile) };
    }
    best.map(|b| b.1)
}

/// The design up to the feature before step `i`'s: the body its end is looked for on. (With no last
/// feature given, a design has the features still to come in it too, made in a default way: faces
/// that aren't there yet, and a large part built once more for them.)
fn design_before(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks) -> Value {
    let last = last_before(ctx.feats, &sh.order, i);
    ctx.design(choices, picks, last.as_deref())
}

/// The feature before step `i`'s in the file; none where one built already comes after it there and
/// would be left out.
fn last_before(feats: &[Feature], order: &[Feature], i: usize) -> Option<String> {
    let place = |name: &str| feats.iter().position(|x| x.name == name);
    let at = place(&order[i].name).filter(|at| *at > 0)?;
    order[..i].iter().all(|x| place(&x.name).is_some_and(|p| p < at)).then(|| feats[at - 1].name.clone())
}

#[allow(clippy::too_many_arguments)]
fn step_on(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks, vol: Option<f64>, sink: &mut Sink) -> bool {
    if ctx.late() {
        return false;
    }
    let at = if i < sh.order.len() { ctx.feats.iter().position(|x| x.name == sh.order[i].name).unwrap_or(0) } else { ctx.feats.len() };
    ctx.reach = Some(ctx.reach.map_or(at, |r| r.max(at)));
    if at > ctx.deepest {
        ctx.deepest = at;
        ctx.further();
    }
    if ctx.keep_partial && ctx.best.as_ref().is_none_or(|b| at > b.at) {
        ctx.best = Some(Best { at, choices: choices.clone(), picks: picks.clone(), planes: ctx.planes.clone(), constraints: ctx.constraints, dimensions_only: ctx.dimensions_only });
    }
    if i == sh.order.len() {
        let d = ctx.design(choices, picks, None);
        return sink(ctx, d);
    }
    let f = sh.order[i].clone();
    let rf = ctx.rf.clone();
    if f.kind == "fillet" && !picks.v.keys().any(|k| k.starts_with("round_revolve:")) {
        if let Some(second) = sh.order.get(i + 1).filter(|g| g.kind == "fillet") {
            let possible = sh.order[..i].iter().filter(|x| matches!(x.kind.as_str(), "revolve" | "revcut"))
                .any(|op| op.profile.as_deref().and_then(|p| ctx.by_fname(p)).and_then(|g| g.sketch.as_ref())
                    .and_then(|sk| crate::round_profiles::revolve_plan(op, sk, &f, second)).is_some());
            if possible {
                let p2 = picks.with(&format!("round_revolve:{}", f.name), json!(second.name));
                let (_, r) = ctx.prefix(choices, &p2, &second.name);
                if ok_at(ctx, sh, &r, i + 1) {
                    if let Some(r) = r {
                        if sh.reachable(ctx.rf.as_ref(), &r, i + 1) &&
                            step(ctx, sh, i + 2, choices, &p2, r.volume, sink) { return true; }
                    }
                }
            }
        }
    }
    // A sketch can bound a region with short pieces of its full circle, or
    // with the concentric circles alone. Keep the recorded reading as a candidate.
    if matches!(f.kind.as_str(), "boss" | "cut") && !f.from_face && f.thin_mm.is_none()
        && f.selected_loops.is_none() && f.regions.is_none() {
        if let Some(profile) = f.profile.as_deref() {
            let tried = format!("tangent_regions_tried:{profile}");
            if picks.get(&tried).is_none() && picks.v.keys().filter(|k| k.starts_with("tangent_region:")).count() < 2
                && ctx.by_fname(profile).and_then(|g| g.sketch.as_ref())
                    .and_then(crate::tangent_regions::tangent_regions).is_some() {
                let base = picks.with(&tried, json!(true));
                for mode in ["outer", "annulus"] {
                    if ctx.late() { return false; }
                    let p2 = base.with(&format!("tangent_region:{profile}"), json!(mode));
                    if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
                }
                return step(ctx, sh, i, choices, &base, vol, sink);
            }
        }
    }
    // Exhaust the existing search for this prefix first. A straight-line union
    // is only an additional, bounded alternative, and still needs the full gate.
    if matches!(f.kind.as_str(), "boss" | "cut") && !f.from_face && f.thin_mm.is_none() {
        if let Some(profile) = f.profile.as_deref() {
            let tried = format!("line_regions_tried:{profile}");
            if picks.get(&tried).is_none() && !picks.v.keys().any(|k| k.starts_with("line_region:"))
                && ctx.feats.iter().filter(|g| g.profile.as_deref() == Some(profile)).count() == 1
                && f.selected_loops.is_none() && f.regions.is_none() {
                if let Some((_, outlines)) = ctx.by_fname(profile).and_then(|g| g.sketch.as_ref()).and_then(crate::line_regions::line_regions) {
                    let base = picks.with(&tried, json!(true));
                    if step(ctx, sh, i, choices, &base, vol, sink) { return true; }
                    for n in 0..outlines.len() {
                        if ctx.late() { break; }
                        let p2 = base.with(&format!("line_region:{profile}"), json!(n));
                        if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
                    }
                    return false;
                }
            }
        }
    }
    // (regions with curves drawn again since, or that end at edges of the body so far, with those
    // drawn in the sketch)
    if let (Some(e), Some(profile)) = (&f.edge_regions, f.profile.as_deref()) {
        let key = format!("edges:{profile}");
        if picks.get(&key).is_none() {
            let edges = if i > 0 {
                let (d, _) = ctx.prefix(choices, picks, &sh.order[i - 1].name);
                ctx.ev.edges(&d).unwrap_or_default()
            } else { Value::Null };
            let on = ctx.planes.get(profile).copied().unwrap_or(0);
            let mut ways = e.0.planes.get(on.min(e.0.planes.len().saturating_sub(1))).map_or(vec![], |p| crate::edge_regions::ways(&e.0, &e.1, &edges, &p.0));
            // a sketch used again takes the edges it took the first time, which the body may no
            // longer have
            let first = profile.rsplit_once('<').filter(|(_, n)| n.ends_with('>')).and_then(|(base, _)| picks.get(&format!("edges:{base}")));
            if let Some(first) = first.cloned() {
                ways.retain(|w| *w != first);
                ways.insert(0, first);
            }
            if std::env::var_os("SW2SC_TRACE").is_some() {
                eprintln!("trace: {}: {} edges, ways to close its regions: {}", f.name, edges.as_array().map_or(0, Vec::len), json!(ways));
            }
            for way in ways {
                if ctx.late() { break; }
                if step(ctx, sh, i, choices, &picks.with(&key, way), vol, sink) { return true; }
            }
        }
    }
    if matches!(f.kind.as_str(), "revolve" | "revcut") {
        if let Some(profile) = f.profile.as_deref() {
            let tried = format!("line_regions_tried:{profile}");
            if picks.get(&tried).is_none() && !picks.v.keys().any(|k| k.starts_with("line_region:"))
                && ctx.feats.iter().filter(|g| g.profile.as_deref() == Some(profile)).count() == 1
                && f.selected_loops.is_none() && f.regions.is_none() {
                if let Some((_, outlines)) = ctx.by_fname(profile).and_then(|g| g.sketch.as_ref()).and_then(crate::line_regions::line_regions) {
                    let base = picks.with(&tried, json!(true));
                    for n in 0..outlines.len() {
                        if ctx.late() { break; }
                        let p2 = base.with(&format!("line_region:{profile}"), json!(n));
                        if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
                    }
                    return step(ctx, sh, i, choices, &base, vol, sink);
                }
            }
        }
    }
    if matches!(f.kind.as_str(), "revolve" | "revcut") && picks.get(&format!("revolve_profile:{}", f.name)).is_none() {
        if let Some(sk) = f.profile.as_deref().and_then(|p| ctx.by_fname(p)).and_then(|g| g.sketch.clone()) {
            for (line, axis, curves) in design::revolve_closures(&sk) {
                let p2 = picks.with(&format!("revolve_closure:{}", f.profile.as_deref().unwrap()), json!(line))
                    .with(&format!("revolve_profile:{}", f.name), json!({"axis": axis, "loop": curves}));
                if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
            }
            for (_, axis, splits, curves) in design::revolve_halves(&sk) {
                let p2 = picks.with(&format!("revolve_profile:{}", f.name), json!({"axis": axis, "loop": curves, "splits": splits}));
                if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
            }
        }
    }
    // Try a closed profile whose side flags conflict, while retaining the
    // original reading as a separate candidate. Explicit saved selections win.
    if matches!(f.kind.as_str(), "boss" | "cut" | "revolve" | "revcut") && !f.thin_mm.is_some_and(|t| t != 0.0) {
        if let Some(profile) = f.profile.as_deref() {
            let key = format!("profile_lines:{profile}");
            if picks.get(&key).is_none() && picks.get(&format!("line_region:{profile}")).is_none() && f.regions.is_none()
                && !ctx.feats.iter().any(|g| g.profile.as_deref() == Some(profile) && g.selected_loops.is_some()) {
                let lines = ctx.by_fname(profile).and_then(|g| g.sketch.as_ref()).map(design::recoverable_profile_lines).unwrap_or_default();
                if !lines.is_empty() {
                    let p2 = picks.with(&key, json!(lines));
                    if step(ctx, sh, i, choices, &p2, vol, sink) { return true; }
                }
            }
        }
    }
    // a tab or edge flange after a cut on a solid copy of the sheet that SolidCraft can't make
    // sheet metal again: before the copy
    let with_early;
    let picks = if ["sheettab", "sheetedge"].contains(&f.kind.as_str()) && not_sheet_again(ctx, choices, picks, &f.name) {
        with_early = picks.with(&format!("early:{}", f.name), json!(true));
        &with_early
    } else {
        picks
    };
    match f.kind.as_str() {
        "boss" | "cut" => {
            let mut seen: Vec<GeoKey> = Vec::new();
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            let first = !sh.order[..i].iter().any(|x| ["boss", "cut", "revolve", "revcut", "sweep", "loft", "sheetbase"].contains(&x.kind.as_str()))
                && !ctx.feats[..at].iter().any(|x| x.kind == "import");
            let mut ops = extrude_ops(&f, first);
            // the last solid feature may be left unmerged, where the two only touch: same volume,
            // told apart by area
            // (so may one a later split takes apart: the bodies it splits are kept apart)
            if f.kind == "boss" && !first && ops == [None]
                && (sh.order[i + 1..].iter().any(|x| x.kind == "split")
                    || !sh.order[i + 1..].iter().any(|x| !["sketch", "plane", "absorbed"].contains(&x.kind.as_str()))) {
                ops.push(Some("new_body"));
            }
            if f.from_face {
                // its sketch has no curves of its own (model edges it selects): an extrude of a face
                // of the body so far, each flat one tried, both ways (see the Python)
                if first || at == 0 {
                    return false;
                }
                let prev = ctx.feats[at - 1].name.clone();
                let d_pre = ctx.design(choices, picks, Some(&prev));
                let faces: Vec<Value> = ctx.body_faces(&d_pre).into_iter().filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null())).take(16).collect();
                let mut unchanged: Option<(Choices, Picks, Option<f64>)> = None;
                for x in &faces {
                    for opt in ["positive", "negative"] {
                        for op in &ops {
                            let mut c2 = choices.clone();
                            c2.insert(f.name.clone(), json!([opt, op]));
                            let p2 = picks.with(&format!("face:{}", f.name), json!([x["point"], x["plane_normal"]]));
                            let (_d, r) = ctx.prefix(&c2, &p2, &f.name);
                            if !ok_at(ctx, sh, &r, i) {
                                continue;
                            }
                            let r = r.unwrap();
                            if let Some(vol) = vol {
                                if extrude_unchanged(vol, r.volume.unwrap_or(0.0), &f.kind, *op) {
                                    if unchanged.is_none() && can_keep_unchanged_extrude(&f.kind, *op) {
                                        unchanged = Some((c2.clone(), p2.clone(), r.volume));
                                    }
                                    continue;
                                }
                            }
                            if !sh.reachable(rf.as_ref(), &r, i) {
                                continue;
                            }
                            let key = geometry_key(&r);
                            if seen.contains(&key) {
                                continue;
                            }
                            seen.push(key);
                            if step(ctx, sh, i + 1, &c2, &p2, r.volume, sink) {
                                return true;
                            }
                        }
                    }
                }
                if seen.is_empty() {
                    if let Some((c2, p2, v)) = unchanged {
                        return step(ctx, sh, i + 1, &c2, &p2, v, sink);
                    }
                }
                return false;
            }
            let mut end_spans = crate::features::endrefs::target_spans(&f, ctx.feats, &ctx.planes);
            if f.end_type == Some(2) && !first {
                let prefix = design_before(ctx, sh, i, choices, picks);
                let faces = ctx.body_faces(&prefix);
                end_spans = crate::features::endrefs::next_spans(&f, ctx.feats, &ctx.planes, &faces);
                // the next face the outline meets isn't always the nearest level one (a groove
                // beside it): those where the part has edges along the outline first
                load_ref_edges(ctx);
                if let Some((sk, plane)) = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| {
                    let sk = g.sketch.as_ref()?;
                    let k = ctx.planes.get(&g.name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?);
                    Some((sk, &sk.planes[k].0))
                }) {
                    let edges = ctx.ref_edges.as_deref().unwrap_or(&[]);
                    end_spans.sort_by_cached_key(|(side, span)| {
                        let height = if *side == "positive" { *span } else { -*span };
                        -(outline_on_edges(sk, plane, height, edges).round() as i64)
                    });
                }
            }
            // no depth in the file: through all, or up to a flat face of the body so far
            let mut named_spans = Vec::new();
            let mut named_pairs = Vec::new();
            let mut anchor = None;
            let mut tos: Vec<Option<Value>> = Vec::new();
            // (an end the file records as through all is no face)
            if (f.through_all && f.end_type != Some(1) || matches!(f.end_type, Some(4 | 5))) && !first {
                let d0 = design_before(ctx, sh, i, choices, picks);
                let faces = ctx.body_faces(&d0);
                named_spans = named_end_spans(&f, ctx.feats, &d0, &faces, &ctx.planes);
                named_pairs = named_end_pairs(&f, ctx.feats, &d0, &faces, &ctx.planes);
                anchor = anchored_end_pair(&f, ctx.feats, &d0, &faces, &ctx.planes);
                let other_spans = end_spans.into_iter().filter(|(d,v)| !named_spans.iter().any(|(nd,nv)| d == nd && (v-nv).abs() < 1e-6)).collect::<Vec<_>>();
                end_spans = named_spans.iter().copied().chain(other_spans).collect();
                for more in offset_face_spans(&f, ctx.feats, &faces, &ctx.planes) {
                    if !end_spans.iter().any(|(d, v)| *d == more.0 && (v - more.1).abs() < 1e-6) { end_spans.push(more); }
                }
                tos.extend(named_end_faces(&f, ctx.feats, &d0, &faces).into_iter().take(8).map(|face| Some(face["point"].clone())));
                tos.push(None);
                // (a flat face the extrusion runs along can't end it: those last; a boss up to a
                // surface, the farthest face first)
                let frame = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| {
                    let sk = g.sketch.as_ref()?;
                    sk.planes.get(ctx.planes.get(&g.name).copied().unwrap_or(0).min(sk.planes.len().saturating_sub(1))).map(|p| p.0)
                });
                let mut flat: Vec<&Value> = faces.iter().filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null())).collect();
                if let Some(([_, _, n], t)) = frame {
                    let far = f.kind == "boss" && f.end_type == Some(4);
                    // a boss up to a surface: first the faces at whose level the part has edges
                    // along the outline, the nearest of them first
                    if far {
                        load_ref_edges(ctx);
                    }
                    let outline = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| {
                        let sk = g.sketch.as_ref()?;
                        let k = ctx.planes.get(&g.name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?);
                        Some((sk, &sk.planes[k].0))
                    });
                    let edges = ctx.ref_edges.as_deref().unwrap_or(&[]);
                    flat.sort_by_cached_key(|x| {
                        let along = (0..3).map(|k| x["plane_normal"][k].as_f64().unwrap_or(0.0) * n[k]).sum::<f64>().abs() < 1e-6;
                        let height = (0..3).map(|k| (x["point"][k].as_f64().unwrap_or(0.0) - t[k] * 1000.0) * n[k]).sum::<f64>();
                        let away = (height.abs() * 1000.0) as i64;
                        let marked = far && height.abs() > 1e-6 && outline.is_some_and(|(sk, plane)| outline_on_edges(sk, plane, height, edges) > 0.5);
                        (along, !marked, if marked { away } else if far { -away } else { 0 })
                    });
                }
                for point in flat.into_iter().take(16).map(|x| x["point"].clone())
                    .chain(crate::features::endrefs::curved_face_points(&f, &faces)) {
                    if !tos.contains(&Some(point.clone())) { tos.push(Some(point)); }
                }
                // a distance off a face: each face with the offset either way, so that the
                // dimension stays the file's; a plain depth only where no face gives it
                if let Some(off) = f.depth_mm.filter(|d| f.end_type == Some(5) && d.is_finite() && *d > 0.0) {
                    let faced: Vec<Option<Value>> = tos.iter().flatten()
                        .flat_map(|at| [-off, off].map(|v| Some(json!({"at": at, "off": v})))).collect();
                    tos = faced;
                    tos.push(None);
                }
            } else {
                // a boss through all stops at the far end of the body: written up to the face
                // there, where one is flat and square to it, it goes on doing so when a wall
                // is changed
                if f.kind == "boss" && f.through_all && f.end_type == Some(1) && !first {
                    tos.extend(far_faces(ctx, sh, i, choices, picks, &f).into_iter().map(Some));
                }
                tos.push(None);
            }
            if f.kind == "cut" && matches!(f.end_type, Some(2..=5)) && !first {
                // the face it ends at can be round or slanted, or not be found: where nothing lies
                // beyond it, that is through all (span 0)
                end_spans.extend(["positive", "negative", "symmetric"].map(|side| (side, 0.0)));
            }
            // (a cut up to the next face from a sketch on an offset plane, mid-part: through both
            // ways from there first)
            let mid_part = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| g.sketch.as_ref())
                .is_some_and(|sk| sk.planes.first().is_some_and(|p| p.1.ends_with("(on the offset plane)")));
            if f.kind == "cut" && f.end_type == Some(2) && !first && mid_part {
                end_spans.retain(|e| *e != ("symmetric", 0.0));
                end_spans.insert(0, ("symmetric", 0.0));
            }
            // a boss through all reaches as far as the body does: the distance from its sketch
            // plane to the body's box
            let mut spans: HashMap<&str, f64> = HashMap::new();
            // (not first, yet first in the order: built on an imported body)
            if f.through_all && !first && f.kind == "boss" && i > 0 {
                let prev = sh.order[i - 1].name.clone();
                let (_d0, r0) = ctx.prefix(choices, picks, &prev);
                let sk_f = ctx.by_fname(f.profile.as_deref().unwrap_or("")).cloned();
                if let (Some(r0), Some(sk_f)) = (r0, sk_f) {
                    let sk = sk_f.sketch.as_ref().unwrap();
                    if let (Some(lo), Some(hi), false) = (r0.lo, r0.hi, sk.planes.is_empty()) {
                        let pl = &sk.planes[ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len() - 1)];
                        let ([_x, _y, n], t) = pl.0;
                        let o = [t[0] * 1000.0, t[1] * 1000.0, t[2] * 1000.0];
                        let mut reach = Vec::new();
                        for a in [lo[0], hi[0]] {
                            for b in [lo[1], hi[1]] {
                                for c in [lo[2], hi[2]] {
                                    reach.push((a - o[0]) * n[0] + (b - o[1]) * n[1] + (c - o[2]) * n[2]);
                                }
                            }
                        }
                        let up = reach.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                        let down = -reach.iter().copied().fold(f64::INFINITY, f64::min);
                        spans.insert("positive", up);
                        spans.insert("negative", down);
                        spans.insert("symmetric", 2.0 * up.max(down));
                    }
                }
            }
            // two equal length parameters: the doubled symmetric span joins the
            // plain ones (both_ways_spans; mirrors verify.py)
            if spans.is_empty() {
                if let Some(s) = both_ways_spans(&f) {
                    spans.insert("symmetric", s);
                }
            }
            // a cut with no depth in a sheet metal part is mostly one linked to the sheet's
            // thickness (through the panel its sketch lies on, not on through the panels across)
            if f.through_all && f.kind == "cut" && !first {
                if let Some(t) = ctx.feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm) {
                    for k in ["positive", "negative"] {
                        spans.entry(k).or_insert(t);
                    }
                }
            }
            // a sketch whose plane reads through the origin may be on a face of the body so far
            // whose plane wasn't stored: it is tried from each side of the body's box along its normal
            let mut starts: Vec<f64> = Vec::new();
            if !first && i > 0 && !f.through_all && f.depth_mm.is_some_and(|d| d != 0.0) {
                let sk_f = ctx.by_fname(f.profile.as_deref().unwrap_or("")).cloned();
                let pl = sk_f.as_ref().and_then(|x| {
                    let sk = x.sketch.as_ref()?;
                    (!sk.planes.is_empty()).then(|| sk.planes[ctx.planes.get(&x.name).copied().unwrap_or(0).min(sk.planes.len() - 1)].0)
                });
                if let Some(([_x, _y, n], t)) = pl.filter(|p| p.1.iter().all(|c| c.abs() < 1e-12)) {
                    let _ = t;
                    let prev = sh.order[i - 1].name.clone();
                    let (d_pre, r0) = ctx.prefix(choices, picks, &prev);
                    if let Some((Some(lo), Some(hi))) = r0.map(|r| (r.lo, r.hi)) {
                        let mut along = Vec::new();
                        for a in [lo[0], hi[0]] {
                            for b in [lo[1], hi[1]] {
                                for c in [lo[2], hi[2]] {
                                    along.push(a * n[0] + b * n[1] + c * n[2]);
                                }
                            }
                        }
                        let up = along.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                        let down = along.iter().copied().fold(f64::INFINITY, f64::min);
                        // the sides of the body's box, then its flat faces parallel to the sketch (a
                        // pocket's floor), at most 8
                        let mut cands = vec![up, down];
                        if !d_pre.is_null() {
                            for x in ctx.body_faces(&d_pre) {
                                let Some(pn) = x.get("plane_normal").and_then(Value::as_array) else { continue };
                                let pn: Vec<f64> = pn.iter().filter_map(Value::as_f64).collect();
                                let pt: Vec<f64> = x.get("point").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
                                if pn.len() == 3 && pt.len() == 3 && (pn[0] * n[0] + pn[1] * n[1] + pn[2] * n[2]).abs() > 1.0 - 1e-9 {
                                    cands.push(pt[0] * n[0] + pt[1] * n[1] + pt[2] * n[2]);
                                }
                            }
                        }
                        for v in cands {
                            if v.abs() > 1e-6 && starts.iter().all(|w| (v - w).abs() > 1e-6) && starts.len() < 8 {
                                starts.push(v);
                            }
                        }
                    }
                }
            }
            // the file says it starts elsewhere than its sketch's plane (a face, plane or vertex):
            // the heights of the body's flat faces over that plane, and where the extrude has no
            // depth of its own, a span from each to each other one
            let mut from_pairs: Vec<(&'static str, Option<f64>, f64)> = Vec::new();
            if let (Some(3), Some(o)) = (f.start_from, f.start_offset_mm) {
                // "From: Offset": either way from the sketch's plane, going either way; not at all
                // where that plane was found where the extrude starts
                let placed = f.profile.as_deref().and_then(|name| {
                    let sk = ctx.by_fname(name)?.sketch.as_ref()?;
                    sk.planes.get(ctx.planes.get(name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?)).map(|p| p.1.starts_with("the base point"))
                }) == Some(true);
                for start in if placed { vec![0.0] } else { vec![o, -o] } {
                    let span = from_offset_span(&f, o);
                    from_pairs.extend([("positive", span, start), ("negative", span, start)]);
                }
            } else if f.start_from.is_some() && !first && i > 0 {
                let frame = f.profile.as_deref().and_then(|name| {
                    let sk = ctx.by_fname(name)?.sketch.as_ref()?;
                    sk.planes.get(ctx.planes.get(name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?)).map(|p| p.0)
                });
                if let Some(([_, _, n], o)) = frame {
                    let prev = sh.order[i - 1].name.clone();
                    let d_pre = ctx.prefix(choices, picks, &prev).0;
                    let faces = if d_pre.is_null() { vec![] } else { ctx.body_faces(&d_pre) };
                    let mut levels: Vec<f64> = vec![0.0];
                    for x in &faces {
                        if let Some(v) = face_axis_offset(x, n, o.map(|c| c * 1000.0)) {
                            if levels.iter().all(|w| (v - w).abs() > 1e-6) { levels.push(v); }
                        }
                    }
                    levels.sort_by(|a, b| a.abs().total_cmp(&b.abs()));
                    levels.truncate(12);
                    let depth = f.depth_mm.filter(|d| *d != 0.0);
                    for &start in levels.iter().filter(|v| v.abs() > 1e-6) {
                        if depth.is_some() {
                            from_pairs.extend([("positive", None, start), ("negative", None, start)]);
                            continue;
                        }
                        for &end in &levels {
                            let span = end - start;
                            if span.abs() > 1e-6 {
                                from_pairs.push((if span > 0.0 { "positive" } else { "negative" }, Some(span.abs()), start));
                            }
                        }
                    }
                }
            }
            // a boss can't reach past the part: loops of its sketch that do (a stray circle read
            // with the outline) are also tried left out, all together
            let mut drops: Vec<Option<Vec<String>>> = vec![None];
            if f.kind == "boss" && f.regions.is_none() && !f.thin_mm.is_some_and(|t| t != 0.0) {
                if let Some(sk_f) = ctx.by_fname(f.profile.as_deref().unwrap_or("")).cloned() {
                    let sk = sk_f.sketch.as_ref().unwrap();
                    if !sk.planes.is_empty() {
                        let pl = sk.planes[ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len() - 1)].0;
                        let out_ids = outside_loops(sk, &pl, rf.as_ref());
                        if !out_ids.is_empty() && design::loops(sk).iter().any(|(ids, _)| !ids.iter().any(|c| out_ids.contains(c))) {
                            drops.push(Some(out_ids));
                        }
                    }
                }
            }
            // Saved contour selections take precedence, including selections by another
            // feature sharing this sketch. Otherwise try the inner concentric disks.
            if matches!(f.kind.as_str(), "boss" | "cut") && !f.thin_mm.is_some_and(|t| t != 0.0)
                && f.profile.is_some() && f.regions.is_none()
                && !ctx.feats.iter().any(|g| g.profile == f.profile && g.selected_loops.is_some()) {
                if ctx.ref_edges.is_none() && ctx.by_fname(f.profile.as_deref().unwrap_or(""))
                    .and_then(|g| g.sketch.as_ref()).is_some_and(|sk| !overlapping_circle_drops(sk).is_empty()) {
                    load_ref_edges(ctx);
                }
                if let Some(sk) = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|g| g.sketch.as_ref()) {
                    for ids in nested_circle_drops(sk).into_iter().chain(nested_loop_drops(sk)).chain(outer_loop_drop(sk)) {
                        if !drops.iter().any(|d| d.as_ref() == Some(&ids)) {
                            drops.push(Some(ids));
                        }
                    }
                    if !sk.planes.is_empty() {
                        let k = ctx.planes.get(f.profile.as_deref().unwrap_or("")).copied().unwrap_or(0).min(sk.planes.len() - 1);
                        if let Some(ids) = supported_circle_drop(sk, &sk.planes[k].0, ctx.ref_edges.as_deref().unwrap_or(&[]), &ctx.ref_edge_lengths) {
                            if std::env::var_os("SW2SC_TRACE").is_some() {
                                eprintln!("trace: {}: reference-supported crossing contour first", f.name);
                            }
                            drops.retain(|d| d.as_ref() != Some(&ids));
                            drops.insert(0, Some(ids));
                        }
                    }
                    // (a circle stored twice that made no face: without it first)
                    let twice: Vec<String> = sk.twice_circles.iter().map(|n| format!("c{}", n + 1)).collect();
                    if !twice.is_empty() {
                        drops.retain(|d| d.as_ref() != Some(&twice));
                        drops.insert(0, Some(twice));
                    }
                }
            }
            let sides: Vec<Option<&str>> = if f.thin_mm.is_some_and(|t| t != 0.0) { vec![Some("center"), Some("inside"), Some("outside")] } else { vec![None] };
            // a cut whose sketch is one open chain (its ends on the part's outline): closed on
            // either side
            let open_sk = f.profile.clone().unwrap_or_default();
            let open_chain = f.kind == "cut" && ctx.by_fname(&open_sk).and_then(|x| x.sketch.as_ref()).is_some_and(|sk| design::open_chain_ends(sk).is_some());
            // (Â±2: its ends carried on along the line through them, not along the chain)
            let opens: Vec<Option<f64>> = if open_chain { vec![Some(1.0), Some(-1.0), Some(2.0), Some(-2.0)] } else { vec![None] };
            // arcs whose way round the file doesn't settle (no line along them at either end): all
            // of them the long way first, then the shorter way, then each alone the long way (a
            // hole through a plate drawn as one arc with a tab out to the rim, its two ends on
            // lines across it); a long way that reaches further past the part's box than the
            // shorter one goes last (a boss can't stick out, and a cut so drawn is mostly a
            // pocket the arc closes on the inside)
            let short = ctx.by_fname(&open_sk).and_then(|x| x.sketch.as_ref()).map(design::short_arcs).unwrap_or_default();
            let mut longs = arc_orders(&short);
            if !short.is_empty() {
                let sk_f = ctx.by_fname(&open_sk).cloned();
                let past = |l: &Option<Vec<usize>>| -> f64 {
                    let Some(sk_f) = sk_f.as_ref() else { return 0.0 };
                    let Some(sk) = sk_f.sketch.as_ref() else { return 0.0 };
                    if sk.planes.is_empty() {
                        return 0.0;
                    }
                    let pl = sk.planes[ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len() - 1)].0;
                    let mut sk = sk.clone();
                    sk.long_arcs = l.iter().flatten().copied().collect();
                    past_box(&sk, &pl, rf.as_ref())
                };
                let tol = ctx.rf.as_ref().and_then(|e| Some((e.lo?, e.hi?))).map_or(1e-3, |(lo, hi)| REL * (0..3).map(|k| hi[k] - lo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0));
                let plain = past(&None);
                let (later, first): (Vec<_>, Vec<_>) = longs.drain(..).partition(|l| l.is_some() && past(l) > plain + tol);
                longs = first.into_iter().chain(later).collect();
                // the way round the part's own edges show for each arc before all of these
                load_ref_edges(ctx);
                let shown = sk_f.as_ref().and_then(|f| {
                    let sk = f.sketch.as_ref()?;
                    let plane = &sk.planes.get(ctx.planes.get(&f.name).copied().unwrap_or(0).min(sk.planes.len().checked_sub(1)?))?.0;
                    Some(turned_arcs(sk, plane, &short, ctx.ref_edges.as_deref()?))
                });
                if let Some(turned) = shown.filter(|t| !t.is_empty()).map(Some) {
                    longs.retain(|l| *l != turned);
                    longs.insert(0, turned);
                }
                // before those, the way round the arcs' own records say, with what the edges show
                let said = sk_f.as_ref().and_then(|f| f.sketch.as_ref()).map(|sk| recorded_long(sk, &short)).unwrap_or_default();
                if !said.is_empty() {
                    let mut all = said;
                    all.extend(longs.first().cloned().flatten().unwrap_or_default());
                    all.sort_unstable();
                    all.dedup();
                    longs.retain(|l| l.as_ref() != Some(&all));
                    longs.insert(0, Some(all));
                }
            }
            let mut unchanged: Option<(Choices, Picks, Option<f64>)> = None;
            let mut cuts_nothing: Option<(Choices, Picks, Option<f64>)> = None;
            let mut solid_later: Vec<(Choices, Picks)> = Vec::new();
            // the box of the build before it (from the cache)
            let prev_box = if i > 0 {
                let prev = sh.order[i - 1].name.clone();
                ctx.prefix(choices, picks, &prev).1.and_then(|e| Some((e.lo?, e.hi?)))
            } else {
                None
            };
            let box_tol = ctx
                .rf
                .as_ref()
                .and_then(|e| {
                    let (lo, hi) = (e.lo?, e.hi?);
                    Some(REL * (0..3).map(|k| hi[k] - lo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0))
                })
                .unwrap_or(1e-3);
            let mut ways: Vec<(Option<&str>, Option<f64>, Option<Vec<usize>>)> = Vec::new();
            for s in &sides {
                for o in &opens {
                    for l in &longs {
                        ways.push((*s, *o, l.clone()));
                    }
                }
            }
            let own_frame = f.profile.as_ref().and_then(|name| {
                let k = ctx.planes.get(name).copied().unwrap_or(0);
                ctx.by_fname(name)?.sketch.as_ref()?.planes.get(k).map(|p| p.0)
            });
            let normal = own_frame.map(|p| p.0[2]);
            let own_start = own_frame.and_then(|p| extrudeends::recorded_start(&f, &p));
            if let Some(start) = own_start {
                starts.retain(|v| (v - start).abs() > 1e-6);
                starts.insert(0, start);
            }
            if let Some(from) = f.hole.get("from_mm").and_then(Value::as_f64) {
                for start in [from, -from] {
                    starts.retain(|v| (v - start).abs() > 1e-6);
                    starts.insert(0, start);
                }
            }
            let order = if first {
                let frame = f.profile.as_ref().and_then(|name| {
                    let k = ctx.planes.get(name).copied().unwrap_or(0);
                    ctx.by_fname(name)?.sketch.as_ref()?.planes.get(k).map(|p| &p.0)
                });
                match (f.profile.as_deref(), frame) {
                    (Some(name), Some(frame)) => first_extrude_directions(ctx.feats, name, frame),
                    _ => ["positive", "negative", "symmetric"],
                }
            } else { through_order(ctx, &f) };
            let mut order = extrude_order(&f, order);
            if f.kind == "cut" && f.end_type == Some(2) && !first && mid_part {
                order.sort_by_key(|side| *side != "symmetric"); // stable
            }
            let mut attempts: Vec<Attempt> = Vec::new();
            for (side, open, long) in &ways {
                for to in &tos {
                    for op in &ops {
                        let mut turns: Vec<extrudeends::Way> = Vec::new();
                        for opt in order {
                            // (a mid-plane extrude is symmetric whatever is chosen)
                            if f.mid_plane && opt != "symmetric" {
                                continue;
                            }
                            // (first the depths its end reference gives, see `endrefs`)
                            for sp in extrude_spans(&f, opt, &end_spans, &spans) {
                                turns.extend(std::iter::once(None).chain(starts.iter().map(|s| Some(*s))).map(|st| (opt, sp, st)));
                            }
                        }
                        extrudeends::order_ways(&f, *op, &mut turns, normal, own_start);
                        for (opt, sp, st) in turns {
                            // (an end a distance off a face takes the loops left out as a depth
                            // does: else a plain depth, not the file's dimension, is what matches)
                            for dr in &drops {
                                if to.as_ref().is_some_and(|t| dr.is_some() && t.get("off").is_none()) || to.is_some() && (sp.is_some() || opt == "symmetric") || st.is_some() && (to.is_some() || sp.is_some_and(|sp| sp != 0.0 || !f.hole.contains_key("from_mm"))) {
                                    continue;
                                }
                                attempts.push((*side, *open, long.clone(), to.clone(), *op, opt, sp, st, dr.clone()));
                            }
                        }
                    }
                }
            }
            if !f.mid_plane && !f.through_all {
                let mut preferred: Vec<Attempt> = Vec::new();
                for &(direction, span, start) in &named_pairs {
                    for (side, open, long) in &ways {
                        for op in &ops {
                            for drop in &drops {
                                preferred.push((*side, *open, long.clone(), None, *op, direction, Some(span), Some(start), drop.clone()));
                            }
                        }
                    }
                }
                preferred.append(&mut attempts);
                attempts = preferred;
            }
            let mut pair_first = false;
            if !f.mid_plane && !f.through_all {
                if let (Some((plain, pair)), Some(way), Some(op)) = (anchor, ways.first(), ops.first()) {
                    // Compare just the default prefix for the plain span and
                    // its source-bounded pair before descending either branch.
                    let a = probe_extrude_span(ctx, choices, picks, &f, way, *op, plain.0, plain.1, None);
                    let b = probe_extrude_span(ctx, choices, picks, &f, way, *op, pair.0, pair.1, Some(pair.2));
                    pair_first = prefer_paired_prefix(a.as_ref(), b.as_ref());
                    named_spans.retain(|(d,v)| *d != plain.0 || (*v-plain.1).abs() >= 1e-6);
                    named_spans.insert(0, plain);
                    named_pairs.retain(|(d,v,s)| *d != pair.0 || (*v-pair.1).abs() >= 1e-6 || (*s-pair.2).abs() >= 1e-6);
                    named_pairs.insert(0, pair);
                    if !attempts.iter().any(|a| a.3.is_none() && a.5 == pair.0 && a.6.is_some_and(|v| (v-pair.1).abs() < 1e-6) && a.7.is_some_and(|v| (v-pair.2).abs() < 1e-6)) {
                        for (side, open, long) in &ways {
                            for op in &ops {
                                for drop in &drops {
                                    attempts.insert(0, (*side, *open, long.clone(), None, *op, pair.0, Some(pair.1), Some(pair.2), drop.clone()));
                                }
                            }
                        }
                    }
                }
            }
            // Compare the default plain span and any source-bounded pair before
            // descending. Prefer plain when their prefix evidence agrees;
            // retain all remaining sketch and start/end variations.
            attempts.sort_by_key(|a| {
                let default_sketch = ways.first().is_some_and(|(side, open, long)| a.0 == *side && a.1 == *open && a.2 == *long)
                    && ops.first().is_some_and(|op| a.4 == *op) && a.8.is_none();
                let plain = a.3.is_none() && a.7.is_none() && a.6.is_some_and(|sp|
                    named_spans.iter().any(|(dir, v)| *dir == a.5 && (*v-sp).abs() < 1e-6));
                let first_plain = plain && default_sketch && a.6.is_some_and(|sp|
                    named_spans.first().is_some_and(|(dir, v)| *dir == a.5 && (*v-sp).abs() < 1e-6));
                let pair = if a.3.is_none() { a.6.zip(a.7).and_then(|(sp, st)|
                    named_pairs.iter().position(|(dir, v, start)| *dir == a.5 && (*v-sp).abs() < 1e-6 && (*start-st).abs() < 1e-6)) } else { None };
                let anchored = pair == Some(0) && anchor.is_some();
                if first_plain { (if pair_first { 1 } else { 0 }, 0) }
                else if anchored && default_sketch { (if pair_first { 0 } else { 1 }, 0) }
                else if let Some(i) = pair { (if default_sketch { 2 } else { 3 }, i) }
                else if plain { (4, 0) }
                else { (5, 0) }
            });
            if !from_pairs.is_empty() {
                // tried before the sketch's plane: those leaving more of the part's edges first
                let mut ranked: Vec<((bool, i64), Attempt, GeoKey)> = Vec::new();
                for (side, open, long) in &ways {
                    for op in &ops {
                        let recorded = extrudeends::recorded_direction(&f, *op, normal);
                        for &(direction, span, start) in &from_pairs {
                            if ctx.late() { return false; }
                            let a: Attempt = (*side, *open, long.clone(), None, *op, direction, span, Some(start), None);
                            let mut c2 = choices.clone();
                            c2.insert(f.name.clone(), json!([direction, op]));
                            let mut p = picks.with(&format!("start:{}", f.name), json!(start));
                            if let Some(sp) = span { p = p.with(&format!("span:{}", f.name), json!(sp)); }
                            let (d, r) = ctx.prefix(&c2, &p, &f.name);
                            if !ok_at(ctx, sh, &r, i) { continue; }
                            let key = geometry_key(r.as_ref().unwrap());
                            ranked.push((from_pair_rank(recorded, direction, edges_off(ctx, &d)), a, key));
                        }
                    }
                }
                // the sketch mirrored on another of its recorded planes, where that takes as much
                // and leaves clearly more of the part's edges: that plane first
                if f.kind == "cut" && picks.get(&format!("plane_retry:{}", f.name)).is_none() {
                    if let Some(k) = mirrored_plane(ctx, &f, choices, picks, vol, &ranked) {
                        let Some(profile) = f.profile.clone() else { return false };
                        let previous = ctx.planes.insert(profile.clone(), k);
                        if std::env::var_os("SW2SC_TRACE").is_some() {
                            eprintln!("trace: {}: its sketch mirrored on plane {k} fits the part's edges better", f.name);
                        }
                        let p2 = picks.with(&format!("plane_retry:{}", f.name), json!("mirrored"));
                        let found = step(ctx, sh, i, choices, &p2, vol, sink);
                        match previous { Some(old) => ctx.planes.insert(profile, old), None => ctx.planes.remove(&profile) };
                        if found { return true; }
                    }
                }
                ranked.sort_by_key(|x| x.0);
                // the same solid from either end is one way; the best few are enough
                let mut seen: Vec<GeoKey> = Vec::new();
                ranked.retain(|x| { let new = !seen.contains(&x.2); seen.push(x.2.clone()); new });
                ranked.truncate(8);
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    for ((_, off), a, _) in ranked.iter().take(6) {
                        eprintln!("trace: {}: from {:?}, {:?} {} deep: {off} mm of edges off the part", f.name, a.7, a.6, a.5);
                    }
                }
                let mut first: Vec<Attempt> = ranked.into_iter().map(|x| x.1).collect();
                first.append(&mut attempts);
                attempts = first;
            }
            // in a sheet metal part, the ways and starts first whose build leaves most of the part's
            // edges (a cut up from the sheet's plane takes the sheet there, but not the wall bent
            // down from it; one drawn on the sheet's other face ends its thickness higher), unless the
            // lines of its sketch along the part's edges have said which way already (not on a solid
            // the sheet is made from after it: that one's edges aren't the part's)
            if !first && i > 0 && f.kind == "cut" && !open_chain && order[0] == "positive" && !sh.order[i..].iter().any(|x| x.kind == "sheetconvert") {
                if let Some(t) = ctx.feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm) {
                    by_edges(ctx, &f, &sh.order[i - 1].name, choices, picks, &mut attempts, t);
                }
            }
            // a cut may keep its profile and take the rest (SolidWorks' flip side to cut): the ways
            // not up to a face and with no loop left out, flipped, after all the others (never on a
            // solid copy of the sheet)
            let unflipped = attempts.len();
            if f.kind == "cut" && !first && !open_chain && !f.thin_mm.is_some_and(|t| t != 0.0) {
                let flipped: Vec<Attempt> = attempts.iter().filter(|a| a.3.is_none() && a.8.is_none()).cloned().collect();
                attempts.extend(flipped);
            }
            // a solid that sticks out of the part's box, which a cut's flipped way brings inside:
            // that way first, not after every other
            let part = rf.as_ref().and_then(|r| r.lo.zip(r.hi));
            let within = |lo: [f64; 3], hi: [f64; 3]| part.is_some_and(|(plo, phi)| (0..3).all(|k| lo[k] >= plo[k] - box_tol && hi[k] <= phi[k] + box_tol));
            if attempts.len() > unflipped && prev_box.is_some_and(|(lo, hi)| !within(lo, hi)) {
                let mut tried: Vec<GeoKey> = Vec::new();
                for (_, _, _, _, op, opt, sp, st, _) in attempts[unflipped..].to_vec() {
                    if ctx.late() { return false; }
                    let mut c2 = choices.clone();
                    c2.insert(f.name.clone(), json!([opt, op]));
                    let mut p_to = picks.with(&format!("flipside:{}", f.name), json!(true));
                    if let Some(sp) = sp {
                        p_to = p_to.with(&format!("span:{}", f.name), json!(sp));
                    }
                    if let Some(st) = st {
                        p_to = p_to.with(&format!("start:{}", f.name), json!(st));
                    }
                    let (_d, r) = ctx.prefix(&c2, &p_to, &f.name);
                    if !ok_at(ctx, sh, &r, i) {
                        continue;
                    }
                    let r = r.unwrap();
                    let key = geometry_key(&r);
                    if !r.lo.zip(r.hi).is_some_and(|(lo, hi)| within(lo, hi)) || !sh.reachable(rf.as_ref(), &r, i) || tried.contains(&key) {
                        continue;
                    }
                    tried.push(key);
                    if step(ctx, sh, i + 1, &c2, &p_to, r.volume, sink) {
                        return true;
                    }
                }
            }
            let mut unflipped = unflipped;
            if ctx.by_surfaces {
                // every way built once, and only the few likeliest gone on from
                let mut ranked: Vec<((i64, i64), Attempt, GeoKey)> = Vec::new();
                for a in &attempts[..unflipped] {
                    if ctx.late() { return false; }
                    let (side, open, long, to, op, opt, sp, st, dr) = a;
                    let mut c2 = choices.clone();
                    c2.insert(f.name.clone(), json!([opt, op]));
                    let mut p = picks.clone();
                    if let Some(to) = to {
                        p = p.with(&format!("to:{}", f.name), to.get("at").unwrap_or(to).clone());
                        if let Some(off) = to.get("off") { p = p.with(&format!("tooffset:{}", f.name), off.clone()); }
                    }
                    if let Some(sp) = sp { p = p.with(&format!("span:{}", f.name), json!(sp)); }
                    if let Some(st) = st { p = p.with(&format!("start:{}", f.name), json!(st)); }
                    if let Some(dr) = dr { p = p.with(&format!("drop:{}", f.name), json!(dr)); }
                    if let Some(side) = side { p = p.with(&format!("thin:{}", f.name), json!(side)); }
                    if let Some(o) = open { p = p.with(&format!("open:{open_sk}"), json!(o)); }
                    if let Some(l) = long { p = p.with(&format!("long:{open_sk}"), json!(l)); }
                    let (d, r) = ctx.prefix(&c2, &p, &f.name);
                    if !ok_at(ctx, sh, &r, i) { continue; }
                    let key = geometry_key(r.as_ref().unwrap());
                    ranked.push((surfaces_off(ctx, &d), a.clone(), key));
                }
                ranked.sort_by_key(|x| x.0);
                let mut seen: Vec<GeoKey> = Vec::new();
                ranked.retain(|x| { let new = !seen.contains(&x.2); seen.push(x.2.clone()); new });
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    for (off, a, _) in ranked.iter().take(6) {
                        eprintln!("trace: {}: {} from {:?}, {:?} deep, long {:?}: {off:?} mm2 off and on the part's surfaces", f.name, a.5, a.7, a.6, a.2);
                    }
                }
                ranked.truncate(BY_SURFACES_WAYS);
                attempts = ranked.into_iter().map(|x| x.1).collect();
                unflipped = attempts.len();
            }
            let mut mirrored: Vec<(Choices, Picks, Option<f64>, GeoKey)> = Vec::new();
            let mut center_later: Vec<(Choices, Picks, Option<f64>)> = Vec::new();
            let mut defer_by_center = true;
            // walls with a draft lean in or, tried second, out
            let leans: &[bool] = if f.draft_deg_sides.is_some() { &[false, true] } else { &[false] };
            for ((nth, (side, open, long, to, op, opt, sp, st, dr)), lean) in
                attempts.into_iter().enumerate().flat_map(|a| leans.iter().map(move |w| (a.clone(), *w))) {
                let mut c2 = choices.clone();
                c2.insert(f.name.clone(), json!([opt, op]));
                let mut p_to = picks.clone();
                if let Some(to) = &to {
                    p_to = p_to.with(&format!("to:{}", f.name), to.get("at").unwrap_or(to).clone());
                    if let Some(off) = to.get("off") {
                        p_to = p_to.with(&format!("tooffset:{}", f.name), off.clone());
                    }
                }
                if let Some(sp) = sp {
                    p_to = p_to.with(&format!("span:{}", f.name), json!(sp));
                }
                if let Some(st) = st {
                    p_to = p_to.with(&format!("start:{}", f.name), json!(st));
                }
                if let Some(dr) = &dr {
                    p_to = p_to.with(&format!("drop:{}", f.name), json!(dr));
                }
                if let Some(side) = side {
                    p_to = p_to.with(&format!("thin:{}", f.name), json!(side));
                }
                if let Some(o) = open {
                    p_to = p_to.with(&format!("open:{open_sk}"), json!(o));
                }
                if let Some(l) = &long {
                    p_to = p_to.with(&format!("long:{open_sk}"), json!(l));
                }
                // (no way of it as drawn changes the solid: its profile's other frames as drawn,
                // before any with the other side kept, which takes nearly the whole part on a
                // wrong frame)
                if nth == unflipped && f.kind == "cut" && !open_chain && seen.is_empty() && solid_later.is_empty()
                    && picks.get(&format!("plane_retry:{}", f.name)).is_none()
                    && retry_planes(ctx, sh, i, &f, choices, picks, vol, json!("unflipped"), sink) {
                    return true;
                }
                if nth >= unflipped {
                    if picks.get(&format!("plane_retry:{}", f.name)).and_then(Value::as_str) == Some("unflipped") {
                        break;
                    }
                    p_to = p_to.with(&format!("flipside:{}", f.name), json!(true));
                }
                if lean {
                    p_to = p_to.with(&format!("draftout:{}", f.name), json!(true));
                }
                let by_curves = format!("curves:{}", f.name);
                if ctx.by_curves.contains(&f.name) {
                    p_to = p_to.with(&by_curves, json!(true));
                }
                // (a profile that doesn't close fails every way: once is enough, and what is left
                // of its other side is no profile either)
                let drawn = profile_key(&f, &c2, &p_to);
                if ctx.unclosed.contains(&drawn) {
                    continue;
                }
                let (_d, mut r) = ctx.prefix(&c2, &p_to, &f.name);
                if r.as_ref().is_some_and(|r| sides_unknown(&f, r)) && ctx.by_curves.insert(f.name.clone()) {
                    p_to = p_to.with(&by_curves, json!(true));
                    r = ctx.prefix(&c2, &p_to, &f.name).1;
                }
                if r.as_ref().is_some_and(|r| never_closes(&f, r)) {
                    ctx.unclosed.insert(drawn);
                    continue;
                }
                ctx.closed.insert(f.name.clone());
                if nth < unflipped {
                    if let Some(p3) = on_solid(ctx, &f, &p_to, &r) {
                        solid_later.push((c2.clone(), p3));
                    }
                }
                if !ok_at(ctx, sh, &r, i) {
                    continue;
                }
                let r = r.unwrap();
                let v = r.volume.unwrap_or(0.0);
                if let Some(vol) = vol {
                    // (one that trims no volume but the box, a sliver of no
                    // thickness, does change it)
                    let same_box = match (prev_box, r.lo, r.hi) {
                        (Some((plo, phi)), Some(lo), Some(hi)) => (0..3).all(|k| (lo[k] - plo[k]).abs() <= box_tol && (hi[k] - phi[k]).abs() <= box_tol),
                        _ => true,
                    };
                    if extrude_unchanged(vol, v, &f.kind, op) && same_box {
                        if unchanged.is_none() && nth < unflipped && can_keep_unchanged_extrude(&f.kind, op) {
                            unchanged = Some((c2.clone(), p_to.clone(), r.volume));
                        }
                        // (in a part of several bodies, a cut can find its material already
                        // taken: the one before it may have reached bodies it did not there)
                        let bodies = f.kind == "cut" && op != Some("join") && ctx.feats.iter().any(|g| g.own_body);
                        if cuts_nothing.is_none() && nth < unflipped && (bodies || may_cut_nothing(&f, op)) {
                            cuts_nothing = Some((c2.clone(), p_to.clone(), r.volume));
                        }
                        continue;
                    }
                }
                if !sh.reachable(rf.as_ref(), &r, i) {
                    continue;
                }
                let key = geometry_key(&r);
                if seen.contains(&key) {
                    continue; // the same solid another way: one is enough
                }
                // (one as a solid tried already but for where its mass sits, a mirror image of
                // it, after all the others)
                if seen.iter().any(|k: &GeoKey| k.same_but_mass(&key)) {
                    mirrored.push((c2, p_to, r.volume, key));
                    continue;
                }
                seen.push(key);
                // (a both-ways extrude of two depths keeps the recorded way round first: its
                // recorded centre chose the sides swapped)
                if defer_by_center && !f.both_ways && prefix_center_matches(&f, &r) == Some(false) {
                    if center_later.len() < 8 {
                        center_later.push((c2, p_to, r.volume));
                        continue;
                    }
                    // Bound the delay. Keep the original order of the deferred
                    // candidates when the recorded center cannot distinguish them.
                    defer_by_center = false;
                    for (c3, p3, v) in std::mem::take(&mut center_later) {
                        if ctx.late() { return false; }
                        if step(ctx, sh, i + 1, &c3, &p3, v, sink) { return true; }
                    }
                }
                if step(ctx, sh, i + 1, &c2, &p_to, r.volume, sink) {
                    return true;
                }
            }
            for (c2, p_to, v) in center_later {
                if ctx.late() { return false; }
                if step(ctx, sh, i + 1, &c2, &p_to, v, sink) { return true; }
            }
            // the ways SolidCraft refused on the sheet only as sheet metal: on a solid copy of it
            // (those through all, by how much of what they leave the part has: a lip bent down
            // from the sketch's plane stands on past a cut up from it)
            let plain = solid_later.iter().take_while(|(_, p)| !p.v.contains_key(&format!("to:{}", f.name))).count();
            if f.through_all && f.kind == "cut" && plain > 1 {
                let rest = solid_later.split_off(plain);
                let mut ranked: Vec<(i64, (Choices, Picks))> = Vec::new();
                for (c2, p_to) in solid_later {
                    let (d, r) = ctx.prefix(&c2, &p_to, &f.name);
                    let off = if r.is_some_and(|e| e.errors.is_empty()) { edges_off(ctx, &d) } else { i64::MAX };
                    ranked.push((off, (c2, p_to)));
                }
                ranked.sort_by_key(|x| x.0); // stable
                solid_later = ranked.into_iter().map(|x| x.1).chain(rest).collect();
            }
            for (c2, p_to) in solid_later {
                if ctx.late() {
                    return false;
                }
                let (_d, r) = ctx.prefix(&c2, &p_to, &f.name);
                if !ok_at(ctx, sh, &r, i) {
                    continue;
                }
                let r = r.unwrap();
                if !sh.reachable(rf.as_ref(), &r, i) {
                    continue;
                }
                let key = geometry_key(&r);
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                if step(ctx, sh, i + 1, &c2, &p_to, r.volume, sink) {
                    return true;
                }
            }
            for (c2, p_to, v, key) in mirrored {
                if ctx.late() {
                    return false;
                }
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                if step(ctx, sh, i + 1, &c2, &p_to, v, sink) {
                    return true;
                }
            }
            // no way of it changes the solid (a boss inside one before it, from the same sketch):
            // it adds nothing, and the rest goes on from the solid as it was
            // (not an open chain closed on a side, nor a Hole Wizard slot: one that cuts nothing
            // is on the wrong plane)
            if seen.is_empty() && !open_chain && f.cls != "moHoleWzd_c" {
                if let Some((c2, p_to, v)) = unchanged {
                    return step(ctx, sh, i + 1, &c2, &p_to, v, sink);
                }
            }
            // (no way its profile is drawn closes, on any frame and after any other choice; one
            // that ends at the part's edges may close on another frame the file gives its sketch)
            let by_edges = f.edge_regions.as_ref().is_some_and(|e| e.0.planes.len() > 1);
            if seen.is_empty() && !by_edges && !ctx.closed.contains(&f.name) && ctx.unclosed.iter().any(|k| k.starts_with(&format!("{}:", f.name)))
                && picks.get(&format!("line_regions_tried:{open_sk}")).is_none()
                && ctx.by_fname(&open_sk).and_then(|x| x.sketch.as_ref()).is_some_and(|sk| sk.alt_centres.is_empty()) && !picks.v.contains_key(&format!("profile_lines:{open_sk}")) {
                ctx.hopeless = Some(f.name.clone());
                return false;
            }
            // A failed cut can be on another recorded parallel frame. Retry
            // that profile locally before the outer Cartesian plane search.
            // Never change a profile already used by the prefix.
            if seen.is_empty() && picks.get(&format!("plane_retry:{}", f.name)).is_none()
                && retry_planes(ctx, sh, i, &f, choices, picks, vol, json!(true), sink) {
                return true;
            }
            if let Some((c2, p_to, v)) = cuts_nothing.filter(|_| !ctx.late()) {
                return step(ctx, sh, i + 1, &c2, &p_to, v, sink);
            }
            false
        }
        "revolve" | "revcut" => {
            // the sketch, axis and angle come from the feature and its sketch; the outer search
            // chooses between the axes the sketch records and the two directions
            let (_d, r) = ctx.prefix(choices, picks, &f.name);
            if !ok_at(ctx, sh, &r, i) {
                return false;
            }
            let r = r.unwrap();
            if !sh.reachable(rf.as_ref(), &r, i) {
                return false;
            }
            step(ctx, sh, i + 1, choices, picks, r.volume, sink)
        }
        "shell" => {
            // open at each flat face of the body so far (those fitting the face SolidWorks names first)
            let d0 = ctx.design(choices, picks, None);
            if d0["features"].as_array().is_some_and(|out|
                crate::shell_cylinder::shell_cylinder(ctx.feats, out, &f, 1).is_some()) {
                let p2 = picks.with(&format!("shell_cylinder:{}", f.name), json!(true));
                let mut seen = Vec::new();
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                    return true;
                }
            }
            let want = want_face(ctx, &f, &d0).map(|(k, id)| (k, id));
            let faces = ctx.body_faces(&d0);
            let mut flat: Vec<&Value> = faces.iter().filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null())).collect();
            flat.sort_by_key(|x| !fits_face(x, &want, &d0));
            let mut seen = Vec::new();
            for face in flat.into_iter().take(16) {
                let p2 = picks.with(&format!("shell:{}", f.name), json!([face["point"]]));
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                    return true;
                }
            }
            false
        }
        "moveface" => {
            // the faces of the body so far that end up as the part's own faces once moved (a draft: the
            // next arm)
            let (d0, r0) = ctx.prefix(choices, picks, &f.name.clone());
            let faces = ctx.body_faces(&d0);
            let flat: Vec<Value> = faces.into_iter().filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null())).collect();
            let (lo, hi) = r0.as_ref().map_or((None, None), |r| (r.lo, r.hi));
            let v0 = r0.as_ref().and_then(|r| r.volume);
            let mut seen: Vec<GeoKey> = Vec::new();
            let options = if f.move_selection.is_empty() {
                face_moves(&f, &flat, lo, hi)
            } else {
                move_face_candidates(&f, ctx.feats, &d0, &flat)
            };
            for opt in options.into_iter().take(8) {
                let p2 = picks.with(&format!("{}:{}", f.kind, f.name), opt);
                let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                if !ok_at(ctx, sh, &r, i) {
                    continue;
                }
                let r = r.unwrap();
                if !sh.reachable(rf.as_ref(), &r, i) {
                    continue;
                }
                if let (Some(v0), Some(v)) = (v0, r.volume) {
                    if v0 != 0.0 && (v - v0).abs() <= SAME * v0.max(1.0) {
                        continue; // it changed nothing: not those faces
                    }
                }
                let key = geometry_key(&r);
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                if step(ctx, sh, i + 1, choices, &p2, r.volume, sink) {
                    return true;
                }
            }
            false
        }
        "draft" => {
            if let Some(d) = &f.draft_record {
                // The record gives the whole draft. Its faces are only looked up when the
                // recorded point is not on the body.
                let mut seen = Vec::new();
                let p2 = picks.with(&format!("draft:{}", f.name), json!([d.points, d.origin, d.pull]));
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                    return true;
                }
                if seen.is_empty() {
                    let (prefix, _) = ctx.prefix(choices, picks, &f.name);
                    let faces = ctx.body_faces(&prefix);
                    for opt in recorded_draft_faces(d, ctx.feats, &prefix, &faces) {
                        let p2 = picks.with(&format!("draft:{}", f.name), opt);
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
                return false;
            }
            if f.draft_selection.is_some() {
                let (prefix, _) = ctx.prefix(choices, picks, &f.name);
                let faces = ctx.body_faces(&prefix);
                let mut seen = Vec::new();
                for opt in planar_draft_candidates(&f, ctx.feats, &prefix, &faces) {
                    let p2 = picks.with(&format!("draft:{}", f.name), opt);
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            // a draft of one face: each flat face of the body so far that meets another flat face
            // at a right angle, tilted about where they meet (the other its neutral plane), pulled
            // either way along the neutral face's normal; first the faces square to the largest
            // flat face (a plate's sides, the faces sketch entities swept, as SolidWorks names
            // both)
            let d0 = ctx.design(choices, picks, None);
            let faces = fillets::body_faces(&d0, ctx.ev);
            let edges = ctx.ev.edges(&d0).and_then(|v| v.as_array().cloned()).unwrap_or_default();
            let meet: HashSet<(String, String)> = edges
                .iter()
                .filter_map(|e| {
                    let p = fillets::split(e.get("name").and_then(Value::as_str)?);
                    (p.len() == 2).then(|| (p[0].clone(), p[1].clone()))
                })
                .collect();
            let flat: Vec<(&str, [f64; 3], &Value, f64)> = faces
                .iter()
                .filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null()))
                .map(|x| (x["name"].as_str().unwrap_or(""), v3(&x["plane_normal"]), &x["point"], x["area"].as_f64().unwrap_or(0.0)))
                .collect();
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let big = flat.iter().max_by(|a, b| a.3.total_cmp(&b.3)).map(|x| x.1);
            let square = |a: [f64; 3]| big.is_some_and(|n| dot(a, n).abs() < 1e-6);
            let mut pairs: Vec<(bool, usize, usize)> = Vec::new();
            for (a, n) in flat.iter().enumerate() {
                for (c, t) in flat.iter().enumerate() {
                    let beside = meet.contains(&(n.0.to_string(), t.0.to_string())) || meet.contains(&(t.0.to_string(), n.0.to_string()));
                    if a != c && beside && dot(n.1, t.1).abs() < 1e-6 {
                        pairs.push((!(square(n.1) && square(t.1)), a, c));
                    }
                }
            }
            pairs.sort_by_key(|p| p.0); // stable
            let mut seen = Vec::new();
            for (_, a, c) in pairs.into_iter().take(16) {
                let (n, t) = (&flat[a], &flat[c]);
                for s in [1.0, -1.0] {
                    let pull: Vec<f64> = n.1.iter().map(|x| round(s * x, 12)).collect();
                    let p2 = picks.with(&format!("draft:{}", f.name), json!({"origin": n.2, "normal": n.1, "face": t.2, "pull": pull}));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "sheetconvert" => {
            // a solid made sheet metal, its faces first cut open along its rip sketches: its
            // bends' edges as SolidWorks names them, or where they weren't read a flat face of it,
            // largest first, with each straight sharp edge it has with another flat face a bend
            // (the faces beyond them its flanges); the sheet inside the solid's faces or outside
            let rip_key = format!("rips:{}", f.name);
            let with_rips;
            let picks: &Picks = if !f.rips.is_empty() && picks.get(&rip_key).is_none() {
                let d = ctx.design(choices, picks, None);
                let faces = fillets::body_faces(&d, ctx.ev);
                let edges = ctx.ev.edges(&d).and_then(|v| v.as_array().cloned()).unwrap_or_default();
                with_rips = picks.with(&rip_key, rip_faces(&d, &faces, &edges, &f.rips));
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    eprintln!("trace: {}: rips {}", f.name, with_rips.get(&rip_key).cloned().unwrap_or_default());
                }
                &with_rips
            } else {
                picks
            };
            let d0 = ctx.design(choices, picks, None);
            let faces = fillets::body_faces(&d0, ctx.ev);
            let edges = ctx.ev.edges(&d0).and_then(|v| v.as_array().cloned()).unwrap_or_default();
            let flat: HashMap<&str, [f64; 3]> = faces
                .iter()
                .filter(|x| x.get("plane_normal").is_some_and(|n| !n.is_null()))
                .map(|x| (x["name"].as_str().unwrap_or(""), v3(&x["plane_normal"])))
                .collect();
            let mut by_area: Vec<&Value> = faces.iter().filter(|x| flat.contains_key(x["name"].as_str().unwrap_or(""))).collect();
            by_area.sort_by(|a, b| b["area"].as_f64().unwrap_or(0.0).total_cmp(&a["area"].as_f64().unwrap_or(0.0)));
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let mut seen = Vec::new();
            if !f.edges.is_empty() {
                // its bends' edges as SolidWorks names them, found as a fillet's are; the sheet is
                // every face the bends join to the face it is followed out from
                let mut d = d0.clone();
                if let Some(o) = d.as_object_mut() {
                    o.remove("pending");
                }
                let known = picks.known.clone();
                let mut cands = fillets::candidates(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()), &[]);
                if cands.is_empty() {
                    // (one of them, or a face SolidWorks names, gone: as a fillet's)
                    cands = fillets::candidates_less_one(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()));
                }
                // (a bend runs between two flat faces: no set with an edge of a roll)
                cands.retain(|(es, _)| es.iter().all(|e| fillets::split(&e.1).iter().all(|n| flat.contains_key(n.as_str()))));
                // (and each bend its own edge)
                cands.retain(|(es, _)| es.iter().map(|e| &e.1).collect::<HashSet<_>>().len() == es.len());
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    eprintln!("trace: {}: {} edge sets for its {} bends", f.name, cands.len(), f.edges.len());
                    for (es, _) in &cands {
                        eprintln!("trace:   {}", es.iter().map(|e| e.1.as_str()).collect::<Vec<_>>().join(" ; "));
                    }
                }
                let point: HashMap<&str, &Value> = faces.iter().map(|x| (x["name"].as_str().unwrap_or(""), &x["point"])).collect();
                // the same solid the other way round (the plate on the far side of the solid, its
                // flanges towards the near one) has the same volume, area and box: told apart by
                // its centre of mass, and the one whose flat faces lie in planes the part has
                // faces in is tried first, the others after it, fewest planes missed first
                let mut later: Vec<(usize, Picks, Option<Eval>)> = Vec::new();
                let mut seen_at: Vec<([i64; 3], Vec<GeoKey>)> = Vec::new();
                let mut go = |ctx: &mut Ctx, p2: Picks, r: Option<Eval>, sink: &mut Sink| {
                    let com = r.as_ref().and_then(|e| e.com).map_or([0; 3], |c| c.map(|x| (x * 100.0).round() as i64));
                    let k = seen_at.iter().position(|(c, _)| (0..3).all(|j| (c[j] - com[j]).abs() <= 1)).unwrap_or_else(|| {
                        seen_at.push((com, Vec::new()));
                        seen_at.len() - 1
                    });
                    go_on(ctx, sh, i, choices, p2, r, &mut seen_at[k].1, true, sink)
                };
                for (es, amaps) in cands.into_iter().take(MAX_FILLET_CHOICES) {
                    // the face most of its bends stand on (the sheet is followed out from there:
                    // from a flange instead, a seam can close a ring)
                    let mut count: HashMap<String, usize> = HashMap::new();
                    for e in &es {
                        for n in fillets::split(&e.1) {
                            *count.entry(n).or_default() += 1;
                        }
                    }
                    let Some(face) = count.iter().filter(|(n, _)| point.contains_key(n.as_str())).max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0))).and_then(|(n, _)| point.get(n.as_str()).copied()) else { continue };
                    let bends: Vec<Value> = es.iter().map(|e| e.0.clone()).collect();
                    let amaps = Rc::new(amaps);
                    for dir in ["inside", "outside"] {
                        let mut p2 = picks.with(&format!("convert:{}", f.name), json!({"face": face, "bends": bends, "direction": dir}));
                        p2.known = Some(amaps.clone());
                        let (d, r) = ctx.prefix(choices, &p2, &f.name.clone());
                        if r.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                            continue;
                        }
                        match planes_missed(ctx, &d) {
                            0 => {
                                if go(ctx, p2, r, sink) {
                                    return true;
                                }
                            }
                            m => later.push((m, p2, r)),
                        }
                    }
                }
                later.sort_by_key(|x| x.0); // stable
                for (_, p2, r) in later {
                    if go(ctx, p2, r, sink) {
                        return true;
                    }
                }
                return false;
            }
            // its bends not read: a body bent already (its bends rounded, as an imported sheet's)
            // taken as it is, at the part's sheet metal settings. Where SolidCraft keeps only some
            // of it so (a tenth of the body or more gone: panels it can't follow out to, which
            // SolidWorks keeps), that comes last, after the faces and bends below
            let p2 = picks.with(&format!("convert:{}", f.name), json!({"recognize": true}));
            let (_d, r) = ctx.prefix(choices, &p2, &f.name.clone());
            let lost = matches!((r.as_ref().and_then(|e| e.volume), vol), (Some(a), Some(b)) if a < 0.9 * b);
            let mut later = None;
            if lost {
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    eprintln!("trace: {}: taken as it is, it keeps {:?} of {:?} mm3: tried last", f.name, r.as_ref().and_then(|e| e.volume), vol);
                }
                later = Some((p2, r));
            } else if go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink) {
                return true;
            }
            for face in by_area.into_iter().take(4) {
                let fname = face["name"].as_str().unwrap_or("");
                let mut bends: Vec<Value> = Vec::new();
                for e in &edges {
                    let p = fillets::split(e.get("name").and_then(Value::as_str).unwrap_or(""));
                    if p.len() != 2 || !p.iter().any(|x| x == fname) {
                        continue;
                    }
                    let other = if p[0] == fname { &p[1] } else { &p[0] };
                    let (Some(n0), Some(n1)) = (flat.get(fname), flat.get(other.as_str())) else { continue };
                    let (a, b) = (v3(&e["start"]), v3(&e["end"]));
                    let chord = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
                    let len = e["length"].as_f64().unwrap_or(0.0);
                    if (chord - len).abs() <= 1e-6 * len.max(1.0) && dot(*n0, *n1).abs() < 1.0 - 1e-9 {
                        bends.push(e["mid"].clone());
                    }
                }
                if bends.is_empty() {
                    continue;
                }
                if std::env::var_os("SW2SC_TRACE").is_some() {
                    eprintln!("trace: {}: fixed {fname} at {}, bends {}", f.name, face["point"], Value::Array(bends.clone()));
                }
                for dir in ["inside", "outside"] {
                    let p2 = picks.with(&format!("convert:{}", f.name), json!({"face": face["point"], "bends": bends, "direction": dir}));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            if let Some((p2, r)) = later {
                return go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink);
            }
            false
        }
        "sheetbase" | "sheettab" => {
            // a tab that would go before the solid copy, past rounds made on the copy: as a block
            // after them first (before them its corners are new ones for the rounds, which then
            // mostly fail, and slowly)
            let mut as_block = false;
            if f.kind == "sheettab" && picks.v.contains_key(&format!("early:{}", f.name)) && !ctx.late() {
                let copied = sh.order[..i].iter().rposition(|x| picks.get(&format!("solid:{}", x.name)).is_some_and(|v| !v.is_null()));
                if copied.is_some_and(|k| sh.order[k..i].iter().any(|x| x.kind == "fillet")) {
                    as_block = true;
                    let p0 = picks.with(&format!("sheet:{}", f.name), json!([]));
                    if tab_as_block(ctx, sh, i, choices, &p0, sink) {
                        return true;
                    }
                }
            }
            // a plate: its thickness to either side of the sketch; an open contour: its depth one
            // way, the other or both ways, with the sheet on either side of the chain or across it
            let closed = ctx
                .by_fname(f.profile.as_deref().unwrap_or(""))
                .and_then(|x| x.sketch.as_ref())
                .is_some_and(|sk| !design::profile_loops(sk).is_empty());
            let mut options: Vec<Value> = Vec::new();
            if f.kind == "sheettab" {
                options.push(json!([]));
                // outlines on faces of their own (in one plane): a tab for each, where SolidCraft
                // found one of them off the face it took for them all
                if ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|x| x.sketch.as_ref()).is_some_and(|sk| design::profile_loops(sk).len() > 1) {
                    let p1 = picks.with(&format!("sheet:{}", f.name), json!([]));
                    let (_d, r) = ctx.prefix(choices, &p1, &f.name);
                    if r.is_some_and(|e| e.errors.iter().any(|m| m.contains("must touch or overlap the outline"))) {
                        options.push(json!(["split"]));
                    }
                }
            } else if closed {
                options.extend([json!([false]), json!([true]), json!([false, "all"]), json!([true, "all"])]);
            } else {
                for ext in ["symmetric", "positive", "negative", "symmetric_each"] {
                    for side in ["side1", "side2", "center"] {
                        options.push(json!([ext, side]));
                    }
                }
            }
            // the sheet's thickness as read first, then the other one the file states (a match
            // keeps the thickness it was built with)
            let ri = ctx.feats.iter().position(|x| x.kind == "sheetrule");
            let thick0 = ri.and_then(|r| ctx.feats[r].thin_mm);
            let mut thicks = vec![thick0];
            if f.kind == "sheetbase" {
                if let Some(alt) = ri.and_then(|r| ctx.feats[r].alt_thin_mm) {
                    thicks.push(Some(alt));
                }
            }
            // a tab whose sketch, moved along its plane, has more of its lines on edges of the
            // part's own solid than where it is (the origin the file gives a sketch on a face can
            // be off along the face, and the tab may still build there, on the wrong end of a
            // wall): moved there first
            if f.kind == "sheettab" && !ctx.late() {
                let prof = f.profile.clone().unwrap_or_default();
                let k = ctx.planes.get(&prof).copied().unwrap_or(0);
                let (here, moves) = tab_shifts(ctx, &prof, k);
                let mut seen = Vec::new();
                for (s, _) in moves.into_iter().filter(|(_, n)| *n > here) {
                    for o in &options {
                        let p2 = picks.with(&format!("sheet:{}", f.name), o.clone()).with(&format!("shift:{prof}"), json!(s));
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
            }
            for t in thicks {
                if let Some(r) = ri {
                    ctx.feats[r].thin_mm = t;
                }
                // a plate on either side of its sketch has the same volume: first the one whose
                // box shares more of its sides with the part's, then the one with fewer of its
                // flat faces in planes the part has no face in, facing the same way (a plate with
                // walls folded up all round shares no side with the part's box either way, and the
                // wrong one builds until a tab misses its wall by the sheet's thickness)
                let rf = ctx.rf.clone();
                let mut ranked: Vec<((std::cmp::Reverse<usize>, usize), Picks)> = options
                    .iter()
                    .map(|o| {
                        let p2 = picks.with(&format!("sheet:{}", f.name), o.clone());
                        let (d, r) = ctx.prefix(choices, &p2, &f.name);
                        let missed = match &r {
                            Some(e) if f.kind == "sheetbase" && e.errors.is_empty() => planes_missed(ctx, &d),
                            _ => 0,
                        };
                        ((std::cmp::Reverse(box_sides_shared(rf.as_ref(), r.as_ref())), missed), p2)
                    })
                    .collect();
                ranked.sort_by_key(|(s, _)| *s); // stable
                let mut seen = Vec::new();
                for (_s, p2) in ranked {
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            if let Some(r) = ri {
                ctx.feats[r].thin_mm = thick0;
            }
            // a tab filling where a cut took a bend away, on past the bend: SolidCraft has no flat
            // pattern for it; as a block as thick as the sheet on a solid copy of it. The same for
            // one that was put before the solid copy and builds nothing there (it fills what a
            // cut on the copy takes away)
            if f.kind == "sheettab" && !as_block && !ctx.late() {
                let p0 = picks.with(&format!("sheet:{}", f.name), json!([]));
                let (_d, r0) = ctx.prefix(choices, &p0, &f.name);
                let moved = picks.v.contains_key(&format!("early:{}", f.name));
                if r0.is_some_and(|e| !e.errors.is_empty() && (moved || e.errors.iter().any(|m| m.contains("not supported yet: a tab that fills where a cut took a bend away")))) {
                    if tab_as_block(ctx, sh, i, choices, &p0, sink) {
                        return true;
                    }
                }
            }
            // a tab that doesn't build on the plane the search gave its sketch (a plane turned
            // half round comes late in the search's plane sets, and a tab a cut later trims
            // reaches past the part's box on the right one): its sketch's other planes, here
            if f.kind == "sheettab" && !ctx.late() {
                let prof = f.profile.clone().unwrap_or_default();
                let n = ctx.by_fname(&prof).and_then(|x| x.sketch.as_ref()).map_or(1, |s| s.planes.len());
                let kept = ctx.planes.get(&prof).copied();
                let p0 = picks.with(&format!("sheet:{}", f.name), json!([]));
                let (_d, r0) = ctx.prefix(choices, &p0, &f.name);
                if r0.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                    let mut seen = Vec::new();
                    for k in (0..n).filter(|k| Some(*k) != kept && (kept.is_some() || *k != 0)) {
                        ctx.planes.insert(prof.clone(), k);
                        let (_d, r) = ctx.prefix(choices, &p0, &f.name);
                        if r.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                            continue;
                        }
                        if go_on(ctx, sh, i, choices, p0.clone(), r, &mut seen, true, sink) {
                            return true;
                        }
                        if ctx.late() {
                            break;
                        }
                    }
                    // nor there: the sketch moved in its plane, so that its lines lie on edges
                    // of the part's own solid (the origin the file gives a sketch on a face can be
                    // off along the face)
                    for k in 0..n {
                        if ctx.late() {
                            break;
                        }
                        ctx.planes.insert(prof.clone(), k);
                        for (s, _) in tab_shifts(ctx, &prof, k).1 {
                            let p1 = p0.with(&format!("shift:{prof}"), json!(s));
                            let (_d, r) = ctx.prefix(choices, &p1, &f.name);
                            if r.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                                continue;
                            }
                            if go_on(ctx, sh, i, choices, p1, r, &mut seen, true, sink) {
                                return true;
                            }
                            if ctx.late() {
                                break;
                            }
                        }
                    }
                    match kept {
                        Some(k) => ctx.planes.insert(prof, k),
                        None => ctx.planes.remove(&prof),
                    };
                    // nor on any of them, the bend in its way: as a block too
                    if seen.is_empty() && r0.is_some_and(|e| e.errors.iter().any(|m| m.contains("the tab reaches into a bend"))) && tab_as_block(ctx, sh, i, choices, &p0, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "sheetfold" => {
            // a sketched bend: its sketch on each of its planes whose line lies on a face of the
            // sheet (the search's plane sets leave it out); then the way it folds, the side that
            // stays and where the line sits in the bend, those that leave the solid sharing more
            // sides of the part's box first
            let mut options: Vec<Value> = Vec::new();
            for pos in ["centerline", "start", "end", "mould"] {
                for stays in ["left", "right"] {
                    for flip in [false, true] {
                        options.push(json!([pos, stays, flip]));
                    }
                }
            }
            let rf = ctx.rf.clone();
            let prof = f.profile.clone().unwrap_or_default();
            let n_planes = ctx.by_fname(&prof).and_then(|x| x.sketch.as_ref()).map_or(1, |s| s.planes.len().max(1));
            let kept = ctx.planes.get(&prof).copied();
            let mut seen = Vec::new();
            for k in 0..n_planes {
                ctx.planes.insert(prof.clone(), k);
                // a line on no face of the sheet (the sketch on another plane) is so every way
                let (_d, r0) = ctx.prefix(choices, &picks.with(&format!("fold:{}", f.name), options[0].clone()), &f.name);
                if r0.as_ref().is_none_or(|e| e.errors.iter().any(|m| m.contains("must lie on a flat face"))) {

                    continue;
                }
                // (a wall folded up or down shares the same sides where its height is cut later:
                // then the one that reaches less past the part's box)
                let mut ranked: Vec<((std::cmp::Reverse<usize>, i64), Picks)> = options
                    .iter()
                    .map(|o| {
                        let p2 = picks.with(&format!("fold:{}", f.name), o.clone());
                        let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                        let r = r.filter(|e| e.errors.is_empty());
                        let s = if r.is_some() { box_sides_shared(rf.as_ref(), r.as_ref()) } else { 0 };
                        ((std::cmp::Reverse(s), reach_past(rf.as_ref(), r.as_ref())), p2)
                    })
                    .collect();
                ranked.sort_by_key(|(s, _)| *s); // stable
                for (_s, p2) in ranked {
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
                if ctx.late() {
                    break;
                }
            }
            match kept {
                Some(k) => ctx.planes.insert(prof, k),
                None => ctx.planes.remove(&prof),
            };
            false
        }
        "loft" | "loftcut" => {
            // (ruled from section to section where the guides run so, following the guides as
            // rails, then without them)
            let mut built = false;
            for way in ["ruled", "rails", "plain"] {
                if way != "plain" && f.guides.is_empty() { continue; }
                if way == "ruled" && f.sections.len() < 3 { continue; }
                let p2 = picks.with(&format!("loft:{}", f.name), json!(way));
                let mut seen = Vec::new();
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) { return true; }
                built |= !seen.is_empty();
            }
            // it never built: its sections may be on other frames the file gives their
            // sketches, tried together here before the outer search gets to them
            let retry = format!("plane_retry:{}", f.name);
            if built || picks.get(&retry).is_some() { return false; }
            let own: Vec<(String, usize)> = f.sections.iter()
                .filter(|s| !sh.order[..i].iter().any(|x| x.profile.as_ref() == Some(*s)))
                .filter_map(|s| ctx.by_fname(s).and_then(|x| x.sketch.as_ref()).map(|sk| (s.clone(), sk.planes.len().max(1))))
                .collect();
            let before: Vec<Option<usize>> = own.iter().map(|(s, _)| ctx.planes.get(s).copied()).collect();
            for set in Product::new(own.iter().map(|x| x.1).collect()).take(64) {
                if ctx.late() { break; }
                for ((s, _), &k) in own.iter().zip(&set) { ctx.planes.insert(s.clone(), k); }
                let way = if f.guides.is_empty() { "plain" } else { "rails" };
                let p2 = picks.with(&retry, json!(set.clone())).with(&format!("loft:{}", f.name), json!(way));
                let found = try_pick(ctx, sh, i, choices, p2, &mut Vec::new(), true, sink);
                for ((s, _), old) in own.iter().zip(&before) {
                    if let Some(old) = old { ctx.planes.insert(s.clone(), *old); } else { ctx.planes.remove(s); }
                }
                if found { return true; }
            }
            false
        }
        "sweep" | "sweepcut" => {
            if f.helix.is_some() {
                // Opposite hands can share volume, area and bounds. Keep each until the shape gate.
                for (sign, clockwise) in [(-1, false), (-1, true), (1, false), (1, true)] {
                    if ctx.late() { return false; }
                    let p2 = picks.with(&format!("helix:{}", f.name), json!([sign, clockwise]));
                    if try_pick(ctx, sh, i, choices, p2, &mut Vec::new(), true, sink) { return true; }
                }
                return false;
            }
            let mut seen = Vec::new();
            // (merged into the body it touches, then as a body of its own)
            for apart in [false, true] {
                if apart && (f.kind != "sweep" || i == 0) { break; }
                for swap in [false, true] {
                    let mut p2 = picks.with(&format!("swap:{}", f.name), json!(swap));
                    if apart { p2 = p2.with(&format!("apart:{}", f.name), json!(true)); }
                    // (the two ways have one volume and box, told apart by their area alone)
                    let mut own = Vec::new();
                    if try_pick(ctx, sh, i, choices, p2, if apart { &mut own } else { &mut seen }, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "deletebody" => {
            // the bodies so far, each one removed (delete), or all but one (keep)
            let Some(prev) = i.checked_sub(1).map(|k| sh.order[k].name.clone()) else { return false };
            let (_d, r0) = ctx.prefix(choices, picks, &prev);
            let names: Vec<String> = r0.map(|e| e.names).unwrap_or_default();
            let mut sets: Vec<Vec<String>> = names.iter().map(|n| vec![n.clone()]).collect();
            if names.len() > 2 {
                sets.extend(names.iter().map(|k| names.iter().filter(|n| *n != k).cloned().collect()));
            }
            // (then the pieces a split or surface cut left, all of them: one cut can leave several)
            let offcuts: Vec<String> = names.iter().filter(|n| n.contains("(1)")).cloned().collect();
            if offcuts.len() > 1 && !sets.contains(&offcuts) {
                sets.push(offcuts);
            }
            let mut seen = Vec::new();
            for s in sets {
                let p2 = picks.with(&format!("delete:{}", f.name), json!(s));
                if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                    return true;
                }
            }
            false
        }
        "combine" => {
            // as many bodies as there are so far: all of them, joined, or all the others cut from
            // one (as SolidWorks said, where that is read)
            let Some(prev) = i.checked_sub(1).map(|k| sh.order[k].name.clone()) else { return false };
            let (_d, r0) = ctx.prefix(choices, picks, &prev);
            let names: Vec<String> = r0.map(|e| e.names).unwrap_or_default();
            if names.len() < 2 || names.len() != f.combine_bodies.len() {
                return false;
            }
            let mut seen = Vec::new();
            for op in ["join", "cut"].into_iter().filter(|op| f.combine.is_none_or(|said| said == *op)) {
                for target in names.iter().take(if op == "join" { 1 } else { names.len() }) {
                    let tools: Vec<&String> = names.iter().filter(|n| *n != target).collect();
                    let p2 = picks.with(&format!("combine:{}", f.name), json!({"target": target, "tools": tools, "op": op}));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "thicken" => {
            // a closed surface's volume taken out of a solid, or added to it: each body there is
            // so far (up to the surface imported before it) as the one it works on, each other as
            // the surface
            let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
            let Some(upto) = ctx.feats[..at].iter().rev().find(|x| x.kind != "absorbed" && x.kind != "sketch" && x.kind != "plane").map(|x| x.name.clone()) else {
                return false;
            };
            let (_d, r0) = ctx.prefix(choices, picks, &upto);
            let names: Vec<String> = r0.map(|e| e.names).unwrap_or_default();
            let mut seen = Vec::new();
            for op in ["cut", "join"] {
                for target in &names {
                    for tool in names.iter().filter(|n| *n != target) {
                        let p2 = picks.with(&format!("thicken:{}", f.name), json!({"target": target, "tool": tool, "op": op}));
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        "scale" => {
            // about the origin, the centre of mass or the middle of the box of the solid so far
            let mut origins: Vec<Value> = vec![json!([0.0, 0.0, 0.0])];
            // every body so far is scaled
            let mut bodies: Vec<String> = Vec::new();
            // (the feature before it: an imported body is none of the search's own steps)
            let prev = ctx.feats.iter().position(|x| x.name == f.name).and_then(|at| at.checked_sub(1)).map(|at| ctx.feats[at].name.clone());
            if let Some(prev) = prev {
                if let (_, Some(r0)) = ctx.prefix(choices, picks, &prev) {
                    bodies = r0.names.clone();
                    if let Some(c) = r0.com {
                        origins.push(json!(c));
                    }
                    if let (Some(lo), Some(hi)) = (r0.lo, r0.hi) {
                        origins.push(json!([0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0)));
                    }
                }
            }
            let mut seen: Vec<GeoKey> = Vec::new();
            let mut boxes: Vec<Vec<i64>> = Vec::new();
            for o in origins {
                let p2 = picks.with(&format!("scale:{}", f.name), o).with(&format!("scalebodies:{}", f.name), json!(bodies));
                let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                if !ok_at(ctx, sh, &r, i) {
                    continue;
                }
                let r = r.unwrap();
                if !sh.reachable(rf.as_ref(), &r, i) {
                    continue;
                }
                let bx: Vec<i64> = r.lo.iter().flat_map(|a| a.iter().map(|x| k6(Some(*x)))).collect();
                let key = geometry_key(&r);
                if seen.iter().zip(&boxes).any(|(s, b)| *s == key && *b == bx) {
                    continue;
                }
                seen.push(key);
                boxes.push(bx);
                if step(ctx, sh, i + 1, choices, &p2, r.volume, sink) {
                    return true;
                }
            }
            false
        }
        "rib" => {
            // which way the wall fills, and whether the ends run on to the body; which side of its
            // sketch it lies on only where its record doesn't say, or doesn't fit the plane tried
            let mut seen = Vec::new();
            let mut built = false;
            for side in [None, Some(0), Some(1), Some(-1)] {
                if (side.is_none() && f.rib.is_none()) || (side.is_some() && f.rib.is_some() && built) {
                    continue;
                }
                // (a drafted wall may lean either way: its record doesn't say)
                let leans: &[bool] = if f.draft_deg.is_some() { &[false, true] } else { &[false] };
                let ways = [(false, true), (true, true), (false, false), (true, false)];
                for ((flip, extend), lean) in leans.iter().flat_map(|&n| ways.map(move |w| (w, n))) {
                    let p2 = picks.with(&format!("rib:{}", f.name), json!([flip, extend, side, lean]));
                    let (d, r) = ctx.prefix(choices, &p2, &f.name);
                    if !d["features"].as_array().is_some_and(|a| a.iter().any(|g| g["name"] == json!(f.name))) {
                        break;
                    }
                    built = true;
                    // (a rib that adds nothing isn't one)
                    if r.as_ref().and_then(|e| e.volume).zip(vol).is_some_and(|(now, before)| now <= before * (1.0 + 1e-9)) {
                        continue;
                    }
                    if go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "dome" => {
            // on a flat face (the area decides its radius)
            let d0 = ctx.design(choices, picks, None);
            let faces = ctx.body_faces(&d0);
            let mut seen = Vec::new();
            for face in &faces {
                let Some(n) = face.get("plane_normal").filter(|n| !n.is_null()) else { continue };
                let n = v3(n);
                let c = face["centroid"].clone();
                let r = (face["area"].as_f64().unwrap_or(0.0) / std::f64::consts::PI).sqrt();
                for sgn in [1.0, -1.0] {
                    let nn = [sgn * n[0], sgn * n[1], sgn * n[2]];
                    let p2 = picks.with(&format!("dome:{}", f.name), json!([c, nn, r]));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "pattern" => {
            let solid: Vec<&Feature> = sh.order[..i].iter().filter(|x| ["boss", "cut", "revolve", "revcut", "hole", "fillet", "chamfer"].contains(&x.kind.as_str())).collect();
            let last_boss = solid.iter().enumerate().filter(|(_, x)| x.kind == "boss" || x.kind == "revolve").map(|(k, _)| k).max().unwrap_or(0);
            let names = |s: &[&Feature]| s.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
            let sets = [names(&solid[solid.len().saturating_sub(1)..]), names(&solid[(last_boss + 1).min(solid.len())..]), names(&solid[last_boss.min(solid.len())..])];
            let mut whats: Vec<Vec<String>> = Vec::new();
            for (k, s) in sets.iter().enumerate() {
                if !s.is_empty() && !sets[..k].contains(s) {
                    whats.push(s.clone());
                }
            }
            // then an earlier cut or hole of its own (two patterns, each of one of two holes), the
            // last four, and those cuts and holes without the rounds between them
            let after: Vec<&Feature> = solid[(last_boss + 1).min(solid.len())..].iter().copied().filter(|x| ["cut", "revcut", "hole"].contains(&x.kind.as_str())).collect();
            let mut more: Vec<Vec<String>> = after.iter().rev().take(4).map(|x| vec![x.name.clone()]).collect();
            if after.len() > 1 {
                more.push(names(&after));
            }
            for s in more {
                if !whats.contains(&s) {
                    whats.push(s);
                }
            }
            // right after a mirror: what it mirrors and the mirror with it first (a cut on one
            // side, mirrored to the other, then the pair repeated)
            if let (Some(m), Some(first)) = (i.checked_sub(1).map(|k| &sh.order[k]).filter(|x| x.kind == "mirror"), whats.first().cloned()) {
                let mut s = first;
                s.push(m.name.clone());
                whats.insert(0, s);
            }
            // what its record says it repeats comes before all of them
            if let Some(s) = sources(&f, &sh.order[..i]) {
                // (a mirror or pattern among them repeats what it copies with it)
                let all = with_originals(&s, &sh.order[..i]);
                whats.retain(|w| *w != s && *w != all);
                whats.insert(0, s.clone());
                if all != s {
                    whats.insert(0, all);
                }
            }
            let pt = &f.pattern;
            let num = |k: &str| pt.get(k).and_then(Value::as_f64);
            let mut pats: Vec<Value> = Vec::new();
            if pt.get("kind").and_then(Value::as_str) == Some("linear") {
                let all_axes: [[f64; 3]; 6] = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
                // a row of holes or cut-outs lies in the plane of the sketch they're cut from: the
                // axes along its normal are left out (all of them where the plane isn't known)
                let normal: Option<[f64; 3]> = whats.first().and_then(|w| w.iter().rev().find(|s| ctx.by_fname(s).is_some_and(|x| x.profile.is_some())).or(w.last())).and_then(|seed| {
                    let sf = ctx.by_fname(seed)?;
                    let sk_f = ctx.by_fname(sf.profile.as_deref()?)?;
                    let sk = sk_f.sketch.as_ref()?;
                    let pl = sk.planes.get(ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len().saturating_sub(1)))?;
                    Some(pl.0 .0[2])
                });
                let axes: Vec<[f64; 3]> = all_axes
                    .iter()
                    .copied()
                    .filter(|a| normal.is_none_or(|n| (a[0] * n[0] + a[1] * n[1] + a[2] * n[2]).abs() < 0.5))
                    .collect();
                let mut axes: Vec<[f64; 3]> = if axes.is_empty() { all_axes.to_vec() } else { axes };
                // a cut repeated through the part's depth runs along that normal: those last
                axes.extend(all_axes.iter().filter(|a| !axes.contains(a)).copied().collect::<Vec<_>>());
                // a curve-driven pattern along one straight line: that line's way, either way
                let axes: Vec<[f64; 3]> = match &f.path {
                    Some(path) => ctx
                        .by_fname(path)
                        .and_then(|x| x.sketch.as_ref())
                        .map(|sk| crate::features::straight_pattern_directions(sk, ctx.planes.get(path).copied().unwrap_or(0)))
                        .unwrap_or_default(),
                    None => axes,
                };
                let int_repr = |x: f64| format!("{}", x.trunc() as i64);
                let mut both_ways: Vec<Value> = Vec::new();
                for &a in &axes {
                    let p = json!({"type": "rectangular", "dir1": a, "count1": int_repr(num("count1").unwrap_or(0.0)), "spacing1": repr(num("spacing1").unwrap_or(0.0))});
                    if num("count2").is_some_and(|c| c != 0.0) && num("spacing2").is_some_and(|s| s != 0.0) {
                        for &a2 in &axes {
                            // across the first direction, or back along it (a row both ways from
                            // the seed: seen on hole rows in sheet metal parts), that after all
                            // the grids, so a grid comes first where both change the solid as much
                            let d = a[0] * a2[0] + a[1] * a2[1] + a[2] * a2[2];
                            if d.abs() < 1e-9 || (d + 1.0).abs() < 1e-9 {
                                let mut q = p.clone();
                                q["dir2"] = json!(a2);
                                q["count2"] = json!(int_repr(num("count2").unwrap()));
                                q["spacing2"] = json!(repr(num("spacing2").unwrap()));
                                if d.abs() < 1e-9 { pats.push(q) } else { both_ways.push(q) }
                            }
                        }
                    } else {
                        pats.push(p);
                    }
                }
                pats.extend(both_ways);
                // Keep the existing choices first. A common recorded source
                // frame adds at most two directions and their reverses.
                let frame = source_pattern_axes(&f, ctx.feats, &sh.order[..i], &ctx.planes);
                let in_axes = |a: &[f64; 3]| axes.iter().any(|b| same_pattern_axis(a, b));
                let mut back = Vec::new();
                for &a in &frame {
                    let p = json!({"type": "rectangular", "dir1": a, "count1": int_repr(num("count1").unwrap_or(0.0)), "spacing1": repr(num("spacing1").unwrap_or(0.0))});
                    if num("count2").is_some_and(|c| c != 0.0) && num("spacing2").is_some_and(|s| s != 0.0) {
                        for &a2 in &frame {
                            if in_axes(&a) && in_axes(&a2) { continue; }
                            let d = dot(&a, &a2);
                            if d.abs() < 1e-9 || (d + 1.0).abs() < 1e-9 {
                                let mut q = p.clone();
                                q["dir2"] = json!(a2);
                                q["count2"] = json!(int_repr(num("count2").unwrap()));
                                q["spacing2"] = json!(repr(num("spacing2").unwrap()));
                                if d.abs() < 1e-9 { pats.push(q) } else { back.push(q) }
                            }
                        }
                    } else if !in_axes(&a) {
                        pats.push(p);
                    }
                }
                pats.extend(back);
                // (the copies the file leaves out, those within the counts)
                let (n1, n2) = (num("count1").unwrap_or(0.0), num("count2").unwrap_or(1.0).max(1.0));
                let skip: Vec<Value> = skipped(&f).into_iter().filter(|(i, j)| (*i as f64) < n1 && (*j as f64) < n2).map(|(i, j)| json!([[0, i, j]])).collect();
                if !skip.is_empty() {
                    for p in pats.iter_mut() {
                        p["skip"] = json!(skip);
                    }
                }
                // (each set of copies once)
                let mut at: Vec<Vec<[i64; 3]>> = Vec::new();
                pats.retain(|p| match design::copies_at(p) {
                    Some(c) if at.contains(&c) => false,
                    Some(c) => {
                        at.push(c);
                        true
                    }
                    None => true,
                });
            } else if pt.get("kind").and_then(Value::as_str) == Some("path") {
                // Each disconnected component is a separate candidate chain. The pattern record
                // names the sketch but SolidWorks' path feature selects only one component.
                let chains = f.path.as_ref().and_then(|path| ctx.by_fname(path)).and_then(|x| x.sketch.as_ref())
                    .map(|sk| curve_pattern_paths(sk, num("count1").unwrap_or(0.0), num("spacing1").unwrap_or(0.0))).unwrap_or_default();
                for (chain, spacing) in chains {
                    for (flip, orientation) in [(false, "path"), (true, "path"), (false, "identical"), (true, "identical")] {
                        let mut p = json!({"type": "path", "count": format!("{}", num("count1").unwrap_or(0.0).trunc() as i64),
                                           "spacing": repr(spacing), "from_seed": true, "follow_frame": true, "orientation": orientation,
                                           "path_curves": chain});
                        if flip { p["flip"] = json!(true); }
                        pats.push(p);
                    }
                }
            } else {
                let d0 = ctx.design(choices, picks, None);
                let faces = ctx.body_faces(&d0);
                let mut lines: Vec<([f64; 3], [f64; 3])> =
                    faces.iter().filter_map(|c| c.get("cylinder").filter(|v| !v.is_null()).map(|cy| (v3(&cy["origin"]), v3(&cy["axis"])))).collect();
                lines.extend([([0.0; 3], [1.0, 0.0, 0.0]), ([0.0; 3], [0.0, 1.0, 0.0]), ([0.0; 3], [0.0, 0.0, 1.0])]);
                let n = num("count1").unwrap_or(0.0).trunc() as i64;
                let ang = num("angle").unwrap_or(0.0);
                let mut totals = vec![ang];
                if ang * (n - 1) as f64 <= 360.0 && n > 1 && ang < 360.0 {
                    totals.push(ang * (n - 1) as f64);
                }
                for (o, a) in &lines {
                    for tot in &totals {
                        let pc = json!({"type": "circular", "origin": o.map(|c| round(c, 9)), "axis": a.map(|c| round(c, 12)), "count": n.to_string(), "angle": format!("{} deg", g(*tot))});
                        if !pats.contains(&pc) {
                            pats.push(pc);
                        }
                    }
                }
                // (and with the copies the file leaves out, after them: such a record in a
                // circular pattern was seen where all the copies are there)
                let skip: Vec<Value> = skipped(&f).into_iter().filter(|(i, _)| *i < n).map(|(i, _)| json!([[0, i, 0]])).collect();
                if !skip.is_empty() {
                    let with: Vec<Value> = pats.iter().map(|p| {
                        let mut q = p.clone();
                        q["skip"] = json!(skip);
                        q
                    }).collect();
                    pats.extend(with);
                }
            }
            // a pattern whose copies leave the solid as it was has missed (a row across the
            // part, off its side): the others first, those whose copies change the most first (a
            // row both ways along the part before one way and off it), and the first that
            // changes nothing only when none built
            let mut seen = Vec::new();
            let mut unchanged: Option<(Picks, Option<Eval>)> = None;
            let mut solid_later: Vec<Picks> = Vec::new();
            // as its record places it, before the ways that are only tried
            let recorded = recorded_patterns(&f);
            let tiers = [&recorded, &pats];
            for (pats, what) in tiers.iter().filter(|t| !t.is_empty()).flat_map(|t| whats.iter().map(move |w| (*t, w))) {
                let mut built: Vec<(f64, Picks, Option<Eval>, bool)> = Vec::new();
                // (a row of cuts longer than the body it cuts has most of its copies off it)
                let cuts = what.iter().all(|w| sh.order[..i].iter().any(|x| x.name == *w && ["cut", "revcut", "hole"].contains(&x.kind.as_str())));
                let body = if cuts && i > 0 { ctx.prefix(choices, picks, &sh.order[i - 1].name).1 } else { None };
                // (rounds repeated with the rest take long, most of all where they fail: the rows
                // told apart without them)
                let round = |w: &String| sh.order[..i].iter().any(|x| x.name == *w && (x.kind == "fillet" || x.kind == "chamfer"));
                let rounds = what.iter().any(round) && !what.iter().all(round);
                let own_rounds = format!("rounds:{}", f.name);
                for p in pats.iter().take(if pats.first().is_some_and(|p| p["type"] == "path") { 64 } else { 40 }) {
                    let p2 = picks.with(&format!("pattern:{}", f.name), json!([p, what]));
                    let p2 = if rounds { p2.with(&own_rounds, json!("none")) } else { p2 };
                    let (mut p2, mut r) = copies_that_add(ctx, choices, p2, &f.name);
                    if let Some(p3) = on_solid(ctx, &f, &p2, &r) {
                        solid_later.push(p3);
                    }
                    // a row both ways SolidCraft fails on: as two rows
                    let back = (0..3).map(|k| p["dir1"][k].as_f64().unwrap_or(0.0) * p["dir2"][k].as_f64().unwrap_or(0.0)).sum::<f64>() < -0.5;
                    if back && r.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                        let (p3, r3) = copies_that_add(ctx, choices, p2.with(&format!("split:{}", f.name), json!(true)), &f.name);
                        if r3.as_ref().is_some_and(|e| e.errors.is_empty()) {
                            (p2, r) = (p3, r3);
                        }
                    }
                    let change = match (vol, r.as_ref().filter(|e| e.errors.is_empty())) {
                        (Some(vol), Some(e)) => (e.volume.unwrap_or(0.0) - vol).abs(),
                        _ => f64::INFINITY,
                    };
                    if change <= SAME * vol.unwrap_or(0.0).max(1.0) {
                        if unchanged.is_none() {
                            unchanged = Some((p2, r));
                        }
                        continue;
                    }
                    built.push((change, p2, r, row_outgrows(p, body.as_ref())));
                }
                // (copies past the part's box after all that stay within it)
                built.sort_by_cached_key(|b| (b.3, reach_past(rf.as_ref(), b.2.as_ref()) > 50, std::cmp::Reverse((b.0.min(1e12) * 1e3) as i64)));
                // of the ways a record leaves open (which way round), the one whose copies have
                // the most edges the part itself has, first
                if (std::ptr::eq(pats, &recorded) || built.iter().any(|b| b.1.get(&format!("pattern:{}", f.name)).is_some_and(|p| p[0]["type"] == "path"))) && built.len() > 1 {
                    load_ref_edges(ctx);
                    let own = edge_places(ctx.ref_edges.as_deref().unwrap_or(&[]), &ctx.ref_edge_lengths);
                    built.sort_by_cached_key(|b| {
                        let d = ctx.design(choices, &b.1, Some(&f.name));
                        let all = ctx.ev.edges(&d).and_then(|v| v.as_array().cloned()).unwrap_or_default();
                        let (edges, lengths) = reference_edge_data(&all);
                        std::cmp::Reverse(edges_in_common(&edge_places(&edges, &lengths), &own))
                    });
                }
                if ctx.by_surfaces && built.len() > 1 {
                    built.sort_by_cached_key(|b| {
                        let d = ctx.design(choices, &b.1, Some(&f.name));
                        surfaces_off(ctx, &d)
                    });
                    built.truncate(BY_SURFACES_WAYS);
                }
                for (_, p2, r, _) in built {
                    if !rounds {
                        if go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink) {
                            return true;
                        }
                        continue;
                    }
                    if r.is_none_or(|e| !e.errors.is_empty()) {
                        continue;
                    }
                    // with them, by SolidCraft's own pattern, or put down on the copies after it
                    // (on sheet metal that first: there the pattern fails on them, and slowly)
                    let sheet = ctx.feats.iter().any(|x| x.kind == "sheetrule");
                    for how in if sheet { ["own", "with"] } else { ["with", "own"] } {
                        let p1 = if how == "with" { p2.with(&own_rounds, Value::Null) } else { p2.with(&own_rounds, json!(how)) };
                        let r1 = ctx.prefix(choices, &p1, &f.name).1;
                        if r1.as_ref().is_none_or(|e| !e.errors.is_empty()) {
                            continue;
                        }
                        if go_on(ctx, sh, i, choices, p1, r1, &mut seen, true, sink) {
                            return true;
                        }
                        break;
                    }
                }
            }
            // (copies of cuts SolidCraft refused on the sheet: on a solid copy of it)
            for p3 in solid_later {
                if try_pick(ctx, sh, i, choices, p3, &mut seen, true, sink) {
                    return true;
                }
                if ctx.late() {
                    break;
                }
            }
            if seen.is_empty() {
                if let Some((p2, r)) = unchanged {
                    return go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink);
                }
            }
            false
        }
        "thread" => {
            if let Some(form) = crate::thread_profiles::profile(ctx.feats, &f) {
                // Opposite hands can have equal mass properties.
                let face = [0,1,2].map(|k| form.origin[k]+form.inward[k]*0.1);
                let start = [0,1,2].map(|k| form.origin[k]+form.inward[k]*0.001);
                let diameter = f.thread.get("diameter").and_then(Value::as_f64).unwrap_or(0.0);
                let d0 = ctx.design(choices, picks, None);
                let bore = ctx.body_faces(&d0).iter().any(|face| {
                    face.get("cylinder").filter(|c| !c.is_null()).is_some_and(|c| {
                        form.cuts_bore(diameter, c["radius"].as_f64().unwrap_or(0.0), v3(&c["axis"]), v3(&face["centroid"]))
                    })
                });
                // a bore already there takes the source's form as it is; otherwise the blind
                // bore before the thread is extended to carry it
                for (hand, as_drawn) in [("right", true), ("left", true), ("right", false), ("left", false)] {
                    if as_drawn && !bore {
                        continue;
                    }
                    let pick = if as_drawn { json!([face, start, hand, "bore"]) } else { json!([face, start, hand]) };
                    let p2 = picks.with(&format!("thread:{}", f.name), pick);
                    if try_pick(ctx, sh, i, choices, p2, &mut Vec::new(), true, sink) {
                        return true;
                    }
                }
            }
            // on a cylinder of the body so far about its size, from either end
            let d0 = ctx.design(choices, picks, None);
            let faces = ctx.body_faces(&d0);
            let r_major = f.thread.get("diameter").and_then(Value::as_f64).unwrap_or(0.0) / 2.0;
            let mut seen = Vec::new();
            for face in &faces {
                let Some(cyl) = face.get("cylinder").filter(|c| !c.is_null()) else { continue };
                let rad = cyl["radius"].as_f64().unwrap_or(0.0);
                if !(0.7 * r_major <= rad && rad <= 1.05 * r_major) {
                    continue;
                }
                let (ax, c, pt) = (v3(&cyl["axis"]), v3(&face["centroid"]), v3(&face["point"]));
                let h = face["area"].as_f64().unwrap_or(0.0) / (2.0 * std::f64::consts::PI * rad);
                let along: f64 = (0..3).map(|k| (pt[k] - c[k]) * ax[k]).sum();
                let rim = [0, 1, 2].map(|k| pt[k] - along * ax[k]);
                for sgn in [1.0, -1.0] {
                    let start = [0, 1, 2].map(|k| rim[k] + sgn * (h / 2.0 - 1e-3) * ax[k]);
                    let p2 = picks.with(&format!("thread:{}", f.name), json!([pt, start]));
                    if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            false
        }
        "mirror" => {
            let whats = mirror_targets(&f, &sh.order[..i]);
            let planes = mirror_planes(ctx, &f, choices, picks);
            let mut seen = Vec::new();
            // a mirror that leaves the solid as it was has missed (the wrong features, or the
            // plane they are symmetric about): the others first
            let mut unchanged: Option<(Picks, Option<Eval>)> = None;
            for what in &whats {
                for plane in &planes {
                    let p2 = picks.with(&format!("mirror:{}", f.name), json!([plane, what]));
                    let (p2, r) = copies_that_add(ctx, choices, p2, &f.name);
                    if let (Some(vol), Some(e)) = (vol, r.as_ref().filter(|e| e.errors.is_empty())) {
                        if (e.volume.unwrap_or(0.0) - vol).abs() <= SAME * vol.max(1.0) {
                            if unchanged.is_none() {
                                unchanged = Some((p2, r));
                            }
                            continue;
                        }
                    }
                    if go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink) {
                        return true;
                    }
                }
            }
            if seen.is_empty() {
                if let Some((p2, r)) = unchanged {
                    return go_on(ctx, sh, i, choices, p2, r, &mut seen, true, sink);
                }
            }
            false
        }
        "split" => {
            // each tool it may be (the planes its record names, else each straight line of its
            // sketch), keeping both pieces, the first or the second
            let mut tools: Vec<Value> = Vec::new();
            // (a record's origin may be given in the model's axes or in the plane's own)
            for ([x, y, n], t) in &f.mirror_planes {
                let turned = [0, 1, 2].map(|i| t[0] * x[i] + t[1] * y[i] + t[2] * n[i]);
                for o in [*t, turned] {
                    let o = o.map(|c| round(c * 1000.0, 9) + 0.0);
                    let pl = json!({"origin": o, "x_dir": x.map(|c| round(c, 12)), "y_dir": y.map(|c| round(c, 12))});
                    let tl = json!({"plane": pl});
                    if !tools.contains(&tl) {
                        tools.push(tl);
                    }
                }
            }
            if f.mirror_face.is_some() {
                tools.extend(split_face_tools(ctx, &f, choices, picks));
            }
            if let Some(sk) = f.profile.as_deref().and_then(|p| ctx.by_fname(p)).and_then(|x| x.sketch.clone()) {
                if f.split_chain {
                    let chain = crate::features::split_curve_chain(&sk);
                    if chain.len() > 1 {
                        tools.push(json!({"line": chain[0], "curves": &chain[1..]}));
                    }
                } else {
                    let curves = crate::features::split_curve_ids(&sk);
                    tools.extend(curves.iter().map(|curve| json!({"line": curve})));
                    // two separate lines: split by one, keep a piece, split that by the other
                    if curves.len() == 2 && curves.iter().all(|c| c.starts_with('l')) {
                        for (a, b) in [(0, 1), (1, 0)] {
                            tools.extend([0, 1].map(|k| json!({"line": curves[a], "first_keep": k, "then": curves[b]})));
                        }
                    }
                }
            }
            // the first body, or where bosses were kept apart, each of theirs
            let mut bodies: Vec<Option<String>> = vec![None];
            if let Some(prev) = i.checked_sub(1).map(|k| sh.order[k].name.clone()) {
                let d = ctx.design(choices, picks, Some(&prev));
                let named = d["features"].as_array().into_iter().flatten().filter_map(|g| g["body_names"][0].as_str());
                bodies.extend(named.skip(1).map(|n| Some(n.to_string())));
            }
            let mut seen = Vec::new();
            for body in &bodies {
                for tool in &tools {
                    for keep in [Value::Null, json!(0), json!(1)] {
                        let pick = match body { Some(b) => json!([tool, keep, b]), None => json!([tool, keep]) };
                        let p2 = picks.with(&format!("split:{}", f.name), pick);
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        "surfcut" => {
            // the splits are deterministic (one per sheet); the pieces all stay for the delete
            let (_d, r) = ctx.prefix(choices, picks, &f.name.clone());
            if !ok_at(ctx, sh, &r, i) {
                return false;
            }
            let r = r.unwrap();
            if !sh.reachable(ctx.rf.as_ref(), &r, i) {
                return false;
            }
            step(ctx, sh, i + 1, choices, picks, r.volume, sink)
        }
        "hole" => {
            // blind or through all, drilled one way or the other, at which of its sketch's points
            let mut seen: Vec<GeoKey> = Vec::new();
            if !f.points3d.is_empty() {
                // 3D-placed: each point's axis is the solid's own (no point sets to choose)
                for (a, c) in [(false, false), (false, true), (true, false), (true, true)] {
                    if a && !f.hole.contains_key("depth") && !seen.is_empty() {
                        return false;
                    }
                    let p2 = picks.with(&format!("hole:{}", f.name), json!([a, c]));
                    let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                    if !ok_at(ctx, sh, &r, i) {
                        continue;
                    }
                    let r = r.unwrap();
                    if let Some(vol) = vol {
                        if r.volume.unwrap_or(0.0) >= vol - SAME * vol.max(1.0) {
                            continue;
                        }
                    }
                    let key = geometry_key(&r);
                    if seen.contains(&key) {
                        continue;
                    }
                    seen.push(key);
                    if step(ctx, sh, i + 1, choices, &p2, r.volume, sink) {
                        return true;
                    }
                }
                return false;
            }
            let sk = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|x| x.sketch.clone()).unwrap();
            let mut ids: Vec<u32> = sk.points.keys().copied().collect();
            ids.sort();
            // (points in one place are one point, with the flags of all of them: a placement point
            // and the end of a line placing it lie on each other; one with a flag that no line
            // ends on stands for them, else one with a flag)
            let mut uniq: Vec<((i64, i64), Vec<(u32, Option<u8>)>)> = Vec::new();
            for pid in ids {
                let (u, v) = sk.points[&pid];
                let key = ((round(u, 9) * 1e9).round() as i64, (round(v, 9) * 1e9).round() as i64);
                let fl = sk.point_flags.get(&pid).copied();
                match uniq.iter_mut().find(|x| x.0 == key) {
                    Some(x) => x.1.push((pid, fl)),
                    None => uniq.push((key, vec![(pid, fl)])),
                }
            }
            let keep: BTreeSet<u32> = uniq.iter().map(|x| x.1[0].0).collect();
            let ends: BTreeSet<u32> = sk.lines.iter().flat_map(|l| [l.0, l.1]).collect();
            let flagged = |p: &&(u32, Option<u8>)| p.1.is_some_and(|f| f != 0);
            let stands = |ps: &[(u32, Option<u8>)]| ps.iter().filter(flagged).find(|p| !ends.contains(&p.0)).or_else(|| ps.iter().find(flagged)).map_or(ps[0].0, |p| p.0);
            let with = |want: &[u8]| uniq.iter().filter(|x| x.1.iter().any(|(_, f)| f.is_some_and(|f| want.contains(&f)))).map(|x| stands(&x.1)).collect::<BTreeSet<_>>();
            // Start with the recorded placements, including points whose flags exceed 2.
            // A single flagged point can otherwise lead the search through a complete tree
            // of partial hole sets before it tries the full placement set.
            let mut cands = hole_point_sets(&sk);
            for candidate in [with(&[2]), with(&[1, 2]), with(&[1]), keep.clone()] {
                if !cands.contains(&candidate) { cands.push(candidate); }
            }
            let mut sets: Vec<BTreeSet<u32>> = Vec::new();
            for (k, s) in cands.iter().enumerate() {
                if !s.is_empty() && !cands[..k].contains(s) {
                    sets.push(s.clone());
                }
            }
            // a hole on a 3D sketch's point is drilled into the face the point lies on, whatever
            // plane the sketch is given (SolidCraft's single hole): each point alone first, with an
            // axis for the direction (one that leaves the face is turned into it; one along the
            // face is refused)
            let mut combos: Vec<(bool, bool, BTreeSet<u32>, Option<[i64; 3]>)> = Vec::new();
            if sk.planes.first().is_some_and(|p| p.1.starts_with("a 3D sketch")) {
                for p in &keep {
                    for ax in [[1, 0, 0], [0, 1, 0], [0, 0, 1]] {
                        combos.push((false, false, BTreeSet::from([*p]), Some(ax)));
                    }
                }
            }

            for s in &sets {
                for (a, c) in [(false, false), (false, true), (true, false), (true, true)] {
                    combos.push((a, c, s.clone(), None));
                }
            }
            // where the part's own solid has holes of its size square to the sketch's plane that
            // its points miss, by a move along the plane (the origin the file gives a sketch on
            // a face can be off along the face): moved onto them first
            let prof = f.profile.clone().unwrap_or_default();
            let k = ctx.planes.get(&prof).copied().unwrap_or(0);
            let r = f.hole.get("diameter").and_then(Value::as_f64).map(|d| d / 2.0);
            let mut moves: Vec<Option<[f64; 2]>> = match r {
                Some(r) if !ctx.late() => hole_shifts(ctx, &prof, k, r).into_iter().map(Some).collect(),
                _ => vec![],
            };
            moves.push(None);
            'moves: for mv in moves {
                let base = match mv {
                    Some(d) => picks.with(&format!("shift:{prof}"), json!(d)),
                    None => picks.clone(),
                };
                let mut seen: Vec<GeoKey> = Vec::new();
                for (a, c, s, ax) in combos.iter().cloned() {
                    {
                        if ax.is_none() && a && !f.hole.contains_key("depth") && !seen.is_empty() {
                            continue 'moves; // (the Python's break leaves the hole's loop)
                        }
                        let mut p2 = base.with(&format!("hole:{}", f.name), json!([a, c])).with(&format!("holepts:{}", f.name), json!(s));
                        if let Some(ax) = ax {
                            p2 = p2.with(&format!("holedir:{}", f.name), json!(ax));
                        }
                        let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                        if !ok_at(ctx, sh, &r, i) {
                            continue;
                        }
                        let r = r.unwrap();
                        if let Some(vol) = vol {
                            if r.volume.unwrap_or(0.0) >= vol - SAME * vol.max(1.0) {
                                continue;
                            }
                        }
                        let key = geometry_key(&r);
                        if seen.contains(&key) {
                            continue;
                        }
                        seen.push(key);
                        if step(ctx, sh, i + 1, choices, &p2, r.volume, sink) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        "sheetclose" => {
            // a closed corner: the bends meeting at the corners, all of them or each alone, butt
            // or one flange over the other, either one covering
            let mut d = ctx.raw_design(choices, picks, None);
            let pending = d.as_object_mut().and_then(|o| o.remove("pending"));
            if pending.as_ref().and_then(Value::as_str) != Some(f.name.as_str()) {
                return false;
            }
            let pairs = sheet_close_pairs(ctx, &d);
            let mut sets: Vec<Vec<(String, String)>> = Vec::new();
            // all corners, each bend edge once (nearest pairs first)
            let mut used: Vec<&String> = Vec::new();
            let all: Vec<(String, String)> = pairs
                .iter()
                .filter(|(a, b)| {
                    let free = !used.contains(&a) && !used.contains(&b);
                    if free {
                        used.push(a);
                        used.push(b);
                    }
                    free
                })
                .cloned()
                .collect();
            if !all.is_empty() {
                sets.push(all);
            }
            for p in pairs.iter().take(8) {
                if !sets.contains(&vec![p.clone()]) {
                    sets.push(vec![p.clone()]);
                }
            }
            let mut seen = Vec::new();
            for s in &sets {
                for kind in ["butt", "full_overlap"] {
                    for swap in [false, true] {
                        let v: Vec<Value> = s.iter().map(|(a, b)| if swap { json!([b, a]) } else { json!([a, b]) }).collect();
                        let p2 = picks.with(&f.name, json!(v)).with(&format!("closekind:{}", f.name), json!(kind));
                        if try_pick(ctx, sh, i, choices, p2, &mut seen, true, sink) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        _ => {
            // a fillet or chamfer: each edge set that fits, both sides for a one-sided chamfer
            let mut d = ctx.raw_design(choices, picks, None);
            let pending = d.as_object_mut().and_then(|o| o.remove("pending"));
            if pending.as_ref().and_then(Value::as_str) != Some(f.name.as_str()) {
                return false;
            }
            // A round taller than its circular boss can meet the boss's base. Try the
            // source-linked radial section once before enumerating ordinary fillet edges.
            if f.kind == "fillet" && !f.full_round && i > 0 && i + 1 == sh.order.len()
                && sh.order[i-1].kind == "boss"
                && sh.order[i-1].depth_mm.zip(f.radius_mm).is_some_and(|(h,r)| 0.0 < h && h < r) {
                let p2 = picks.with(&format!("round_boss:{}", f.name), json!(true));
                let candidate = ctx.raw_design(choices, &p2, None);
                if candidate.get("pending").is_none() && try_pick(ctx, sh, i, choices, p2, &mut Vec::new(), true, sink) {
                    return true;
                }
            }
            let known = picks.known.clone();
            let mut cands = if f.kind == "sheetedge" {
                sheet_edge_candidates(ctx, &d, &f)
            } else if f.kind == "sheetcorner" {
                sheet_corner_candidates(ctx, &d)
            } else {
                load_ref_edges(ctx);
                fillets::candidates(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()), ctx.ref_edges.as_deref().unwrap_or(&[]))
            };
            if cands.is_empty() && (f.kind == "fillet" || f.kind == "chamfer") {
                // none: one of the edges SolidWorks names may be gone before the fillet (a corner
                // a cut took off whole); a chamfer's the same (a sheet's corners broken flat)
                cands = fillets::candidates_less_one(&d, &f, ctx.feats, ctx.ev, known.as_deref().map(|v| v.as_slice()));
                // every edge it names is one a round before it names too: that one took them, and
                // this one does nothing (kept, suppressed)
                let pair = |e: &crate::features::Edge| if (e.0.fid, e.0.v) <= (e.1.fid, e.1.v) { (e.0, e.1) } else { (e.1, e.0) };
                let at = ctx.feats.iter().position(|x| x.name == f.name).unwrap_or(0);
                let taken = !f.edges.is_empty()
                    && f.edges.iter().all(|e| ctx.feats[..at].iter().any(|g| (g.kind == "fillet" || g.kind == "chamfer") && g.edges.iter().any(|h| pair(h) == pair(e))));
                if cands.is_empty() && taken {
                    cands.push((vec![], vec![]));
                }
                if ctx.feats.iter().any(|x| x.kind == "sheetrule") {
                    // a fillet in sheet metal whose edges match none of the design's: mostly the
                    // sheet's corners, tried as a break corner's are (after at most half the
                    // choices left to the sets above)
                    let corners = sheet_corner_candidates(ctx, &d);
                    if !corners.is_empty() {
                        cands.truncate(MAX_FILLET_CHOICES / 2);
                    }
                    for c in corners {
                        if !cands.iter().any(|x| x.0 == c.0) {
                            cands.push(c);
                        }
                    }
                }
            }
            if cands.len() > 1 && (f.kind == "fillet" || f.kind == "chamfer") {
                load_ref_edges(ctx);
                fillets::rounded_first(&mut cands, ctx.ref_edges.as_deref().unwrap_or(&[]));
            }
            if f.kind == "chamfer" && ctx.feats.iter().any(|x| x.kind == "chamfer" && !x.own_faces.is_empty()) {
                by_own_faces(ctx, &d, &f, &mut cands);
            }
            // an edge flange: where its bend starts on the edge, and which way it bends
            let mut opts: Vec<Option<Value>> = vec![None];
            if f.kind == "sheetedge" {
                opts = ["inside", "material_outside", "outside"].iter().flat_map(|p| [false, true].map(|fl| Some(json!([p, fl])))).collect();
            }
            let rf0 = ctx.rf.clone();
            let mut solid_later: Vec<Picks> = Vec::new();
            if ctx.left_out.iter().any(|x| x.0 == f.name) {
                // SolidCraft can't build it: kept suppressed, on the edges that fit best
                cands.retain(|c| !c.0.is_empty());
                let sets = cands.iter().take(fillets::choice_limit(&f)).map(|c| {
                    let mut once: IndexMap<String, Value> = IndexMap::new();
                    c.0.iter().for_each(|(mid, name)| { once.insert(name.clone(), mid.clone()); });
                    json!({"edges": once.values().collect::<Vec<_>>(), "edge_names": once.keys().map(|n| fillets::unmarked_name(n)).collect::<Vec<_>>()})
                }).collect();
                ctx.left_out_sets.insert(f.name.clone(), sets);
                for (edges, amaps) in cands.into_iter().take(1) {
                    let mut p2 = picks.with(&f.name, edges_value(&edges)).with(&format!("leave:{}", f.name), json!(true));
                    p2.known = Some(Rc::new(amaps));
                    if step(ctx, sh, i + 1, choices, &p2, vol, sink) {
                        return true;
                    }
                }
                return false;
            }
            for (edges, amaps) in cands.into_iter().take(fillets::choice_limit(&f)) {
                if ctx.late() {
                    return false;
                }
                let amaps = Rc::new(amaps);
                let half = if f.full_round { fillets::full_round_radius(&d, &edges, ctx.ev) } else { None };
                if f.full_round && half.is_none() {
                    continue;
                }
                // an edge flange whose edges end at rounds (where its profile is as wide as the
                // edge, or that isn't known): without a setback SolidCraft runs it on past the
                // round to the sharp corner, with one it stops that far short of the edge's end,
                // so a setback of next to nothing (1e-6 mm) ends it where the edge does. Which end
                // of the edge SolidCraft walks from first isn't known: all its edges one way
                // round, then the other (and each way mixed, for up to 3 edges). SolidWorks cuts
                // no relief there: a tear (none) first, then the rule's relief
                let mut opts = opts.clone();
                if f.kind == "sheetedge" && (1..=3).contains(&edges.len()) {
                    let want: Vec<f64> = f.hole.get("edge_lengths").and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(Value::as_f64).collect());
                    let lens: HashMap<String, f64> = ctx.ev.edges(&d).and_then(|a| a.as_array().cloned()).unwrap_or_default().iter()
                        .filter_map(|e| Some((e["name"].as_str()?.to_string(), e["length"].as_f64()?)))
                        .collect();
                    let ends: HashMap<String, ([f64; 3], [f64; 3])> = ctx.ev.edges(&d).and_then(|a| a.as_array().cloned()).unwrap_or_default().iter()
                        .filter_map(|e| Some((e["name"].as_str()?.to_string(), (v3(&e["start"]), v3(&e["end"])))))
                        .collect();
                    let mut backs: Vec<(f64, f64)> = Vec::new();
                    for (k, e) in edges.iter().enumerate() {
                        // its profile on the edge: set back as far as the profile's ends are from
                        // the edge's
                        if let Some((s, t)) = f.hole.get("profile_bases").and_then(|b| ends.get(&e.1).and_then(|(s, t)| base_setbacks(b, *s, *t))) {
                            let r6 = |x: f64| (x * 1e6).round() / 1e6;
                            backs.push((r6(s), r6(t)));
                            continue;
                        }
                        let fits = match (want.get(k), lens.get(&e.1)) {
                            (Some(w), Some(l)) => (l - w).abs() <= 0.5f64.max(w * 1e-3),
                            _ => true,
                        };
                        let round = |s: f64| if s > 0.0 { 1e-6 } else { 0.0 };
                        // a profile narrower than the edge: the flange set back as far from each
                        // of its ends (SolidWorks draws it on the edge, centred)
                        let width = f.hole.get("profile_widths").and_then(|a| a.get(k)).and_then(Value::as_f64);
                        if let (Some(w), Some(l)) = (width, lens.get(&e.1)) {
                            if l - w > 0.01 {
                                let s = ((l - w) / 2.0 * 1e6).round() / 1e6;
                                backs.push((s, s));
                                continue;
                            }
                        }
                        backs.push(if fits { edge_setbacks(ctx, &d, &e.1).map_or((0.0, 0.0), |(s, e)| (round(s), round(e))) } else { (0.0, 0.0) });
                    }
                    if backs.iter().any(|b| b.0 > 0.0 || b.1 > 0.0) {
                        // (all one way round first, then all the other, then the mixed ones)
                        let all = (1u32 << backs.len()) - 1;
                        let mut ways: Vec<Value> = Vec::new();
                        for mask in [0, all].into_iter().chain(1..all) {
                            let w: Vec<Value> = backs.iter().enumerate().map(|(k, b)| if mask >> k & 1 == 1 { json!([b.1, b.0]) } else { json!([b.0, b.1]) }).collect();
                            let w = json!(w);
                            if !ways.contains(&w) {
                                ways.push(w);
                            }
                        }
                        opts = opts
                            .iter()
                            .flat_map(|o| {
                                let o = o.clone().unwrap_or(json!([]));
                                ways.iter().flat_map(move |w| ["tear", ""].map(|r| Some(json!([o[0], o[1], w, r]))))
                            })
                            .collect();
                    }
                }
                let mut tries: Vec<Picks> = ways_for(&f, 1e-6)
                    .into_iter()
                    .flat_map(|way| opts.iter().map(move |o| (way, o.clone())))
                    .map(|((flip, angled), opt)| {
                        let mut p2 = picks.with(&f.name, edges_value(&edges)).with(&format!("flip:{}", f.name), json!(flip));
                        if angled {
                            p2 = p2.with(&format!("angled:{}", f.name), json!(true));
                        }
                        if let Some(half) = half {
                            p2 = p2.with(&format!("round:{}", f.name), json!(half));
                        }
                        if let Some(o) = opt {
                            p2 = p2.with(&format!("edgeopt:{}", f.name), o);
                        }
                        p2.known = Some(amaps.clone());
                        p2
                    })
                    .collect();
                // a chamfer of two unlike sides whose edges need them the other way round from one
                // another: that first, where the part's surfaces show it
                if let Some((first, mixed)) = tries.first().cloned().zip(mixed_flips(ctx, choices, picks, &f, &edges, &amaps)) {
                    tries.insert(0, first.with(&format!("flip:{}", f.name), mixed));
                }
                if f.kind == "sheetedge" && f.hole.contains_key("offset_mm") {
                    // an offset KeyWords shows (D6): each choice with it first, then without (the
                    // dimension may stay listed with the option off)
                    tries = tries.iter().map(|p| p.with(&format!("edgeoff:{}", f.name), json!(true))).chain(tries.iter().cloned()).collect();
                }
                if f.kind == "sheetedge" && f.depth_mm.is_none() {
                    // a flange made up to a vertex or a face, no height shown: built 10 and 20 high,
                    // each side of its box that moves with the height gives the height that puts
                    // that side where the part's is
                    let mut measured = Vec::new();
                    for p2 in &tries {
                        let at = |h: f64, ctx: &mut Ctx| {
                            let p = p2.with(&format!("edgeh:{}", f.name), json!(h));
                            let r = ctx.prefix(choices, &p, &f.name).1;
                            r.filter(|e| e.errors.is_empty()).and_then(|e| Some((e.lo?, e.hi?)))
                        };
                        // (higher where 10 is below the least height the bend takes)
                        let Some((h1, (lo1, hi1), (lo2, hi2))) = [10.0, 30.0].into_iter().find_map(|h| Some((h, at(h, ctx)?, at(h + 10.0, ctx)?))) else { continue };
                        let (Some(rlo), Some(rhi)) = (rf0.as_ref().and_then(|e| e.lo), rf0.as_ref().and_then(|e| e.hi)) else { continue };
                        let mut hs: Vec<f64> = Vec::new();
                        for k in 0..3 {
                            for (a, b, want) in [(lo1[k], lo2[k], rlo[k]), (hi1[k], hi2[k], rhi[k])] {
                                let rate = (b - a) / 10.0;
                                if rate.abs() > 0.05 {
                                    let h = h1 + (want - a) / rate;
                                    if h > 0.0 && !hs.iter().any(|x| (x - h).abs() < 1e-6) {
                                        hs.push(h);
                                    }
                                }
                            }
                        }
                        for h in hs {
                            measured.push(p2.with(&format!("edgeh:{}", f.name), json!((h * 1e6).round() / 1e6)));
                        }
                    }
                    tries = measured;
                }
                if f.kind == "sheetedge" {
                    // a flange's bend inside or outside the sheet, up or down: first the ones whose
                    // box shares more of its sides with the part's
                    let mut ranked: Vec<(usize, usize, Picks)> = tries
                        .into_iter()
                        .map(|p2| {
                            let (_d, r) = ctx.prefix(choices, &p2, &f.name);
                            (box_sides_shared(rf0.as_ref(), r.as_ref()), 0, p2)
                        })
                        .collect();
                    // (where more than one shares the most, which can't tell a flange's sides apart,
                    // those whose flat faces lie in fewer planes the part has no face in first: the
                    // material inside or outside the edge leaves a wall in a plane of its own)
                    let best = ranked.iter().map(|x| x.0).max().unwrap_or(0);
                    let tied = ranked.iter().filter(|x| x.0 == best).count();
                    if best > 0 && (2..=8).contains(&tied) {
                        for x in ranked.iter_mut().filter(|x| x.0 == best) {
                            let (d, r) = ctx.prefix(choices, &x.2, &f.name);
                            x.1 = if r.is_some_and(|e| e.errors.is_empty()) { planes_missed(ctx, &d) } else { usize::MAX };
                        }
                    }
                    ranked.sort_by_key(|(s, m, _)| (std::cmp::Reverse(*s), *m)); // stable
                    tries = ranked.into_iter().map(|(_s, _m, p2)| p2).collect();
                }
                // a fillet with several sizes: each way of giving its edges one, after the one size
                let count = edges.iter().map(|e| &e.1).collect::<HashSet<_>>().len();
                let sizes = f.variable_radii_mm.len() + 1;
                // (only while the ways stay few enough to build: a file may name any number of sizes)
                if f.kind == "fillet" && sizes > 1 && (2..=4).contains(&count) && sizes.checked_pow(count as u32).is_some_and(|n| n <= 1024) {
                    let mixed: Vec<Picks> = tries.iter().flat_map(|p| (1..sizes.pow(count as u32)).map(|mut n| {
                        let which: Vec<usize> = (0..count).map(|_| { let k = n % sizes; n /= sizes; k }).collect();
                        p.with(&format!("radii:{}", f.name), json!(which))
                    })).collect();
                    tries.extend(mixed);
                }
                // and first of all, each edge the size of the round the part has beside it
                if f.kind == "fillet" && sizes > 1 {
                    if let Some(which) = sizes_beside(ctx, &f, &edges) {
                        let read: Vec<Picks> = tries.iter().map(|p| p.with(&format!("radii:{}", f.name), json!(which))).collect();
                        tries.splice(0..0, read);
                    }
                }
                // each way again, after itself, with its rounds that run into each other on their own
                if f.kind == "fillet" && !f.full_round && edges.len() > 2 {
                    tries = tries.into_iter().flat_map(|p| {
                        let meet = meeting_pairs(ctx, choices, &p, &f, &edges).map(|pairs| p.with(&format!("meet:{}", f.name), json!(pairs)));
                        std::iter::once(p).chain(meet)
                    }).collect();
                }
                // only the ways that leave the most of a chamfer's own faces where the part has
                // them: two ways can share their volume and area (a corner's two setbacks
                // swapped), and the search seldom comes back this far for the shape check
                if f.kind == "chamfer" && !f.own_faces.is_empty() && tries.len() > 1 && !ctx.by_surfaces {
                    let missed: Vec<Option<usize>> = tries.iter().map(|p| {
                        let (d, r) = ctx.prefix(choices, p, &f.name);
                        r.filter(|r| r.errors.is_empty()).map(|_| {
                            let built = fillets::body_faces(&d, ctx.ev);
                            f.own_faces.iter().filter(|face| !built.iter().any(|b| on_plane(b, face))).count()
                        })
                    }).collect();
                    if let Some(least) = missed.iter().flatten().min().copied() {
                        // (one that doesn't build as it is may still, without the tangent chain)
                        tries = tries.into_iter().zip(missed).filter(|(_, m)| m.is_none_or(|m| m == least)).map(|(p, _)| p).collect();
                    }
                }
                for p2 in tries {
                    if ctx.late() {
                        return false;
                    }
                    // (the whole set on a solid copy of the sheet, once all on the sheet failed)
                    if f.kind == "fillet" {
                        let r_all = ctx.prefix(choices, &p2, &f.name).1;
                        if let Some(p3) = on_solid(ctx, &f, &p2, &r_all) {
                            solid_later.push(p3);
                        }
                    }
                    let (p2, _d, r) = rounds_kept(ctx, choices, p2, &f, &edges);
                    if !ok_at(ctx, sh, &r, i) || !sh.reachable(rf.as_ref(), r.as_ref().unwrap(), i) {
                        continue;
                    }
                    if step(ctx, sh, i + 1, choices, &p2, r.unwrap().volume, sink) {
                        return true;
                    }
                }
            }
            for p3 in solid_later {
                if ctx.late() {
                    return false;
                }
                let (_d, r) = ctx.prefix(choices, &p3, &f.name);
                if !ok_at(ctx, sh, &r, i) || !sh.reachable(rf.as_ref(), r.as_ref().unwrap(), i) {
                    continue;
                }
                if step(ctx, sh, i + 1, choices, &p3, r.unwrap().volume, sink) {
                    return true;
                }
            }
            if f.kind == "fillet" && !picks.v.keys().any(|k| k.starts_with("round_cut:")) {
                let cuts: Vec<String> = sh.order[..i].iter().filter(|x| x.kind == "cut")
                    .filter(|op| op.profile.as_deref().and_then(|p| ctx.by_fname(p)).and_then(|g| g.sketch.as_ref())
                        .and_then(|sk| crate::round_profiles::cut_plan(op, sk, &f)).is_some())
                    .map(|op| op.name.clone()).collect();
                for cut in cuts {
                    let p2 = picks.with(&format!("round_cut:{}", f.name), json!(cut));
                    let (_, r) = ctx.prefix(choices, &p2, &f.name);
                    if ok_at(ctx, sh, &r, i) {
                        if let Some(r) = r {
                            if sh.reachable(ctx.rf.as_ref(), &r, i) &&
                                step(ctx, sh, i + 1, choices, &p2, r.volume, sink) { return true; }
                        }
                    }
                }
            }
            false
        }
    }
}

#[cfg(test)]
mod rebuild_tests {
    use super::*;

    #[test]
    fn a_step_goes_by_all_but_how_the_cuts_before_it_were_made() {
        struct Nothing;
        impl Evaluator for Nothing {
            fn evaluate(&mut self, _: &Value) -> Option<Eval> { None }
            fn edges(&mut self, _: &Value) -> Option<Value> { None }
            fn faces(&mut self, _: &Value) -> Option<Value> { None }
            fn difference_volume(&mut self, _: &Value, _: &Value) -> Option<f64> { None }
            fn now(&self) -> f64 { 0.0 }
        }
        let feature = |kind: &str, name: &str, profile: &str| { let mut f = Feature::new(kind, name, 0, ""); f.profile = Some(profile.into()); f };
        let key = |i: usize, last: &str, plane: (&str, usize), choice: Option<(&str, &str)>, pick: Option<(&str, i64)>, vol: f64| -> Option<String> {
            let order = vec![feature("boss", "Boss", "Sketch1"), feature("cut", "Cut", "Sketch2"), feature(last, "Last", "Sketch3")];
            let mut feats = order.clone();
            let no = || vec![false; 3];
            let sh = Shared { holes_after: vec![None, None, None], flat: no(), order, adds: vec![], likely: vec![], first_scale: 3, cut_after: no(), add_after: no(),
                fold_after: no(), takes_only: no(), move_after: no() };
            let mut ev = Nothing;
            let mut ctx = Ctx {
                name: "test".into(), feats: &mut feats, planes: HashMap::new(),
                constraints: false, dimensions_only: false, ev: &mut ev, placing: None, rf: None, deadline: Rc::new(std::cell::Cell::new(10.0)),
                last_deadline: 10.0, out: Outcome::default(), relax_box: false, box_blocked: false,
                unsupported: HashMap::new(), reach: None, deepest: 0, fails: HashMap::new(),
                reference: json!({}), ref_faces: None, by_surfaces: false, ref_planes: None, dead_ends: HashMap::new(), missed: HashMap::new(), ref_edges: None, ref_edge_lengths: Vec::new(),
                solid: false, solid_wanted: false, first_until: 0.0, deep_at: 0.0, patience: 0.0,
                unclosed: HashSet::new(), by_curves: HashSet::new(), closed: HashSet::new(), hopeless: None,
                left_out: vec![], left_out_sets: HashMap::new(), instead: None, turns: 2, turning: false, flips: MASS_FLIPS, refused: HashSet::new(), refused_until: 0.0, keep_partial: false, best: None,
            };
            ctx.planes = [("Sketch2".to_string(), 0), ("Sketch3".to_string(), 0)].into();
            ctx.planes.insert(plane.0.into(), plane.1);
            let mut choices: Choices = [("Boss", "positive"), ("Cut", "positive")].map(|(k, v)| (k.to_string(), json!([v, null]))).into();
            choices.extend(choice.map(|(k, v)| (k.to_string(), json!([v, null]))));
            let mut picks = Picks::new().with("to:Cut", json!([0, 0, 1]));
            if let Some((k, v)) = pick { picks = picks.with(k, json!(v)); }
            going_on_from(&ctx, &sh, i, &choices, &picks, Some(vol))
        };
        let on = ("Sketch3", 0);
        let same = key(2, "cut", on, None, None, 5.0);
        assert!(same.is_some());
        for alike in [key(2, "cut", on, Some(("Cut", "symmetric")), None, 5.0), key(2, "cut", on, None, Some(("to:Cut", 2)), 5.0),
                      key(2, "cut", on, None, Some(("start:Cut", 1)), 5.0), key(2, "cut", ("Sketch2", 1), None, None, 5.0)] {
            assert_eq!(alike, same);
        }
        for other in [key(2, "cut", on, Some(("Boss", "negative")), None, 5.0), key(2, "cut", on, None, Some(("to:Boss", 1)), 5.0),
                      key(2, "cut", on, None, Some(("drop:Cut", 1)), 5.0), key(2, "cut", on, None, Some(("profile_lines:Sketch3", 1)), 5.0),
                      key(2, "cut", ("Sketch3", 1), None, None, 5.0), key(2, "cut", on, None, None, 5.1), key(1, "cut", on, None, None, 5.0)] {
            assert_ne!(other, same);
        }
        assert!(key(0, "cut", on, None, None, 5.0).is_none());
        assert!(key(2, "mirror", on, None, None, 5.0).is_none()); // it repeats the cut as it was made
    }

    /// Each solid is gone on from once: only how a cut was made is left out.
    #[test]
    fn solids_are_told_apart_by_all_but_their_cuts_settings() {
        let design = json!({"features": [
            {"id": 1, "name": "Sketch1", "type": "sketch", "plane": "XY", "sketch": {"points": [{"pos": [0.0, 1.0]}], "curves": [{"id": "l1"}]}},
            {"id": 3, "name": "Sketch2", "type": "sketch", "plane": "XY", "sketch": {"points": [], "curves": []}},
            {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new", "extent": {"direction": "positive"}},
            {"id": 4, "name": "Cut", "type": "extrude", "sketch": 3, "operation": "cut", "extent": {"direction": "positive"}}]});
        let edges = json!([{"name": "F2:side:l1|F2:top", "mid": [1.0, 2.0, 3.0]}]);
        let same = solid_key(&design, &edges);
        let with = |at: &str, v: Value| { let mut d = design.clone(); *d.pointer_mut(at).unwrap() = v; solid_key(&d, &edges) };
        let edge = |at: &str, v: Value| { let mut e = edges.clone(); *e.pointer_mut(at).unwrap() = v; solid_key(&design, &e) };
        assert_eq!(with("/features/3/extent/direction", json!("symmetric")), same);
        assert_eq!(edge("/0/mid/0", json!(1.0 + 1e-9)), same);
        assert_eq!(with("/features/1/plane", json!("XZ")), same);
        assert_ne!(with("/features/0/plane", json!("XZ")), same);
        assert_ne!(with("/features/2/extent/direction", json!("negative")), same);
        assert_ne!(with("/features/0/sketch/points/0/pos/1", json!(1.5)), same);
        assert_ne!(with("/features/3/id", json!(5)), same);
        assert_ne!(edge("/0/mid/2", json!(3.1)), same);
        let mut deeper = design.clone();
        deeper["params"] = json!([{"name": "Boss_D1", "expr": "5"}]);
        assert_ne!(solid_key(&deeper, &edges), same);
        assert_ne!(edge("/0/name", json!("F2:side:l1|F2:start")), same);
    }

    #[test]
    fn named_planar_end_pairs_use_parallel_faces_and_preserve_offsets() {
        use crate::features::{FaceRef, FRONT};
        let mut source = Feature::new("boss", "Source", 0, "moExtrusion_c"); source.fid = 12;
        let mut profile = Feature::new("sketch", "Profile", 0, "moSketch_c");
        let mut sk = Sketch::new("Profile", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
        profile.sketch = Some(sk);
        let mut f = Feature::new("cut", "Cut", 0, "moCut_c");
        f.profile = Some("Profile".into());
        f.end_type = Some(4);
        f.end_face = Some(FaceRef { side: true, fid: 12, v: 6 });
        let feats = vec![source, profile];
        let design = json!({"features":[{"id":2,"name":"Source","type":"extrude"}]});
        let faces = vec![
            json!({"name":"F2:side:l3","point":[0,0,-7],"plane_normal":[0,0,1]}),
            json!({"name":"F2:side:l6","point":[0,0,-12],"plane_normal":[0,0,-1]}),
            json!({"name":"F9:top","point":[0,0,-2],"plane_normal":[0,0,1]}),
            json!({"name":"F9:top","point":[0,0,-0.5],"plane_normal":[1,0,1]}),
        ];
        let pairs = named_end_pairs(&f, &feats, &design, &faces, &HashMap::new());
        assert_eq!(pairs[0], ("negative", 10.0, -2.0));
        f.end_type = Some(5); f.depth_mm = Some(2.0);
        let pairs = named_end_pairs(&f, &feats, &design, &faces, &HashMap::new());
        assert_eq!(pairs[0], ("negative", 12.0, -2.0));
        assert_eq!(pairs[1], ("negative", 8.0, -2.0));
        f.end_face = None;
        assert!(named_end_pairs(&f, &feats, &design, &faces, &HashMap::new()).is_empty());
    }

    #[test]
    fn projected_ends_filter_before_bound_and_offsets_can_cross_start() {
        use crate::features::{FaceRef, FRONT};
        let mut source = Feature::new("boss", "Source", 0, "moExtrusion_c"); source.fid = 12;
        let mut profile = Feature::new("sketch", "Profile", 0, "moSketch_c");
        let mut sk = Sketch::new("Profile", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
        profile.sketch = Some(sk);
        let mut f = Feature::new("cut", "Cut", 0, "moCut_c");
        f.profile = Some("Profile".into()); f.end_type = Some(5); f.depth_mm = Some(5.0);
        f.end_face = Some(FaceRef { side: true, fid: 12, v: 6 });
        let feats = vec![source, profile];
        let design = json!({"features":[{"id":2,"name":"Source","type":"extrude"}]});
        let mut faces: Vec<Value> = (10..20).map(|i| json!({"name":format!("F2:side:l{i}"),"point":[0,0,i],"plane_normal":[1,0,0]})).collect();
        faces.extend([
            json!({"name":"F2:side:l6","point":[0,0,2],"plane_normal":[0,0,1]}),
            json!({"name":"F2:side:l3","point":[0,0,8],"plane_normal":[0,0,1]}),
            json!({"name":"F9:top","point":[0,0,1],"plane_normal":[0,0,1]}),
        ]);
        let spans = named_end_spans(&f, &feats, &design, &faces, &HashMap::new());
        assert_eq!(&spans[..2], &[("negative",3.0),("positive",7.0)]);
        let pairs = named_end_pairs(&f, &feats, &design, &faces, &HashMap::new());
        assert_eq!(&pairs[..4], &[("negative",4.0,1.0),("positive",6.0,1.0),("positive",2.0,1.0),("positive",12.0,1.0)]);
    }

    #[test]
    fn opposing_named_sides_order_distinct_prefixes() {
        use crate::features::{FaceRef, FRONT};
        let mut source = Feature::new("boss", "Source", 0, "test"); source.fid = 12;
        let mut profile = Feature::new("sketch", "Profile", 0, "test");
        let mut sk = Sketch::new("Profile", 0); sk.add_plane(&(FRONT, [0.0; 3]), "test", false); profile.sketch = Some(sk);
        let mut f = Feature::new("cut", "Cut", 0, "test");
        f.profile = Some("Profile".into()); f.end_type = Some(4); f.end_face = Some(FaceRef { side: true, fid: 12, v: 6 });
        let feats = [source, profile];
        let d = json!({"features":[{"id":2,"name":"Source","type":"extrude"},{"id":9,"name":"Other","type":"extrude"}]});
        let faces = vec![json!({"name":"F2:side:l6","point":[0,0,-12],"plane_normal":[0,0,-1]}),
                         json!({"name":"F9:side:l1","point":[0,0,-1],"plane_normal":[0,0,1]}),
                         json!({"name":"F2:side:l2","point":[0,0,-2],"plane_normal":[0,0,1]})];
        assert_eq!(anchored_end_pair(&f, &feats, &d, &faces, &HashMap::new()), Some((("negative",12.0),("negative",10.0,-2.0))));
        assert!(anchored_end_pair(&f, &feats, &d, &faces[..2], &HashMap::new()).is_none());
        let a = Eval { volume: Some(10.0), area: Some(8.0), lo: Some([0.0;3]), hi: Some([1.0;3]), com: Some([0.5;3]), ..Default::default() };
        assert!(!prefer_paired_prefix(Some(&a), Some(&a)));
        let mut b = a.clone(); b.volume = Some(9.0);
        assert!(prefer_paired_prefix(Some(&a), Some(&b)));
        assert!(!prefer_paired_prefix(Some(&a), None));
    }

    #[test]
    fn crossing_disk_requires_unique_curved_reference_support() {
        let mut sk = Sketch::new("Profile", 0);
        for (id, p) in [(1, (0.0, 0.0)), (2, (0.015, -0.008)), (3, (0.024, -0.008)),
                        (4, (0.024, 0.008)), (5, (0.015, 0.008))] {
            sk.points.insert(id, p);
        }
        sk.lines = vec![(2, 3), (3, 4), (4, 5), (5, 2)];
        sk.circles = vec![(1, 0.020)];
        let frame = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);
        let arc = ([20.0, 0.0, 7.0], [0.0, 20.0, 7.0], [10.0 * 2.0_f64.sqrt(), 10.0 * 2.0_f64.sqrt(), 7.0]);
        assert_eq!(overlapping_circle_drops(&sk), vec![(0, vec!["l1".into(), "l2".into(), "l3".into(), "l4".into()])]);
        assert_eq!(supported_circle_drop(&sk, &frame, &[arc], &[]), Some(vec!["l1".into(), "l2".into(), "l3".into(), "l4".into()]));
        assert_eq!(supported_circle_drop(&sk, &frame, &[], &[]), None);
        assert_eq!(supported_circle_drop(&sk, &frame, &[([20.0, 0.0, 7.0], [0.0, 20.0, 7.0], [10.0, 10.0, 7.0])], &[]), None);
        sk.construction_circles.insert(0);
        assert!(overlapping_circle_drops(&sk).is_empty());
    }

    #[test]
    fn closed_circle_requires_length_and_antipodal_reference_points() {
        let mut sk = Sketch::new("Profile", 0);
        for (id, p) in [(1, (0.0, 0.0)), (2, (0.015, -0.008)), (3, (0.024, -0.008)),
                        (4, (0.024, 0.008)), (5, (0.015, 0.008))] { sk.points.insert(id, p); }
        sk.lines = vec![(2, 3), (3, 4), (4, 5), (5, 2)];
        sk.circles = vec![(1, 0.020)];
        let frame = ([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], [0.; 3]);
        let rim = ([20., 0., 7.], [20., 0., 7.], [-20., 0., 7.]);
        let length = 40.0 * std::f64::consts::PI;
        assert!(supported_circle_drop(&sk, &frame, &[rim], &[Some(length)]).is_some());
        assert!(supported_circle_drop(&sk, &frame, &[rim], &[None]).is_none());
        assert!(supported_circle_drop(&sk, &frame, &[rim], &[Some(length + 0.1)]).is_none());
        let asymmetric = (rim.0, rim.1, [0., 20., 7.]);
        assert!(supported_circle_drop(&sk, &frame, &[asymmetric], &[Some(length)]).is_none());
        let tilted = (rim.0, rim.1, [-20., 0., 8.]);
        assert!(supported_circle_drop(&sk, &frame, &[tilted], &[Some(length)]).is_none());
        let straight = (rim.0, rim.1, rim.0);
        assert!(supported_circle_drop(&sk, &frame, &[straight], &[Some(length)]).is_none());
        sk.points.insert(6, (0.001, 0.0));
        sk.circles.push((6, 0.020));
        let other = ([21., 0., 7.], [21., 0., 7.], [-19., 0., 7.]);
        assert!(supported_circle_drop(&sk, &frame, &[rim, other], &[Some(length), Some(length)]).is_none());
    }

    #[test]
    fn closed_circle_from_solidcraft_edges() {
        use crate::cli::CliEvaluator;
        let Some(mut ev) = CliEvaluator::find() else { return; };
        let mut sk = Sketch::new("Profile", 0);
        for (id, p) in [(1, (0.0, 0.0)), (2, (0.015, -0.008)), (3, (0.024, -0.008)),
                        (4, (0.024, 0.008)), (5, (0.015, 0.008))] { sk.points.insert(id, p); }
        sk.lines = vec![(2, 3), (3, 4), (4, 5), (5, 2)];
        sk.circles = vec![(1, 0.020)];
        let frame = ([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], [0.; 3]);
        let mut reference_sketch = sk.clone();
        reference_sketch.construction.extend(0..4);
        reference_sketch.add_plane(&frame, "test", false);
        let mut profile = Feature::new("sketch", "Profile", 0, "test");
        profile.sketch = Some(reference_sketch);
        let mut boss = Feature::new("boss", "Body", 1, "test");
        boss.profile = Some("Profile".into());
        boss.depth_mm = Some(10.);
        let reference = design::design("Reference", &mut [profile, boss], &Choices::new(),
            &HashMap::new(), false, &Picks::new(), None);
        let records = ev.edges(&reference).expect("SolidCraft edges");
        let (edges, lengths) = reference_edge_data(records.as_array().expect("edge array"));
        assert!(supported_circle_drop(&sk, &frame, &edges, &lengths).is_some());
    }

    #[test]
    fn a_design_with_only_more_sketches_has_the_same_solid() {
        let design = |features: &[(i64, &str)], params: &[(&str, &str)]| json!({"format": "solidcraft/55", "name": "Part", "next_id": features.len(),
            "features": features.iter().map(|(id, t)| json!({"id": id, "type": t})).collect::<Vec<_>>(),
            "params": params.iter().map(|(n, e)| json!({"name": n, "expr": e})).collect::<Vec<_>>()});
        let own = design(&[(1, "sketch"), (2, "extrude")], &[("D1", "5")]);
        assert!(only_sketches_more(&own, &design(&[(1, "sketch"), (2, "extrude"), (3, "sketch")], &[("D1", "5"), ("D2", "7")])));
        for other in [
            design(&[(1, "sketch"), (2, "extrude"), (3, "fillet")], &[("D1", "5")]),
            design(&[(1, "sketch"), (3, "extrude"), (4, "sketch")], &[("D1", "5")]),
            design(&[(1, "sketch")], &[("D1", "5")]),
            design(&[(1, "sketch"), (2, "extrude"), (3, "sketch")], &[("D1", "6")]),
        ] {
            assert!(!only_sketches_more(&own, &other));
        }
        let mut flat = design(&[(1, "sketch"), (2, "extrude"), (3, "sketch")], &[("D1", "5")]);
        flat["sheet"] = json!({"thickness": "1"});
        assert!(!only_sketches_more(&own, &flat));
        assert!(!only_sketches_more(&design(&[], &[]), &design(&[(1, "sketch")], &[])));

        // and is asked for its edges and faces as the design built already, once that built
        struct Host(Vec<usize>);
        impl Evaluator for Host {
            fn evaluate(&mut self, design: &Value) -> Option<Eval> {
                let bad = design["name"] == "Bad";
                Some(Eval { errors: if bad { vec!["no".into()] } else { vec![] }, ..Default::default() })
            }
            fn edges(&mut self, design: &Value) -> Option<Value> {
                self.0.push(design["features"].as_array().unwrap().len());
                Some(json!([]))
            }
            fn faces(&mut self, design: &Value) -> Option<Value> { self.edges(design) }
            fn difference_volume(&mut self, _: &Value, _: &Value) -> Option<f64> { None }
            fn now(&self) -> f64 { 0.0 }
        }
        let longer = design(&[(1, "sketch"), (2, "extrude"), (3, "sketch")], &[("D1", "5")]);
        let longest = design(&[(1, "sketch"), (2, "extrude"), (3, "sketch"), (4, "sketch")], &[("D1", "5")]);
        let mut host = Host(vec![]);
        let mut timed = Timed { inner: &mut host, deadline: Rc::new(std::cell::Cell::new(10.0)), seen: HashMap::new(), evals: HashMap::new(), built: vec![], unlike: HashSet::new(), hits: 0, misses: 0 };
        timed.edges(&longer);
        timed.evaluate(&own);
        timed.edges(&longest);
        timed.edges(&own);
        timed.faces(&longest);
        let (mut bad, mut bad_longer) = (own.clone(), longer.clone());
        bad["name"] = json!("Bad");
        bad_longer["name"] = json!("Bad");
        timed.evaluate(&bad);
        timed.faces(&bad_longer);
        drop(timed);
        assert_eq!(host.0, [3, 2, 2, 3]);
    }

    #[test]
    fn prefix_center_is_a_preference_only_with_valid_bounds() {
        let mut f = Feature::new("cut", "feature", 0, "test");
        f.bbox_center_mm = Some([0.0, 1.5, 0.0]);
        let mut r = Eval { lo: Some([-50.0, -10.0, -25.0]), hi: Some([50.0, 13.0, 25.0]), ..Default::default() };
        assert_eq!(prefix_center_matches(&f, &r), Some(true));
        r.hi = Some([50.0, 6.5, 25.0]);
        assert_eq!(prefix_center_matches(&f, &r), Some(false));
        r.hi = Some([50.0, -11.0, 25.0]);
        assert_eq!(prefix_center_matches(&f, &r), None);
        r.hi = Some([50.0, f64::NAN, 25.0]);
        assert_eq!(prefix_center_matches(&f, &r), None);
        f.kind = "sketch".into();
        assert_eq!(prefix_center_matches(&f, &r), None);
    }

    #[test]
    fn temporary_box_requires_recorded_center_first_plane_and_later_trim() {
        use crate::features::FRONT;
        let mut profile = Feature::new("sketch", "Profile", 0, "test");
        let mut sk = Sketch::new("Profile", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
        profile.sketch = Some(sk);
        let mut first = Feature::new("boss", "First", 0, "test");
        first.profile = Some("Profile".into()); first.depth_mm = Some(12.0);
        first.bbox_center_mm = Some([0.0, 0.0, 6.0]);
        let mut prefix = Feature::new("cut", "Prefix", 0, "test");
        prefix.bbox_center_mm = Some([0.0, 0.0, 6.0]);
        let r = Eval { lo: Some([-4.0, -4.0, 0.0]), hi: Some([4.0, 4.0, 12.0]), ..Default::default() };
        let planes = HashMap::new();
        assert!(temporary_box_matches_record(&[profile.clone(), first.clone(), prefix.clone()], &planes, &prefix, &r, true));
        assert!(!temporary_box_matches_record(&[profile.clone(), first.clone(), prefix.clone()], &planes, &prefix, &r, false));
        prefix.bbox_center_mm = Some([0.0, 0.0, 5.0]);
        assert!(!temporary_box_matches_record(&[profile.clone(), first.clone(), prefix.clone()], &planes, &prefix, &r, true));
        prefix.bbox_center_mm = Some([0.0, 0.0, 6.0]); first.depth_mm = Some(8.0);
        assert!(!temporary_box_matches_record(&[profile, first, prefix.clone()], &planes, &prefix, &r, true));
    }

    #[test]
    fn end_face_planes_prefer_direct_records_with_corroborated_first_boss() {
        use crate::features::{FaceRef, FRONT};
        let direct = "face it is on (after its points)";
        let offset = "face it is on (after its points), its offset in the plane's axes";
        let mut profile = Feature::new("sketch", "First profile", 0, "test");
        let mut sk = Sketch::new("First profile", 0); sk.add_plane(&(FRONT, [0.0;3]), direct, false); profile.sketch = Some(sk);
        let mut first = Feature::new("boss", "First", 0, "test");
        first.profile = Some("First profile".into()); first.depth_mm = Some(12.0); first.bbox_center_mm = Some([0.0,0.0,6.0]);
        let mut end_profile = Feature::new("sketch", "End profile", 0, "test");
        let mut sk = Sketch::new("End profile", 0); sk.add_plane(&(FRONT, [0.0;3]), direct, false);
        sk.add_plane(&(FRONT, [1.0,0.0,0.0]), offset, false); end_profile.sketch = Some(sk);
        let mut cut = Feature::new("cut", "Cut", 0, "test");
        cut.profile = Some("End profile".into()); cut.end_type = Some(4); cut.end_face = Some(FaceRef { side:false, fid:12, v:0 });
        let mut feats = vec![profile, first, end_profile, cut];
        assert_eq!(end_face_plane_rank(&feats, "End profile", direct), 0);
        assert_eq!(end_face_plane_rank(&feats, "End profile", offset), 1);
        assert_eq!(end_face_plane_rank(&feats, "End profile", "face the sketch is on, its offset in the plane's axes"), 1);
        assert_eq!(end_face_plane_rank(&feats, "End profile", "plane reference, its offset in the plane's axes"), 0);
        feats[3].end_face = None;
        assert_eq!(end_face_plane_rank(&feats, "End profile", offset), 0);
        feats[3].end_face = Some(FaceRef { side:false, fid:12, v:0 }); feats[1].depth_mm = Some(8.0);
        assert_eq!(end_face_plane_rank(&feats, "End profile", offset), 0);
    }

    #[test]
    fn move_face_candidates_require_recorded_sources_and_planar_faces() {
        let mut boss = Feature::new("boss", "Boss", 0, "moExtrusion_c"); boss.fid = 8;
        let mut cut = Feature::new("cut", "Cut", 0, "moICE_c"); cut.fid = 9;
        let mut moved = Feature::new("moveface", "Move", 1, "moMoveFace_c");
        moved.move_selection = vec![(8, 11, false), (9, 10, false), (9, 14, false)];
        let prefix = json!({"features": [{"id": 2, "name": "Boss"}, {"id": 4, "name": "Cut"}]});
        let mut faces = vec![
            json!({"name":"F2:side:l1", "point":[2,1,0], "plane_normal":[1,0,0]}),
            json!({"name":"F4:side:l1", "point":[4,1,0], "plane_normal":[1,0,0]}),
            json!({"name":"F4:side:l2", "point":[4,2,0], "plane_normal":[1,0,0]}),
            json!({"name":"F4:top", "point":[0,0,1], "plane_normal":[0,0,1]}),
        ];
        let candidates = move_face_candidates(&moved, &[boss.clone(), cut.clone()], &prefix, &faces);
        assert_eq!(candidates, vec![json!([[[2,1,0],[4,1,0],[4,2,0]],1]),
                                    json!([[[2,1,0],[4,1,0],[4,2,0]],-1])]);
        faces[2]["plane_normal"] = Value::Null;
        assert!(move_face_candidates(&moved, &[boss, cut], &prefix, &faces).is_empty());
    }

    #[test]
    fn move_translation_leaves_tangent_planes_unchanged() {
        let mut boss = Feature::new("boss", "Boss", 0, "moExtrusion_c"); boss.fid = 8;
        let mut cut = Feature::new("cut", "Cut", 0, "moICE_c"); cut.fid = 9;
        let mut moved = Feature::new("moveface", "Move", 1, "moMoveFace_c");
        moved.move_selection = vec![(8, 11, false), (9, 10, false), (9, 14, false)];
        moved.move_translation = true;
        let prefix = json!({"features": [{"id": 2, "name": "Boss"}, {"id": 4, "name": "Cut"}]});
        let mut faces = vec![
            json!({"name":"F2:side:l1", "point":[1,0,0], "plane_normal":[1,0,0]}),
            json!({"name":"F4:side:l1", "point":[0,0,1], "plane_normal":[0,0,1]}),
            json!({"name":"F4:side:l2", "point":[0,1,1], "plane_normal":[0,0,1]}),
        ];
        let sources = [boss, cut];
        let candidates = move_face_candidates(&moved, &sources, &prefix, &faces);
        assert!(candidates.contains(&json!([[[0,0,1],[0,1,1]],1])));
        assert!(candidates.contains(&json!([[[0,0,1],[0,1,1]],-1])));
        assert!(!candidates.iter().any(|c| c[0].as_array().is_some_and(|a| a.len() == 3)));
        faces[2]["plane_normal"] = json!([0.6,0,0.8]);
        assert!(move_face_candidates(&moved, &sources, &prefix, &faces).is_empty());
        faces[0]["plane_normal"] = json!([0,0,1]);
        faces[2]["plane_normal"] = json!([0,0,-1]);
        assert!(move_face_candidates(&moved, &sources, &prefix, &faces).is_empty());
    }

    #[test]
    fn recorded_draft_faces_stay_on_the_recorded_plane_and_source() {
        let mut source = Feature::new("boss", "B", 0, "moExtrusion_c");
        source.fid = 8;
        let mut d = DraftRecord { points: vec![[30.0, 1.0, 0.0]], origin: [-5.0, 0.0, 0.0], pull: [-1.0, 0.0, 0.0], sources: vec![8] };
        let prefix = json!({"features": [{"id": 11, "name": "B"}]});
        let faces = vec![
            json!({"name":"F11:start#1", "point":[-1,0,0], "centroid":[-1,0,0], "plane_normal":[0,0,1]}),
            json!({"name":"F11:start#2", "point":[-4,0,0], "centroid":[-4,0,0], "plane_normal":[0,0,1]}),
            json!({"name":"F11:end", "point":[-4,0,9], "centroid":[-4,0,9], "plane_normal":[0,0,1]}),
            json!({"name":"F12:start", "point":[-5,0,0], "centroid":[-5,0,0], "plane_normal":[0,0,1]}),
        ];
        let got = recorded_draft_faces(&d, &[source.clone()], &prefix, &faces);
        assert_eq!(got.iter().map(|x| x[0][0].clone()).collect::<Vec<_>>(), vec![json!([-4,0,0]), json!([-1,0,0])]);
        assert_eq!((&got[0][1], &got[0][2]), (&json!([-5.0, 0.0, 0.0]), &json!([-1.0, 0.0, 0.0])));
        d.points.push([0.0, 0.0, 0.0]);
        assert!(recorded_draft_faces(&d, &[source], &prefix, &faces).is_empty());
    }

    #[test]
    fn planar_draft_candidates_require_perpendicular_prefix_faces() {
        let mut source = Feature::new("boss", "B", 0, "moExtrusion_c");
        source.fid = 8;
        let mut draft = Feature::new("draft", "D", 1, "moDraft_c");
        draft.draft_selection = Some((8, 1, 8));
        let prefix = json!({"features": [{"id": 11, "name": "B"}]});
        let mut faces = vec![json!({"name":"F11:start", "point":[0,0,0], "plane_normal":[0,0,1]}),
                             json!({"name":"F11:side:l1", "point":[1,0,1], "plane_normal":[1,0,0]})];
        assert_eq!(planar_draft_candidates(&draft, &[source.clone()], &prefix, &faces).len(), 2);
        faces[1]["plane_normal"] = Value::Null;
        assert!(planar_draft_candidates(&draft, &[source], &prefix, &faces).is_empty());
    }

    #[test]
    fn blind_extrude_ends_supply_a_consumed_neutral_plane() {
        let mut feature = json!({"type": "extrude", "sketch": 3, "extent": {
            "convention": "total_distance", "direction": "negative", "distance": "Depth"}});
        let prefix = json!({"features": [{"type": "sketch", "id": 3, "plane": {"plane": {
            "origin": [0, 0, 25.4], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}}],
            "params": [{"name": "Depth", "expr": "101.6"}]});
        let ends = extrude_end_planes(&feature, &prefix);
        assert_eq!(ends.len(), 2);
        assert!((ends[1]["point"][2].as_f64().unwrap() + 76.2).abs() < 1e-9);
        feature["extent"]["through_all"] = json!(true);
        assert!(extrude_end_planes(&feature, &prefix).is_empty());
        feature["extent"]["through_all"] = Value::Null;
        feature["extent"]["start_offset"] = json!("2");
        assert!(extrude_end_planes(&feature, &prefix).is_empty());
    }

    #[test]
    fn consumed_mixed_neutral_also_tries_the_sides_extrusion_ends() {
        let mut side = Feature::new("boss", "Side", 0, "moExtrusion_c");
        side.fid = 8;
        let mut neutral = Feature::new("cut", "Neutral", 1, "moExtrusion_c");
        neutral.fid = 9;
        let mut draft = Feature::new("draft", "D", 2, "moDraft_c");
        draft.draft_selection = Some((8, 1, 9));
        let prefix = json!({"features": [
            {"id": 1, "type": "sketch", "plane": {"plane": {"origin": [0,0,127], "x_dir": [1,0,0], "y_dir": [0,1,0]}}},
            {"id": 2, "type": "sketch", "plane": {"plane": {"origin": [0,0,25.4], "x_dir": [1,0,0], "y_dir": [0,1,0]}}},
            {"id": 11, "name": "Side", "type": "extrude", "sketch": 1,
             "extent": {"convention": "total_distance", "direction": "positive", "distance": "152.4"}},
            {"id": 12, "name": "Neutral", "type": "extrude", "sketch": 2,
             "extent": {"convention": "total_distance", "direction": "negative", "distance": "101.6"}}]});
        let faces = [json!({"name": "F11:side:l1", "point": [2,0,150], "plane_normal": [1,0,0]})];
        let candidates = planar_draft_candidates(&draft, &[side, neutral], &prefix, &faces);
        assert_eq!(candidates.len(), 8);
        assert_eq!(candidates[0][1][2], 127.0);
    }

    #[test]
    fn only_a_hole_wizard_slot_may_cut_nothing() {
        let may = |kind: &str, cls: &str, op| super::may_cut_nothing(&crate::features::Feature::new(kind, "F", 0, cls), op);
        assert!(may("cut", "moHoleWzd_c", None) && !may("cut", "moICE_c", None));
        assert!(!may("cut", "moHoleWzd_c", Some("join")) && !may("boss", "moHoleWzd_c", None));
    }

    #[test]
    fn only_additive_extrudes_can_be_unchanged() {
        assert!(can_keep_unchanged_extrude("boss", None));
        assert!(can_keep_unchanged_extrude("cut", Some("join")));
        assert!(!can_keep_unchanged_extrude("cut", None));
        assert!(!can_keep_unchanged_extrude("boss", Some("cut")));
        assert!(extrude_unchanged(1e7, 1e7, "cut", None));
        assert!(!extrude_unchanged(1e7, 1e7 - 0.1, "cut", None));
        assert!(extrude_unchanged(1e7, 1e7 + 0.1, "boss", None));
    }

    #[test]
    fn hole_points_can_exclude_an_unflagged_origin() {
        let mut sk = Sketch::new("placement", 0);
        sk.points.extend([(1, (-1., -1.)), (2, (-1., 1.)), (3, (1., 1.)), (4, (1., -1.)), (5, (0., 0.))]);
        sk.point_flags.extend([(1, 4), (2, 3), (3, 2), (4, 3)]);
        let sets = hole_point_sets(&sk);
        assert_eq!(sets[0], [1, 2, 3, 4].into_iter().collect());
        assert!(sets.contains(&[3].into_iter().collect()));
        assert!(sets.contains(&[1, 2, 3, 4, 5].into_iter().collect()));
        assert!(sets.contains(&[1, 2, 3, 4].into_iter().collect()));
    }

    #[test]
    fn points_the_record_marks_as_placed_come_first() {
        let mut sk = Sketch::new("placement", 0);
        sk.points.extend([(1, (0., 0.)), (2, (1., 0.)), (3, (1., 0.)), (4, (2., 0.))]);
        sk.point_flags.extend([(1, 0), (2, 0), (3, 0), (4, 2)]);
        sk.placed_points = vec![1, 3];
        let sets = hole_point_sets(&sk);
        assert_eq!(sets[0], [1, 3].into_iter().collect());
        assert!(sets.contains(&[4].into_iter().collect()));
    }

    struct SplitFaceEvidence {
        faces: Value,
        bodies: Vec<String>,
    }

    impl crate::verify::Evaluator for SplitFaceEvidence {
        fn evaluate(&mut self, _design: &Value) -> Option<crate::verify::Eval> {
            Some(crate::verify::Eval { bodies: self.bodies.clone(), ..Default::default() })
        }
        fn edges(&mut self, _design: &Value) -> Option<Value> { None }
        fn faces(&mut self, _design: &Value) -> Option<Value> { Some(self.faces.clone()) }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> { None }
        fn now(&self) -> f64 { 0.0 }
    }

    fn split_tools_from_faces(evidence: &mut SplitFaceEvidence) -> Vec<Value> {
        let mut sk = Sketch::new("Outline", 0);
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "synthetic", false);
        sk.points.extend([(1, (0., 0.)), (2, (0.01, 0.)), (3, (0., 0.01))]);
        sk.lines = vec![(1, 2), (2, 3), (3, 1)];
        let mut sketch = Feature::new("sketch", "Outline", 0, "sketch");
        sketch.sketch = Some(sk);
        let mut base = Feature::new("boss", "Base", 1, "boss");
        base.profile = Some("Outline".into());
        base.depth_mm = Some(10.);
        base.fid = 11;
        let mut split = Feature::new("split", "Split", 2, "split");
        split.mirror_face = Some(crate::features::FaceRef { side: true, fid: 11, v: 4 });
        let mut feats = vec![sketch, base, split.clone()];
        let mut ctx = Ctx {
            name: "test".into(), feats: &mut feats, planes: HashMap::new(),
            constraints: false, dimensions_only: false, ev: evidence, placing: None, rf: None, deadline: Rc::new(std::cell::Cell::new(10.0)),
            last_deadline: 10.0, out: Outcome::default(), relax_box: false, box_blocked: false,
            unsupported: HashMap::new(), reach: None, deepest: 0, fails: HashMap::new(),
            reference: json!({}), ref_faces: None, by_surfaces: false, ref_planes: None, dead_ends: HashMap::new(), missed: HashMap::new(), ref_edges: None, ref_edge_lengths: Vec::new(),
            solid: false, solid_wanted: false, first_until: 0.0, deep_at: 0.0, patience: 0.0,
            unclosed: HashSet::new(), by_curves: HashSet::new(), closed: HashSet::new(), hopeless: None, left_out: vec![], left_out_sets: HashMap::new(), instead: None, turns: 2, turning: false, flips: MASS_FLIPS, refused: HashSet::new(), refused_until: 0.0, keep_partial: false, best: None,
        };
        split_face_tools(&mut ctx, &split, &Choices::new(), &Picks::new())
    }

    #[test]
    fn curved_split_needs_one_face_and_one_body() {
        let curved = json!({"name": "F2:side:c1", "plane_normal": null,
                            "surface_type": "cylinder", "point": [2, 0, 3]});
        let mut evidence = SplitFaceEvidence { faces: json!([curved]), bodies: vec!["Base".into()] };
        assert_eq!(split_tools_from_faces(&mut evidence), vec![json!({"tool": {"body": "Base", "point": [2, 0, 3]}})]);
        evidence.bodies.push("Other".into());
        assert!(split_tools_from_faces(&mut evidence).is_empty());
        evidence.bodies.pop();
        evidence.faces = json!([curved, {"name": "F2:side:l1", "plane_normal": [1, 0, 0],
                                        "centroid": [0, 0, 0], "surface_type": "plane"}]);
        assert!(split_tools_from_faces(&mut evidence).is_empty());
    }

    struct EvalAll;

    #[test]
    fn an_end_is_looked_for_on_the_body_before_the_feature() {
        let feats = ["Sketch1", "Boss1", "Sketch2", "Cut1", "Sketch3", "Boss2"].map(|n| Feature::new("boss", n, 0, ""));
        let order = |names: &[&str]| -> Vec<Feature> { names.iter().map(|n| Feature::new("boss", n, 0, "")).collect() };
        assert_eq!(last_before(&feats, &order(&["Boss1", "Cut1", "Boss2"]), 1).as_deref(), Some("Sketch2"));
        assert_eq!(last_before(&feats, &order(&["Boss1", "Cut1", "Boss2"]), 2).as_deref(), Some("Sketch3"));
        // Boss2, built out of turn, has to be in the body
        assert_eq!(last_before(&feats, &order(&["Boss1", "Boss2", "Cut1"]), 2), None);
    }

    #[test]
    fn a_reference_without_volume_stops_a_tree_that_makes_a_solid() {
        let f = |kind: &str| Feature::new(kind, kind, 0, "");
        let open = Eval { volume: Some(-0.0), area: Some(100.0), ..Default::default() };
        let solid = json!({"features": [{"type": "import", "step": "#1=MANIFOLD_SOLID_BREP('',#2);"}]});
        let sheet = json!({"features": [{"type": "import", "step": "#1=SHELL_BASED_SURFACE_MODEL('',(#2));"}]});
        let why = |feats: &[Feature], r: &Value, e: &Eval| reference_has_no_volume(feats, r, e);
        assert!(why(&[f("boss")], &solid, &open).unwrap().contains("closed solid"));
        assert!(why(&[f("boss"), f("deletebody")], &solid, &open).is_some());
        assert!(why(&[f("revolve")], &sheet, &Eval::default()).unwrap().contains("surfaces without a volume"));
        assert!(why(&[f("boss"), f("deletebody")], &sheet, &open).is_none());
        assert!(why(&[f("import"), f("sketch")], &solid, &open).is_none());
        assert!(why(&[f("boss")], &solid, &Eval { volume: Some(5.0), ..open.clone() }).is_none());
    }

    #[test]
    fn helical_search_requires_a_solid_reference() {
        let mut f = Feature::new("sweepcut", "Cut", 0, "");
        let open = Eval { volume: Some(0.0), area: Some(100.0), ..Default::default() };
        let solid = Eval { volume: Some(100.0), ..open.clone() };
        assert!(!helix_needs_solid_reference(&[f.clone()], &open));
        f.helix = Some((1.2, 2.0));
        assert!(!helix_needs_solid_reference(&[f.clone()], &open));
        f.path = Some("Path".into());
        f.profile = Some("Section".into());
        assert!(!helix_needs_solid_reference(&[f.clone()], &open));
        let mut path = Feature::new("sketch", "Path", 1, "");
        let mut sk = Sketch::new("Path", 0);
        sk.points.insert(1, (0.0, 0.0));
        sk.circles.push((1, 0.003));
        path.sketch = Some(sk.clone());
        let mut section = Feature::new("sketch", "Section", 2, "");
        section.sketch = Some(sk);
        assert!(helix_needs_solid_reference(&[f.clone(), path.clone(), section.clone()], &open));
        assert!(helix_needs_solid_reference(&[f.clone(), path.clone(), section.clone()], &Eval::default()));
        let mut unrelated = f.clone();
        unrelated.kind = "sketch".into();
        assert!(!helix_needs_solid_reference(&[unrelated, path.clone(), section.clone()], &open));
        assert!(!helix_needs_solid_reference(&[f, path, section], &solid));
    }

    impl crate::verify::Evaluator for EvalAll {
        fn evaluate(&mut self, _design: &Value) -> Option<crate::verify::Eval> {
            Some(crate::verify::Eval { volume: Some(100.0), area: Some(100.0), ..Default::default() })
        }
        fn edges(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn faces(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> { Some(0.0) }
        fn now(&self) -> f64 { 0.0 }
    }

    struct RejectShape;
    impl crate::verify::Evaluator for RejectShape {
        fn evaluate(&mut self, _design: &Value) -> Option<crate::verify::Eval> {
            Some(crate::verify::Eval { volume: Some(100.0), area: Some(100.0), ..Default::default() })
        }
        fn edges(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn faces(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> { None }
        fn now(&self) -> f64 { 0.0 }
    }

    #[test]
    fn through_all_after_import_does_not_use_previous_feature() {
        let mut imported = Feature::new("import", "Imported Body", 0, "moBaseBody_c");
        imported.import_body = Some(vec![]);
        let mut sketch = Sketch::new("Sketch1", 1);
        sketch.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut sk = Feature::new("sketch", "Sketch1", 1, "moProfileFeature_c");
        sk.sketch = Some(sketch);
        let mut boss = Feature::new("boss", "Boss-Extrude1", 2, "moExtrusion_c");
        boss.profile = Some("Sketch1".into());
        boss.through_all = true;
        let mut feats = vec![imported, sk, boss];
        let _ = rebuild(&mut feats, &json!({"features": []}), "t", &mut EvalAll);
    }

    #[test]
    fn rebuild_cannot_accept_when_the_shape_check_fails() {
        let mut sketch = Sketch::new("Sketch1", 0);
        sketch.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut sk = Feature::new("sketch", "Sketch1", 0, "moProfileFeature_c");
        sk.sketch = Some(sketch);
        let mut boss = Feature::new("boss", "Boss-Extrude1", 1, "moExtrusion_c");
        boss.profile = Some("Sketch1".into());
        boss.depth_mm = Some(10.0);
        let mut feats = vec![sk, boss];
        let (built, _) = rebuild(&mut feats, &json!({"features": []}), "Box", &mut RejectShape);
        assert!(built.is_none());
    }

    struct ShapeEvidence {
        difference: Option<f64>,
        shifted_face: bool,
        /// mm³ the candidate lacks, whatever its differences say
        short: f64,
    }

    impl Evaluator for ShapeEvidence {
        fn evaluate(&mut self, design: &Value) -> Option<Eval> {
            let volume = if design["id"] == "candidate" { 1000.0 - self.short } else { 1000.0 };
            Some(crate::verify::eval_from(&json!({
                "total": {"volume_mm3": volume, "area_mm2": 600.0},
                "bodies": [{"name": "Body", "volume_mm3": volume,
                    "bbox": {"min": [0, 0, 0], "max": [10, 10, 10]},
                    "center_of_mass": [5, 5, 5]}],
                "timeline": []
            })))
        }
        fn edges(&mut self, _design: &Value) -> Option<Value> { None }
        fn faces(&mut self, design: &Value) -> Option<Value> {
            let x = if self.shifted_face && design["id"] == "candidate" { 8 } else { 5 };
            Some(json!([{"exact": true, "area": 100, "centroid": [x, 5, 0],
                "plane_normal": [0, 0, 1]}]))
        }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> {
            self.difference
        }
        fn now(&self) -> f64 { 0.0 }
    }

    fn judge_shape_evidence(evidence: &mut ShapeEvidence) -> bool {
        let reference = json!({"id": "reference"});
        let rf = evidence.evaluate(&reference);
        let mut feats = vec![];
        let mut ctx = Ctx {
            name: "test".into(), feats: &mut feats, planes: HashMap::new(),
            constraints: true, dimensions_only: false, ev: evidence, placing: None, rf, deadline: Rc::new(std::cell::Cell::new(10.0)),
            last_deadline: 10.0, out: Outcome::default(), relax_box: false, box_blocked: false,
            unsupported: HashMap::new(), reach: None, deepest: 0, fails: HashMap::new(),
            reference, ref_faces: None, by_surfaces: false, ref_planes: None, dead_ends: HashMap::new(), missed: HashMap::new(), ref_edges: None, ref_edge_lengths: Vec::new(),
            solid: false, solid_wanted: false, first_until: 0.0, deep_at: 0.0, patience: 0.0,
            unclosed: HashSet::new(), by_curves: HashSet::new(), closed: HashSet::new(), hopeless: None, left_out: vec![], left_out_sets: HashMap::new(), instead: None, turns: 2, turning: false, flips: MASS_FLIPS, refused: HashSet::new(), refused_until: 0.0, keep_partial: false, best: None,
        };
        let as_found = ctx.judge(&json!({"id": "candidate"}));
        // the same evidence decides where the design is placed for delivery first, and the placed
        // design is the one that was checked
        let placing = |d: &Value, _: &[Feature]| json!({"id": d["id"], "placed": true});
        ctx.placing = Some(&placing);
        assert_eq!(ctx.judge(&json!({"id": "candidate"})), as_found);
        assert_eq!(ctx.out.checked, as_found.then(|| json!({"id": "candidate", "placed": true})));
        // one that matches only before it is placed is no match
        ctx.out.checked = None;
        let spoiling = |_: &Value, _: &[Feature]| json!({"id": "candidate"});
        ctx.placing = Some(&spoiling);
        assert_eq!(ctx.judge(&json!({"id": "other"})), as_found);
        assert_eq!(ctx.out.checked.is_some(), as_found);
        as_found
    }

    #[test]
    fn judge_requires_geometric_evidence_even_when_all_metrics_match() {
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: None, shifted_face: true, short: 0.0 }));
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: Some(2.0), shifted_face: false, short: 0.0 }));
        assert!(judge_shape_evidence(&mut ShapeEvidence { difference: Some(0.0), shifted_face: false, short: 0.0 }));
        assert!(judge_shape_evidence(&mut ShapeEvidence { difference: None, shifted_face: false, short: 0.0 }));
    }

    /// Half a thousandth of the volume left either way is a small slot or hole missing or
    /// elsewhere, within the 0.1 % the totals are compared in; rounding leaves far less.
    #[test]
    fn judge_rejects_a_small_feature_the_differences_leave() {
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: Some(0.5), shifted_face: false, short: 0.0 }));
        assert!(judge_shape_evidence(&mut ShapeEvidence { difference: Some(0.005), shifted_face: false, short: 0.0 }));
    }

    /// A candidate 0.04 mm³ short (4e-5 of its volume) whose differences both come back as
    /// nothing: the differences add up to at least the gap between the volumes, so the boolean
    /// missed it.
    #[test]
    fn judge_rejects_a_volume_gap_the_differences_miss() {
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: Some(0.0), shifted_face: false, short: 0.04 }));
        assert!(!judge_shape_evidence(&mut ShapeEvidence { difference: None, shifted_face: false, short: 0.04 }));
    }

    struct AcceptInspectedShape;
    impl crate::verify::Evaluator for AcceptInspectedShape {
        fn evaluate(&mut self, design: &Value) -> Option<crate::verify::Eval> { EvalAll.evaluate(design) }
        fn edges(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn faces(&mut self, _design: &Value) -> Option<Value> { Some(json!([])) }
        fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> { None }
        fn shape_matches(&mut self, _reference: &Value, _candidate: &Value) -> bool { true }
        fn now(&self) -> f64 { 0.0 }
    }

    #[test]
    fn timed_evaluator_forwards_the_hosts_shape_check() {
        let mut inner = AcceptInspectedShape;
        let mut timed = Timed { inner: &mut inner, deadline: Rc::new(std::cell::Cell::new(10.0)), seen: HashMap::new(), evals: HashMap::new(), built: vec![], unlike: HashSet::new(), hits: 0, misses: 0 };
        assert!(timed.shape_matches(&json!({}), &json!({})));
    }

    #[test]
    fn a_sketch_is_turned_alone_and_with_one_later_extrusion_reversed() {
        let plane = json!({"type": "custom", "plane": {"origin": [0, 0, 0], "x_dir": [1.0, 0.0, 0.0], "y_dir": [0.0, 1.0, 0.0]}});
        let d = json!({"features": [{"type": "sketch", "plane": plane}, {"type": "extrude", "extent": {"direction": "positive"}},
                                    {"type": "extrude", "extent": {"direction": "symmetric"}}]});
        let turns = turns_of(&d);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0]["features"][0]["plane"]["plane"]["x_dir"], json!([-1.0, 0.0, 0.0]));
        assert_eq!(turns[1]["features"][1]["extent"]["direction"], "negative");
        let eval = |com: f64| Eval { volume: Some(1.0), area: Some(6.0), lo: Some([0.0; 3]), hi: Some([1.0; 3]), com: Some([0.5, 0.5, com]), ..Eval::default() };
        assert!(elsewhere(&eval(0.4), &eval(0.6)));
        assert!(!elsewhere(&eval(0.6), &eval(0.6)));
    }

    #[test]
    fn product_is_lazy_and_ordered() {
        let mut p = Product::new(vec![2, 2]);
        assert_eq!(p.next(), Some(vec![0, 0]));
        assert_eq!(p.next(), Some(vec![0, 1]));
        assert_eq!(p.next(), Some(vec![1, 0]));
        assert_eq!(p.next(), Some(vec![1, 1]));
        assert_eq!(p.next(), None);
        assert_eq!(Product::new(vec![0]).next(), None);
        let mut empty = Product::new(vec![]);
        assert_eq!(empty.next(), Some(vec![]));
        assert_eq!(empty.next(), None);
    }
}

#[cfg(test)]
mod both_ways_spans_tests {
    use super::*;

    #[test]
    fn from_offset_does_not_turn_through_all_into_a_finite_span() {
        let offset_mm = 7.5;
        let through_all = Feature { kind: "cut".into(), through_all: true, ..Default::default() };
        let unknown_finite = Feature { kind: "cut".into(), through_all: false, ..Default::default() };
        let known_finite = Feature { kind: "cut".into(), through_all: false, depth_mm: Some(12.0), ..Default::default() };
        assert_eq!(from_offset_span(&through_all, offset_mm), None);
        assert_eq!(from_offset_span(&unknown_finite, offset_mm), Some(offset_mm));
        assert_eq!(from_offset_span(&known_finite, offset_mm), None);
    }

    #[test]
    fn equal_opposing_depths_are_tried_before_one_sided_choices() {
        let mut f = Feature { kind: "boss".into(), both_ways: true, depth_mm: Some(6.25),
                              depth_sides_mm: vec![("D1".into(), 1, 6.25), ("D2".into(), -1, 6.25)],
                              ..Default::default() };
        let usual = ["positive", "negative", "symmetric"];
        assert_eq!(extrude_order(&f, usual), ["symmetric", "positive", "negative"]);
        assert_eq!(extrude_spans(&f, "symmetric", &[], &HashMap::new()), vec![Some(12.5), None]);
        assert_eq!(extrude_spans(&f, "positive", &[], &HashMap::new()), vec![None]);
        f.depth_sides_mm[1].1 = 1;
        assert_eq!(extrude_order(&f, usual), usual);
        f.depth_sides_mm[1].1 = -1;
        f.depth_sides_mm[1].2 = 4.0;
        assert_eq!(extrude_order(&f, usual), usual);
        f.depth_sides_mm[1].2 = f64::NAN;
        assert_eq!(extrude_order(&f, usual), usual);
    }

    #[test]
    fn short_arcs_are_tried_before_unresolved_long_sweeps() {
        assert_eq!(arc_orders(&[]), vec![None]);
        assert_eq!(arc_orders(&[1, 3]), vec![None, Some(vec![1, 3]), Some(vec![1]), Some(vec![3])]);
    }

    #[test]
    fn an_arcs_record_says_which_way_to_try_first() {
        let mut sk = half_round();
        let (from, to) = design::arc_ends_at(&sk, 0);
        sk.arc_senses.insert((from, to, 5));
        assert!(recorded_long(&sk, &[0]).is_empty());
        sk.arc_senses = [(to, from, 5)].into_iter().collect();
        assert_eq!(recorded_long(&sk, &[0]), [0]);
    }

    /// A 20 x 20 mm window with a half-round of 5 mm radius in the middle of its right side.
    fn half_round() -> Sketch {
        let mut sk = Sketch::default();
        for (p, at) in [(1, (0.0, -0.005)), (7, (0.02, -0.005)), (2, (0.02, 0.0)), (3, (0.02, 0.01)), (8, (0.02, 0.015)), (4, (0.0, 0.015)), (5, (0.02, 0.005)), (6, (0.5, 0.5))] {
            sk.points.insert(p, at);
        }
        sk.lines = vec![(1, 7), (7, 2), (3, 8), (8, 4), (4, 1)];
        sk.arcs = vec![(2, 3, 5)];
        sk
    }

    const FRONT: crate::features::Frame = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);

    fn rim(side: f64, height: f64) -> ([f64; 3], [f64; 3], [f64; 3]) {
        ([20.0, 0.0, height], [20.0, 10.0, height], [20.0 + side * 5.0, 5.0, height])
    }

    #[test]
    fn drawn_points_leave_out_arc_centres_and_relation_points() {
        let mut sk = half_round();
        assert_eq!(drawn_points(&sk).len(), 6);
        sk.arcs.clear();
        sk.circles.push((5, 0.001));
        assert!(drawn_points(&sk).contains(&(0.02, 0.005)) && !drawn_points(&sk).contains(&(0.5, 0.5)));
        sk.circles.clear();
        sk.lines.clear();
        assert_eq!(drawn_points(&sk).len(), 8);
    }

    #[test]
    fn a_half_round_goes_the_way_the_parts_edge_does() {
        let mut sk = half_round();
        assert_eq!(design::short_arcs(&sk), [0]);
        let drawn = if design::arc_ends_at(&sk, 0).0 == 2 { 1.0 } else { -1.0 };
        assert!(turned_arcs(&sk, &FRONT, &[0], &[rim(drawn, -3.0)]).is_empty());
        assert_eq!(turned_arcs(&sk, &FRONT, &[0], &[rim(-drawn, -3.0)]), [0]);
        assert!(turned_arcs(&sk, &FRONT, &[0], &[]).is_empty());
        assert!(turned_arcs(&sk, &FRONT, &[0], &[rim(1.0, 0.0), rim(-1.0, 0.0)]).is_empty());
        assert!(turned_arcs(&sk, &FRONT, &[0], &[([20.0, 0.0, 0.0], [20.0, 10.0, 0.0], [20.0 - drawn * 5.0, 5.0, 1.0])]).is_empty());
        sk.long_arcs.insert(0);
        assert_eq!(turned_arcs(&sk, &FRONT, &[0], &[rim(drawn, -3.0)]), [0]);
    }

    #[test]
    fn outline_is_found_at_the_height_the_part_has_it() {
        let sk = half_round();
        let edges = [([0.0, -5.0, -3.4], [20.0, -5.0, -3.4], [10.0, -5.0, -3.4]), rim(1.0, -3.4)];
        assert!((outline_on_edges(&sk, &FRONT, -3.4, &edges) - 20.0 - 2.0 * 50f64.sqrt()).abs() < 1e-9);
        assert_eq!(outline_on_edges(&sk, &FRONT, -1.2, &edges), 0.0);
        assert_eq!(outline_on_edges(&sk, &FRONT, 3.4, &edges), 0.0);
    }

    #[test]
    fn a_pattern_of_a_pattern_repeats_the_original_too() {
        let f = |kind: &str, name: &str, sources: &[&str]| {
            let mut f = Feature::new(kind, name, 1, "");
            f.sources = sources.iter().map(|s| s.to_string()).collect();
            f
        };
        let built = [f("boss", "base", &[]), f("hole", "hole", &[]), f("pattern", "row", &["hole"]), f("cut", "other", &[]), f("pattern", "grid", &["row"])];
        assert_eq!(with_originals(&["grid".to_string()], &built), ["hole", "row", "grid"]);
        assert_eq!(mirror_targets(&f("mirror", "last", &["row"]), &built)[..2], [json!(["hole", "row"]), json!(["row"])]);
    }

    #[test]
    fn a_small_hole_copied_elsewhere_is_another_solid() {
        let at = |x: f64| geometry_key(&Eval {
            volume: Some(4000.0), area: Some(900.0), lo: Some([0.0; 3]), hi: Some([200.0, 100.0, 3.0]), com: Some([x, 50.0, 1.5]),
            ..Default::default()
        });
        assert!(at(100.0) == at(100.006));
        assert!(at(100.0).of_copies() != at(100.006).of_copies());
        assert!(at(100.0).of_copies() == at(100.0 + 1e-9).of_copies());
    }

    #[test]
    fn copies_are_told_apart_by_the_parts_own_edges() {
        // a hole's rim starts anywhere on its circle; a rim elsewhere or of another size is not it
        let rim = |x: f64, r: f64, turn: f64| {
            let (s, c) = turn.sin_cos();
            ([x + r * c, r * s, 0.0], [x + r * c, r * s, 0.0], [x - r * c, -r * s, 0.0])
        };
        let len = |r: f64| Some(2.0 * std::f64::consts::PI * r);
        let line = ([0.0; 3], [8.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
        let own = edge_places(&[rim(10.0, 2.0, 0.0), rim(20.0, 2.0, 0.0), line], &[len(2.0), len(2.0), Some(8.0)]);
        let count = |e: &[_], l: &[_]| edges_in_common(&edge_places(e, l), &own);
        assert_eq!(count(&[rim(10.0, 2.0, 1.0), rim(20.0, 2.0, 2.0), line], &[len(2.0), len(2.0), Some(8.0)]), 3);
        assert_eq!(count(&[rim(10.0, 2.0, 1.0), rim(-20.0, 2.0, 2.0)], &[len(2.0), len(2.0)]), 1);
        assert_eq!(count(&[rim(10.0, 3.0, 1.0)], &[len(3.0)]), 0);
    }

    #[test]
    fn reference_edges_rank_the_matching_sketch_frame_first() {
        let mut sk = crate::features::Sketch::default();
        sk.points.insert(1, (0.0, 0.0));
        sk.points.insert(2, (0.01, 0.0));
        sk.lines.push((1, 2));
        let matching = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);
        let shifted = (matching.0, [0.0, 0.01, 0.0]);
        let edges = [([0.0; 3], [10.0, 0.0, 0.0], [5.0, 0.0, 0.0])];
        assert!(edge_alignment_rank(&sk, &matching, &edges) < edge_alignment_rank(&sk, &shifted, &edges));
    }

    #[test]
    fn sketch_owned_plane_reference_wins_a_tie() {
        assert!(plane_source_rank("plane reference after it: face") < plane_source_rank("plane reference before it: face"));
        assert_eq!(plane_source_rank("rotation in the plane reference"), 0);
    }

    #[test]
    fn single_and_paired_frame_changes_precede_the_product() {
        let pcs: Vec<_> = PlaneSets::new(&[vec![2, 0], vec![1, 0], vec![3, 2, 0]], true).collect();
        assert_eq!(&pcs[..6], &[vec![2, 1, 3], vec![2, 1, 2], vec![2, 1, 0],
                                vec![2, 0, 3], vec![0, 1, 3], vec![2, 0, 2]]);
        assert_eq!(pcs.len(), 12);
        assert_eq!(pcs.iter().collect::<HashSet<_>>().len(), 12);
        assert_eq!(PlaneSets::new(&[], true).collect::<Vec<_>>(), vec![Vec::<usize>::new()]);
        assert_eq!(PlaneSets::new(&[vec![0], vec![]], true).count(), 0);
    }

    /// The sets tried where every one with the first sketch's first frame, then every one with its
    /// second and the second sketch's first, is known to stop short.
    #[test]
    fn frames_that_change_nothing_are_passed_over_together() {
        for guided in [false, true] {
            // far more sets than could be skipped one by one
            let orders = vec![vec![1, 0]; 60];
            let mut sets = PlaneSets::new(&orders, guided);
            let mut tried = Vec::new();
            while let Some(pc) = sets.next() {
                if pc[0] == 1 {
                    sets.skip_past(Some(0));
                    continue;
                }
                if pc[1] == 1 {
                    sets.skip_past(Some(1));
                    continue;
                }
                tried.push(pc);
                if tried.len() == 2 {
                    break;
                }
            }
            let mut first = vec![1; 60];
            (first[0], first[1]) = (0, 0);
            assert!(tried.contains(&first), "guided {guided}");
            // nothing any frame could change: no set is left
            sets.skip_past(None);
            assert_eq!(sets.next(), None);
        }
    }

    #[test]
    fn whether_a_profile_closes_depends_on_how_it_is_drawn_alone() {
        let f = Feature { profile: Some("Sketch2".into()), ..Feature::new("cut", "Cut1", 0, "") };
        let (mut a, mut b): (Choices, Choices) = (HashMap::new(), HashMap::new());
        a.insert("Cut1".into(), json!(["positive", null]));
        b.insert("Cut1".into(), json!(["negative", null]));
        let p = Picks::new();
        let key = profile_key(&f, &a, &p);
        assert_eq!(key, profile_key(&f, &b, &p.with("start:Cut1", json!(5.0)).with("flipside:Cut1", json!(true)).with("drop:Cut0", json!(["c1"]))));
        for way in ["drop:Cut1", "thin:Cut1", "outer:Cut1", "long:Sketch2", "profile_lines:Sketch2"] {
            assert_ne!(key, profile_key(&f, &a, &p.with(way, json!(["c1"]))), "{way}");
        }
        let failed = |m: &str| Eval { errors: vec![m.into()], ..Eval::default() };
        assert!(never_closes(&f, &failed("Sketch2 has no closed profiles: 2 ends of its curves touch no other curve")));
        assert!(!never_closes(&f, &failed("Sketch1 has no closed profiles: 2 ends of its curves touch no other curve")));
        assert!(!never_closes(&f, &failed("through all needs a body to cut")));
        let g = Feature { regions: Some(vec![]), ..f.clone() };
        for (m, want) in [("unknown profile inside `a1`, right of `l1` in Sketch2", true), ("unknown profile left of `l1` in Sketch2", true),
                          ("unknown profile `l1` in Sketch2", false), ("through all needs a body to cut", false)] {
            assert_eq!((sides_unknown(&g, &failed(m)), sides_unknown(&f, &failed(m))), (want, false), "{m}");
        }
    }

    #[test]
    fn a_body_still_to_be_moved_is_not_held_to_the_parts_box() {
        let feats = [Feature::new("boss", "B", 0, ""), Feature::new("move", "M", 0, ""), Feature::new("cut", "C", 0, "")];
        assert!(moved_after(&feats, "B"));
        assert!(!moved_after(&feats, "C"));
        let order = vec![feats[0].clone(), feats[2].clone()];
        let no = || vec![false; 2];
        let sh = Shared { holes_after: vec![None, None], flat: no(), order, adds: vec![], likely: vec![], first_scale: 2, cut_after: no(), add_after: no(),
            fold_after: no(), takes_only: no(), move_after: vec![true, false] };
        let rf = Eval::default();
        assert!(sh.box_rf(Some(&rf), 0, false).is_none());
        assert!(sh.box_rf(Some(&rf), 1, false).is_some());
    }

    #[test]
    fn a_build_too_small_for_what_is_still_to_come_is_given_up_without_a_scale() {
        let shared = |kinds: &[&str], adds: Vec<Option<f64>>| {
            let n = kinds.len();
            Shared { holes_after: vec![None; n].into_iter().map(|_: Option<()>| None).collect(), flat: vec![false; n], adds, likely: vec![],
                order: kinds.iter().map(|k| Feature::new(k, k, 0, "")).collect(), first_scale: kinds.iter().position(|k| *k == "scale").unwrap_or(n),
                cut_after: vec![false; n], add_after: vec![false; n], fold_after: vec![false; n], takes_only: vec![false; n], move_after: vec![false; n] }
        };
        let of = |v: f64| Eval { volume: Some(v), ..Eval::default() };
        let part = of(100.0);
        let sh = shared(&["boss", "fillet"], vec![None, Some(5.0), Some(0.0)]);
        assert!(!sh.reachable(Some(&part), &of(90.0), 0));
        assert!(sh.reachable(Some(&part), &of(96.0), 0));
        assert!(sh.reachable(Some(&part), &of(900.0), 0));
        assert!(!sh.reachable(Some(&part), &of(96.0), 1));
        // likely too little or too much for what follows
        let near = Shared { likely: vec![(None, None), (Some(5.0), Some(8.0)), (Some(0.0), Some(0.0))], ..shared(&["cut", "hole"], vec![]) };
        assert_eq!([90.0, 96.0, 107.0, 109.0].map(|v| near.unlikely(100.0, v, 0)), [true, false, false, true]);
        assert!(!Shared { likely: vec![(None, None); 3], ..shared(&["cut", "hole"], vec![]) }.unlikely(100.0, 1.0, 0));
        assert!(!Shared { likely: vec![(Some(0.0), Some(0.0)); 3], ..shared(&["cut", "scale"], vec![]) }.unlikely(100.0, 1.0, 0));
        // nothing known of what follows, or a scale still to come: it goes on
        assert!(shared(&["boss", "dome"], vec![None, None, Some(0.0)]).reachable(Some(&part), &of(1.0), 0));
        assert!(shared(&["boss", "scale"], vec![Some(0.0); 3]).reachable(Some(&part), &of(1.0), 0));
    }

    #[test]
    fn a_round_can_fill_corners_but_no_more_than_its_size_allows() {
        let face = |v| crate::features::FaceRef { side: true, fid: 1, v };
        let mut f = Feature { radius_mm: Some(2.0), edges: vec![(face(1), face(2)), (face(2), face(3))], ..Feature::new("fillet", "F", 0, "") };
        assert!((rounds_fill(&f, 10.0).unwrap() - 2.0 * std::f64::consts::PI * 10.0 * 2.0).abs() < 1e-9);
        f.chamfer_deg = Some(60.0);
        assert!((rounds_fill(&f, 10.0).unwrap() - 2.0 * std::f64::consts::PI * 10.0 * 6.0).abs() < 1e-9);
        // as is likely: on the part's longest edges
        assert!((round_changes(&f, &[5.0, 3.0, 1.0]).unwrap() - 8.0 * 12.0 * 0.25).abs() < 1e-9);
        assert!((round_changes(&f, &[5.0]).unwrap() - 10.0 * 12.0 * 0.25).abs() < 1e-9);
        assert_eq!(round_changes(&f, &[]), None);
        f.edges.clear();
        assert_eq!(rounds_fill(&f, 10.0), None);
        let mut p = Feature::new("pattern", "P", 0, "");
        p.sources = vec!["C".into()];
        let order = |kind: &str, p: &Feature| vec![Feature::new(kind, "C", 0, ""), p.clone()];
        assert!(copies_nothing_added(&order("cut", &p), 1));
        assert!(!copies_nothing_added(&order("boss", &p), 1));
        assert!(!copies_nothing_added(&order("fillet", &p), 1));
        p.sources.clear();
        assert!(!copies_nothing_added(&order("cut", &p), 1));
    }

    #[test]
    fn a_dead_end_holds_whatever_is_chosen_after_it() {
        let s = Stuck { arcs: vec![("arcs:A".into(), None)], frames: vec![(0, 2), (1, 0)], revolves: vec![(0, 1)] };
        let arcs = |k: &str| vec![(k.to_string(), vec![3])];
        assert!(s.holds(&[2, 0, 5], &arcs("arcs:Later"), &[1, 7]));
        assert!(!s.holds(&[2, 0, 5], &arcs("arcs:A"), &[1, 7]));
        assert!(!s.holds(&[2, 1, 5], &[], &[1, 7]));
        assert!(!s.holds(&[2, 0, 5], &[], &[0, 7]));
        assert_eq!(s.last_frame(), Some(1));
    }

    #[test]
    fn ordinary_parts_keep_cartesian_plane_order() {
        let orders = vec![vec![2, 0], vec![1, 0], vec![3, 2]];
        assert_eq!(PlaneSets::new(&orders, false).take(4).collect::<Vec<_>>(),
                   vec![vec![2,1,3], vec![2,1,2], vec![2,0,3], vec![2,0,2]]);
        assert_eq!(PlaneSets::new(&orders, true).take(2).collect::<Vec<_>>(),
                   vec![vec![2,1,3], vec![2,1,2]]);
    }

    #[test]
    fn conflicting_extrude_name_is_tried_before_class() {
        let mut f = Feature::new("cut", "Boss-Extrude", 1, "moCutExtrude_c");
        f.alt_kind = Some("boss".into());
        assert_eq!(extrude_ops(&f, false), vec![Some("join"), None]);
        assert_eq!(extrude_ops(&f, true), vec![None]);
        f.alt_kind = Some("cut".into());
        assert_eq!(extrude_ops(&f, false), vec![Some("cut"), None]);
        f.alt_kind = None;
        assert_eq!(extrude_ops(&f, false), vec![None]);
    }

    /// Only features that can't add material let a build that is already too small be given up.
    #[test]
    fn a_build_with_too_little_material_is_given_up_before_cuts_only() {
        let f = |kind: &str| Feature { kind: kind.into(), ..Default::default() };
        assert!(only_takes_away(&[]));

        // holes alone: each point's widest circle, as long as the box is along them
        let mut sk = Sketch::new("Points", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.0)), (3, (0.02, 0.0)), (4, (0.03, 0.0)), (5, (0.04, 0.0))]);
        sk.lines = vec![(4, 5)];
        let mut points = f("sketch");
        points.name = "Points".into();
        points.sketch = Some(sk);
        let mut hole = f("hole");
        hole.profile = Some("Points".into());
        hole.hole.insert("diameter".into(), json!(2.0));
        hole.hole.insert("cb_diameter".into(), json!(4.0));
        let feats = [points, hole.clone()];
        let drilled = holes_only(&feats, &feats).unwrap();
        assert!(drilled.len() == 1 && drilled[0].along.is_empty());
        assert!((drilled[0].area - 4.0 * std::f64::consts::PI * 4.0).abs() < 1e-9, "{}", drilled[0].area);
        let mut placed = feats.clone();
        placed[0].sketch.as_mut().unwrap().add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        assert_eq!(holes_only(&placed, &placed).unwrap()[0].along, [crate::features::FRONT[2]]);
        // (on a 3D sketch's points it may run another way)
        placed[0].sketch.as_mut().unwrap().planes[0].1 = "a 3D sketch's plane".into();
        assert!(holes_only(&placed, &placed).unwrap()[0].along.is_empty());
        assert!(holes_only(&[], &feats).is_some_and(|h| h.is_empty()));
        for kind in ["cut", "fillet", "pattern", "mirror", "shell", "boss", "deletebody"] {
            assert!(holes_only(&[f(kind)], &feats).is_none(), "{kind}");
        }
        let mut slot = hole.clone();
        slot.hole.insert("slot_length".into(), json!(9.0));
        assert!(holes_only(&[slot], &feats).is_none());
        hole.hole.shift_remove("diameter");
        hole.hole.insert("cb_diameter".into(), json!("?"));
        assert!(holes_only(&[hole], &feats).is_none());
        let built = |volume: f64, bodies: usize| Eval { volume: Some(volume), lo: Some([0.0; 3]), hi: Some([3.0, 4.0, 0.0]), names: vec!["B".into(); bodies], ..Default::default() };
        let any_way = [Drilled { area: 10.0, along: vec![] }];
        assert!(too_much_for_holes(Some(&any_way), 1000.0, &built(1052.0, 1)));
        assert!(!too_much_for_holes(Some(&any_way), 1000.0, &built(1050.0, 1)));
        assert!(!too_much_for_holes(Some(&any_way), 1000.0, &built(1052.0, 2)));
        assert!(!too_much_for_holes(None, 1000.0, &built(9000.0, 1)));
        // on either of two planes: the longer way counts (3 or 4 mm here, not 5)
        let two_ways = [Drilled { area: 10.0, along: vec![[1.0, 0.0, 0.0], [0.0, -1.0, 0.0]] }];
        assert!(too_much_for_holes(Some(&two_ways), 1000.0, &built(1042.0, 1)));
        assert!(!too_much_for_holes(Some(&two_ways), 1000.0, &built(1040.0, 1)));
        assert!(only_takes_away(&[f("sketch"), f("cut"), f("hole"), f("revcut"), f("shell")]));
        for kind in ["boss", "fillet", "chamfer", "pattern", "mirror", "scale", "draft"] {
            assert!(!only_takes_away(&[f("cut"), f(kind)]), "{kind} may add material");
        }
        let mut unsure = f("cut");
        unsure.alt_kind = Some("boss".into());
        assert!(!only_takes_away(&[unsure]));
        assert!(cannot_grow_back(true, 100.0, 90.0));
        assert!(!cannot_grow_back(true, 100.0, 100.0));
        assert!(!cannot_grow_back(true, 100.0, 110.0));
        assert!(!cannot_grow_back(false, 100.0, 90.0));
    }

    /// The summed span is for both-ways bosses and cuts with equal decoded sides only: unequal
    /// sides a symmetric extent cannot place, and
    /// through-all / no-flag / no-sides features get nothing.
    #[test]
    fn doubled_span_is_for_equal_both_ways_extrudes() {
        let mut f = Feature { kind: "boss".into(), both_ways: true, depth_mm: Some(10.0),
                              depth_sides_mm: vec![("D1".into(), 1, 10.0), ("D2".into(), -1, 10.0)],
                              ..Default::default() };
        assert_eq!(both_ways_spans(&f), Some(20.0)); // the total distance, reached each way
        f.depth_sides_mm = vec![("D1".into(), 1, 10.0), ("D2".into(), -1, 4.0)];
        assert_eq!(both_ways_spans(&f), None);       // symmetric cannot place unequal sides
        f.depth_sides_mm = vec![];
        assert_eq!(both_ways_spans(&f), None);       // the flag without decoded sides
        f.depth_sides_mm = vec![("D1".into(), 1, 10.0), ("D2".into(), -1, 10.0)];
        f.kind = "cut".into();
        assert_eq!(both_ways_spans(&f), Some(20.0));
        f.kind = "boss".into();
        f.through_all = true;
        assert_eq!(both_ways_spans(&f), None);
        f.through_all = false;
        f.both_ways = false;
        assert_eq!(both_ways_spans(&f), None);
    }
}

#[cfg(test)]
#[path = "search_concentric_tests.rs"]
mod concentric_tests;

#[cfg(test)]
#[path = "search_named_end_tests.rs"]
mod named_end_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn profile_retry_never_moves_a_previously_used_sketch() {
        use super::{profile_plane_alternatives, Feature, HashMap};
        use crate::features::{Sketch, FRONT};
        let mut sk = Sketch::new("Profile", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "record", false);
        sk.add_plane(&(FRONT, [0.0, 0.0, 0.01]), "record", false);
        let mut profile = Feature::new("sketch", "Profile", 0, "");
        profile.sketch = Some(sk);
        let mut boss = Feature::new("boss", "Base", 1, "");
        boss.profile = Some("Other".into());
        let mut cut = Feature::new("cut", "Cut", 2, "");
        cut.profile = Some("Profile".into());
        let mut fs = vec![profile, boss, cut];
        assert_eq!(profile_plane_alternatives(&fs, &fs[2], &HashMap::new()), vec![1]);
        fs[1].profile = Some("Profile".into());
        assert!(profile_plane_alternatives(&fs, &fs[2], &HashMap::new()).is_empty());
        fs[1].profile = None;
        fs[1].path = Some("Profile".into());
        assert!(profile_plane_alternatives(&fs, &fs[2], &HashMap::new()).is_empty());
    }

    #[test]
    fn body_mirror_precedes_feature_guesses() {
        use super::{mirror_targets, Feature};
        use serde_json::json;
        let built = vec![Feature::new("boss", "Base", 0, ""), Feature::new("cut", "Cut", 1, "")];
        let body = Feature::new("mirror", "Mirror", 2, "moMirrorSolid_c");
        let feature = Feature::new("mirror", "Mirror", 2, "moMirrorPattern_c");
        let body_targets = mirror_targets(&body, &built);
        let feature_targets = mirror_targets(&feature, &built);
        assert_eq!(body_targets[0], json!("body"));
        assert_eq!(feature_targets[0], json!(["Cut"]));
        assert!(body_targets.contains(&json!(["Cut"])));
        assert!(feature_targets.contains(&json!("body")));
    }

    use super::{on_edges, Product};

    #[test]
    fn from_offset_pairs_keep_recorded_direction_ahead_of_edge_score() {
        use super::from_pair_rank;
        let expected = Some("positive");
        let mut ways = [("negative", 875_i64), ("positive", 1183_i64)];
        ways.sort_by_key(|(direction, edges)| from_pair_rank(expected, direction, *edges));
        assert_eq!(ways[0].0, "positive");
        assert_eq!(from_pair_rank(None, "negative", 875), (false, 875));
    }

    /// The whole product at once, in itertools.product's order (what `Product` replaced).
    fn product(sizes: &[usize]) -> Vec<Vec<usize>> {
        let mut out = vec![vec![]];
        for &n in sizes {
            out = out.iter().flat_map(|p: &Vec<usize>| (0..n).map(move |i| [p.clone(), vec![i]].concat())).collect();
        }
        out
    }

    #[test]
    fn how_much_of_an_edge_the_part_has() {
        let part = [([0.0; 3], [10.0, 0.0, 0.0], [5.0, 0.0, 0.0]), ([20.0, 0.0, 0.0], [40.0, 0.0, 0.0], [30.0, 10.0, 0.0])];
        // a straight edge over all of one and on past it, one beside it
        assert!((on_edges(&([-4.0, 0.0, 0.0], [16.0, 0.0, 0.0], [6.0, 0.0, 0.0]), 20.0, &part) - 10.0).abs() < 1e-9);
        assert_eq!(on_edges(&([0.0, 1.0, 0.0], [10.0, 1.0, 0.0], [5.0, 1.0, 0.0]), 10.0, &part), 0.0);
        // an arc where it has the same middle, its chord not
        assert_eq!(on_edges(&([20.0, 0.0, 0.0], [40.0, 0.0, 0.0], [30.0, 10.0, 0.0]), 31.4, &part), 31.4);
        assert_eq!(on_edges(&([20.0, 0.0, 0.0], [40.0, 0.0, 0.0], [30.0, 0.0, 0.0]), 20.0, &part), 0.0);
    }

    #[test]
    fn passing_over_keeps_the_order_of_the_rest() {
        let sizes = vec![2, 3, 2, 2];
        let dead = |pc: &[usize]| pc[1] == 1 || pc[..2] == [0, 0];
        let mut p = Product::new(sizes.clone());
        let mut got = Vec::new();
        while let Some(pc) = p.next() {
            if dead(&pc) { p.skip_past(Some(1)); } else { got.push(pc); }
        }
        assert_eq!(got, product(&sizes).into_iter().filter(|pc| !dead(pc)).collect::<Vec<_>>());
    }

    #[test]
    fn product_one_at_a_time_matches_the_whole_product() {
        for sizes in [vec![], vec![3], vec![2, 3, 1], vec![4, 0, 2], vec![2, 2, 2, 3]] {
            assert_eq!(Product::new(sizes.clone()).collect::<Vec<_>>(), product(&sizes));
        }
        // far more combinations than could be held: only the first few are made
        assert_eq!(Product::new(vec![8; 20]).take(3).collect::<Vec<_>>().len(), 3);
    }
}

#[cfg(test)]
mod kept_plane_order_tests {
    use super::*;

    #[test]
    fn stored_transform_is_preferred_only_when_existing_frames_miss_the_box() {
        let mut sk = Sketch::default();
        sk.points.insert(1, (0.0, 0.030));
        sk.circles.push((1, 0.006));
        let face = ([[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]], [-0.006, 0.0, 0.0]);
        let kept = ([[0.0, -1.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]], [-0.006, 0.0, 0.0]);
        sk.planes.push((face, "face".into()));
        sk.kept_plane = Some(kept);
        let lo = [-9.0, -14.0, -30.0];
        let hi = [9.0, 14.0, 12.0];
        assert!(kept_plane_worth_trying(&sk, lo, hi));
        sk.planes.push((kept, "already fits".into()));
        assert!(!kept_plane_worth_trying(&sk, lo, hi));
        sk.planes.pop();
        sk.kept_plane = Some(face);
        assert!(!kept_plane_worth_trying(&sk, lo, hi));
        sk.kept_plane = None;
        assert!(!kept_plane_worth_trying(&sk, lo, hi));
    }
}

#[cfg(test)]
mod curve_pattern_path_tests {
    use super::curve_pattern_paths;

    #[test]
    fn construction_lines_come_first_with_their_copies_spread_from_end_to_end() {
        let mut sk = crate::features::Sketch::default();
        sk.points = [(1, (0.0, 0.0)), (2, (0.001, 0.0)), (3, (0.0, 0.002)), (4, (0.007, 0.002)), (5, (0.0, 0.015))].into_iter().collect();
        sk.lines = vec![(1, 2), (3, 4), (3, 5)];
        sk.construction = [1, 2].into_iter().collect();
        let paths = curve_pattern_paths(&sk, 3.0, 10.0);
        assert_eq!(paths.iter().map(|p| p.0[0].as_str()).collect::<Vec<_>>(), ["l3", "l2", "l1"]);
        assert!((paths[0].1 - 6.5).abs() < 1e-9 && (paths[1].1 - 3.5).abs() < 1e-9);
        assert_eq!(paths[2].1, 10.0);
    }
}
