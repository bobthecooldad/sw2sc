use super::*;

pub(super) struct Ctx<'a> {
    pub(super) name: String,
    pub(super) feats: &'a mut Vec<Feature>,
    pub(super) planes: HashMap<String, usize>,
    pub(super) constraints: bool,
    pub(super) dimensions_only: bool,
    pub(super) ev: &'a mut dyn Evaluator,
    pub(super) placing: Option<Placing<'a>>,
    pub(super) rf: Option<Eval>,
    pub(super) deadline: std::rc::Rc<std::cell::Cell<f64>>,
    /// How far the deadline may be put off.
    pub(super) last_deadline: f64,
    pub(super) out: Outcome,
    /// The box check's second pass: a partial build may lie outside the part's box when a cut
    /// still to come could trim it (an imported blank wider than the part).
    pub(super) relax_box: bool,
    /// The strict pass stopped such a build, so the second pass is worth running.
    pub(super) box_blocked: bool,
    /// Per feature: how often SolidCraft refused it as not supported yet, how often it built.
    pub(super) unsupported: HashMap<String, (usize, usize)>,
    /// How far the sequential build got: the index in `feats` of the furthest feature it tried
    /// (`feats.len()` once it made a whole design).
    pub(super) reach: Option<usize>,
    /// The furthest feature any build got to (`reach` over the whole search).
    pub(super) deepest: usize,
    /// Per feature: the errors SolidCraft gave it, by message, and how often it built.
    pub(super) fails: HashMap<String, (HashMap<String, usize>, usize)>,
    /// The part's own solid, as the rebuild is checked against it.
    pub(super) reference: Value,
    /// The planes of its flat faces (unit normal, distance from the origin in mm), once looked up.
    /// The faces of the part's own solid, once asked.
    pub(super) ref_faces: Option<Vec<Value>>,
    /// Whether each step's ways are ranked by the surfaces they leave (`surfaces_off`), the last
    /// thing tried.
    pub(super) by_surfaces: bool,
    pub(super) ref_planes: Option<Vec<([f64; 3], f64)>>,
    /// The searches from a step on that failed, by all they had to go on but the solid itself
    /// (`going_on_from`): each solid's design, its `solid_key` once asked for, and the `reach`.
    pub(super) dead_ends: HashMap<String, Vec<(Value, Option<String>, Option<usize>)>>,
    /// `planes_missed` per partial build already asked (the search comes back to the same ones).
    pub(super) missed: HashMap<String, usize>,
    /// The edges of the part's own solid (start, end, mm), once looked up.
    pub(super) ref_edges: Option<Vec<([f64; 3], [f64; 3], [f64; 3])>>,
    /// Recorded lengths corresponding to the reference edges, in mm.
    pub(super) ref_edge_lengths: Vec<Option<f64>>,
    /// Cuts SolidCraft refuses on sheet metal only are tried on a solid copy of the sheet
    /// (`on_solid`): only in a second pass, after the search without them (the copies cost the
    /// search more than they give: the first way that builds on the sheet is the better one).
    pub(super) solid: bool,
    /// A cut was so refused in the first pass.
    pub(super) solid_wanted: bool,
    /// When the first pass ends where a cut was so refused, to leave the second its time (it
    /// takes longer for each feature, and mostly goes further).
    pub(super) first_until: f64,
    /// When the search last got a feature further, and how long the first pass goes on after
    /// that once a cut was so refused.
    pub(super) deep_at: f64,
    pub(super) patience: f64,
    /// Profiles the kernel found no closed region in (`profile_key`), in this constraint mode.
    pub(super) unclosed: HashSet<String>,
    /// The features whose picked regions SolidCraft knows only by their curves, without sides.
    pub(super) by_curves: HashSet<String>,
    /// The extrusions some way of whose profile did not fail so, in this constraint mode.
    pub(super) closed: HashSet<String>,
    /// An extrusion no way of whose profile closes, whatever was built before it: this constraint
    /// mode can't make the part.
    pub(super) hopeless: Option<String>,
    /// The rounds and chamfers this search leaves out (`Outcome::left_out`).
    pub(super) left_out: Vec<(String, String)>,
    /// The edge sets each of them may be on, as the search last found them.
    pub(super) left_out_sets: HashMap<String, Vec<Value>>,
    pub(super) keep_partial: bool,
    pub(super) best: Option<Best>,
    /// The design accepted in place of the one judged (`only_rounds_differ`).
    pub(super) instead: Option<Value>,
    /// How many designs may still be tried with a sketch turned (`turned_back`), and whether one is.
    pub(super) turns: u8,
    /// Cuts and bosses that may still be turned round for where the mass sits (`mass_placed`).
    pub(super) flips: u8,
    /// Designs the shape check has turned down, not to be compared a second time.
    pub(super) refused: HashSet<String>,
    pub(super) turning: bool,
    /// When the search stops at a round or chamfer SolidCraft refuses every time, to leave the
    /// search without it its time.
    pub(super) refused_until: f64,
}

/// The sketch an extrusion's profile comes from as these choices draw it. Whether it closes
/// depends on nothing else: not on its plane, its direction, its ends or the solid before it.
pub(super) fn profile_key(f: &Feature, choices: &Choices, picks: &Picks) -> String {
    let profile = format!(":{}", f.profile.as_deref().unwrap_or(""));
    let own = ["drop", "thin", "outer"].map(|k| format!("{k}:{}", f.name));
    let mut parts: Vec<String> = picks.v.iter().filter(|(k, _)| k.ends_with(&profile) || own.contains(k)).map(|(k, v)| format!("{k}={v}")).collect();
    parts.extend(choices.iter().filter(|(k, _)| k.starts_with("arcs:") && k.ends_with(&profile)).map(|(k, v)| format!("{k}={v}")));
    parts.sort();
    format!("{}{profile}|{}", f.name, parts.join("|"))
}

/// Whether SolidCraft found no closed region in this profile.
pub(super) fn never_closes(f: &Feature, r: &Eval) -> bool {
    f.profile.as_ref().is_some_and(|p| r.errors.iter().any(|e| e.starts_with(&format!("{p} has no closed profiles"))))
}

/// Whether SolidCraft has no region with the sides this profile gives: it knows some by their curves alone.
pub(super) fn sides_unknown(f: &Feature, r: &Eval) -> bool {
    f.regions.is_some() && r.errors.iter().any(|e| {
        ["inside", "outside", "left of", "right of", "both sides of"].iter().any(|side| e.starts_with(&format!("unknown profile {side} `")))
    })
}

/// Whether the two agree in volume, area and box but not in where their mass sits.
pub(super) fn elsewhere(a: &Eval, b: &Eval) -> bool {
    let moved = Eval { com: b.com, ..a.clone() };
    a.com.is_some() && b.com.is_some() && !same(Some(a), Some(b)) && same(Some(&moved), Some(b))
}
