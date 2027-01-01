use super::*;

/// The edges an edge flange may stand on, in the design built up to it: edges between a sheet
/// face (top or bottom) of the flange SolidWorks names and the face at the edge it names (an open
/// contour's closing face, `far`/`near`, or the flange's end, `end0`/`end1`), each one edge.
pub(super) fn sheet_edge_candidates(ctx: &mut Ctx, d: &Value, f: &Feature) -> Vec<fillets::Solution> {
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
pub(super) fn converted_edge_candidates(ctx: &mut Ctx, d: &Value, f: &Feature, own: Option<&str>) -> Vec<fillets::Solution> {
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
pub(super) fn base_setbacks(bases: &Value, s: [f64; 3], e: [f64; 3]) -> Option<(f64, f64)> {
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
pub(super) fn edge_setbacks(ctx: &mut Ctx, d: &Value, edge: &str) -> Option<(f64, f64)> {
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
pub(super) fn sheet_corner_candidates(ctx: &mut Ctx, d: &Value) -> Vec<fillets::Solution> {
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
pub(super) fn sheet_close_pairs(ctx: &mut Ctx, d: &Value) -> Vec<(String, String)> {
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
pub(super) fn only_sketches_more(design: &Value, longer: &Value) -> bool {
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

pub(super) fn edges_value(edges: &[(Value, String)]) -> Value {
    Value::Array(edges.iter().map(|(m, n)| json!([m, n])).collect())
}

/// Every complete design for these choices, each fillet's edges found in the design built up to
/// it, trying the edge sets that fit (a few at most), in order. Returns true to stop.
pub(super) fn with_fillets(ctx: &mut Ctx, choices: &Choices, picks: &Picks, sink: &mut Sink) -> bool {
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
pub(super) fn split_face_tools(ctx: &mut Ctx, f: &Feature, choices: &Choices, picks: &Picks) -> Vec<Value> {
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

pub(super) fn mirror_planes(ctx: &mut Ctx, f: &Feature, choices: &Choices, picks: &Picks) -> Vec<Value> {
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
pub(super) fn rounds_kept(ctx: &mut Ctx, choices: &Choices, p: Picks, f: &Feature, edges: &[(Value, String)]) -> (Picks, Value, Option<Eval>) {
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
pub(super) fn fewer_edges(ctx: &mut Ctx, choices: &Choices, p: &Picks, f: &Feature, edges: &[(Value, String)]) -> Option<(Picks, Value, Option<Eval>)> {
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
pub(super) fn meeting_pairs(ctx: &mut Ctx, choices: &Choices, p: &Picks, f: &Feature, edges: &[(Value, String)]) -> Option<Vec<[String; 2]>> {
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
