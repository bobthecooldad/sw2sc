use super::*;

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
pub(super) fn inherited_edge_sets(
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

pub(super) fn face_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^F(\d+):(?:side:([A-Za-z]+\d+)|(start|top|bottom|end)|blend\((.*)\)|(wall:[A-Za-z]+\d+:(?:left|right)))(?:#\[.*\])?$").unwrap())
}

/// An edge's name without the number that tells edges with the same two faces apart
/// (`F9:side:l5|F9:top~2`).
pub(super) fn unnumbered(name: &str) -> &str {
    match name.rsplit_once('~') {
        Some((pair, n)) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => pair,
        _ => name,
    }
}

/// `edges` and the other pieces of each circle's rim among them, out of `all` (every edge as
/// (mid point, name)): SolidWorks names a rim once where SolidCraft may have it in pieces
/// (`F2:side:c5|F2:start~2`), each of them to pick where the tangent chain is off.
pub(super) fn with_pieces(edges: &[(Value, String)], all: &[(Value, String)]) -> Vec<(Value, String)> {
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
pub(super) fn sheet_face_re() -> &'static Regex {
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
pub(super) fn faces_typed(name: &str, type_of: &dyn Fn(i64) -> Option<String>) -> Option<ScPair> {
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
