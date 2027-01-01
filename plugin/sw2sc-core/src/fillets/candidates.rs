use super::*;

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
pub(super) fn with_bodies(mut out: Vec<Solution>, prefix: &Value, ev: &mut dyn Evaluator) -> Vec<Solution> {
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
pub(super) fn body_of(picks: &[(Value, String)], records: &[Value]) -> Option<(String, Vec<Value>)> {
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

pub(super) const IN_BODY: char = '\u{a7}';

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
pub(super) fn through_cut_edges(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator) -> Vec<Solution> {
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

pub(super) fn grouped_candidates(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator, known: Option<&[Amap]>, less_one: bool, part: &[PartEdge]) -> Vec<Solution> {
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
pub(super) fn not_named_later(fillet: &Feature, feats: &[Feature]) -> Option<Feature> {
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

pub(super) fn repeats_an_edge(fillet: &Feature) -> bool {
    let sorted = |&(a, b): &(FaceRef, FaceRef)| if a <= b { (a, b) } else { (b, a) };
    let mut seen = std::collections::BTreeSet::new();
    fillet.edges.iter().zip(&fillet.edge_ends).any(|(e, ends)| !seen.insert((sorted(e), sorted(ends))))
}

pub(super) fn append_alternatives(out: &mut Vec<Solution>, alternatives: Vec<Solution>) {
    let limit = out.len() + crate::verify::MAX_FILLET_CHOICES;
    for solution in alternatives {
        if out.len() >= limit { break; }
        if !out.iter().any(|previous| previous.0 == solution.0) { out.push(solution); }
    }
}
