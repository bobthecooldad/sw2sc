use super::*;

/// Where SolidCraft puts a joint on a planar face (`face_center`): the centre of the area its
/// outer boundary encloses, holes not taken off (`model.faces`' centroid takes them off). Found
/// from the face's edges (`model.edges`: start, middle and end, a curved one taken as the arc of
/// a circle through them), chained into loops; the outer loop is the one enclosing the most.
/// None where the edges don't close into loops.
pub(super) fn outer_centre(face: &Value, edges: &[Value]) -> Option<[f64; 3]> {
    let name = face["name"].as_str()?;
    let (n, c0) = (v3(&face["plane_normal"])?, v3(&face["centroid"])?);
    let (u, v) = (across(n), cross(n, across(n)));
    let flat = |p: [f64; 3]| -> [f64; 2] {
        let w = [p[0] - c0[0], p[1] - c0[1], p[2] - c0[2]];
        [dot(w, u), dot(w, v)]
    };
    let close = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-4;
    // each edge as points along it, in the face's plane
    let mut pieces: Vec<Vec<[f64; 2]>> = Vec::new();
    for g in edges.iter().filter(|g| g["name"].as_str().is_some_and(|x| x.split('|').any(|p| p == name))) {
        let (s, m, e) = (flat(v3(&g["start"])?), flat(v3(&g["mid"])?), flat(v3(&g["end"])?));
        let full = close(s, e);
        let chord = [e[0] - s[0], e[1] - s[1]];
        let off = if full { f64::INFINITY } else { ((m[0] - s[0]) * chord[1] - (m[1] - s[1]) * chord[0]).abs() / chord[0].hypot(chord[1]) };
        if off < 1e-6 {
            pieces.push(vec![s, e]);
            continue;
        }
        // the circle through the three points (a whole circle: its middle across from its start)
        let (centre, r) = if full {
            let c = [(s[0] + m[0]) / 2.0, (s[1] + m[1]) / 2.0];
            (c, (s[0] - c[0]).hypot(s[1] - c[1]))
        } else {
            let (ax, ay, bx, by, cx, cy) = (s[0], s[1], m[0], m[1], e[0], e[1]);
            let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
            if d.abs() < 1e-12 {
                return None;
            }
            let (a2, b2, c2) = (ax * ax + ay * ay, bx * bx + by * by, cx * cx + cy * cy);
            let c = [(a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d, (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d];
            (c, (ax - c[0]).hypot(ay - c[1]))
        };
        let ang = |p: [f64; 2]| (p[1] - centre[1]).atan2(p[0] - centre[0]);
        let (a0, am) = (ang(s), ang(m));
        let tau = std::f64::consts::TAU;
        // the sweep from start through the middle to the end (a whole turn for a circle)
        let sweep = if full {
            tau * if (am - a0).rem_euclid(tau) < std::f64::consts::PI { 1.0 } else { -1.0 }
        } else {
            let (to_m, to_e) = ((am - a0).rem_euclid(tau), (ang(e) - a0).rem_euclid(tau));
            if to_m < to_e { to_e } else { to_e - tau }
        };
        let k = 256;
        pieces.push((0..=k).map(|i| {
            let t = a0 + sweep * i as f64 / k as f64;
            [centre[0] + r * t.cos(), centre[1] + r * t.sin()]
        }).collect());
    }
    // chained into loops, end to start (an edge may run either way)
    let mut loops: Vec<Vec<[f64; 2]>> = Vec::new();
    while let Some(first) = pieces.pop() {
        let mut lp = first;
        while !close(lp[0], *lp.last().unwrap()) {
            let end = *lp.last().unwrap();
            let k = pieces.iter().position(|p| close(p[0], end) || close(*p.last().unwrap(), end))?;
            let mut p = pieces.swap_remove(k);
            if !close(p[0], end) {
                p.reverse();
            }
            lp.extend(p.into_iter().skip(1));
        }
        loops.push(lp);
    }
    // each loop's area and centre (shoelace); the outer one encloses the most
    let (mut best, mut most) = (None, 0.0f64);
    for lp in &loops {
        let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
        for w in lp.windows(2) {
            let cr = w[0][0] * w[1][1] - w[1][0] * w[0][1];
            a += cr;
            cx += (w[0][0] + w[1][0]) * cr;
            cy += (w[0][1] + w[1][1]) * cr;
        }
        if a.abs() > most {
            most = a.abs();
            best = Some([cx / (3.0 * a), cy / (3.0 * a)]);
        }
    }
    let b = best?;
    Some([0, 1, 2].map(|k| c0[k] + b[0] * u[k] + b[1] * v[k]))
}

/// The face of a part (as `model.faces` gives them, in the part's frame) a mate names: a plane
/// through the point with the normal, or a cylinder of the radius about the axis; the nearest.
pub(super) fn face_for(faces: &[Value], e: &Entity, p: [f64; 3], d: [f64; 3]) -> Option<Value> {
    let tol = 0.01;
    faces
        .iter()
        .filter_map(|f| {
            let c = v3(&f["centroid"])?;
            if e.kind == "plane" {
                let n = v3(&f["plane_normal"])?;
                (dot(n, d).abs() > 1.0 - 1e-6 && dot([c[0] - p[0], c[1] - p[1], c[2] - p[2]], d).abs() < tol).then_some(())?;
            } else {
                let cy = &f["cylinder"];
                let (o, a, r) = (v3(&cy["origin"])?, v3(&cy["axis"])?, cy["radius"].as_f64()?);
                let w = [p[0] - o[0], p[1] - o[1], p[2] - o[2]];
                let along = dot(w, a);
                let off = (dot(w, w) - along * along).max(0.0).sqrt();
                (dot(a, d).abs() > 1.0 - 1e-6 && off < tol && (r - e.radius.unwrap_or(0.0)).abs() < tol).then_some(())?;
            }
            let gap = (0..3).map(|k| (c[k] - p[k]).powi(2)).sum::<f64>();
            Some((gap, f.clone()))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|x| x.1)
}

/// The placements a mate's instance name means, from the top down: `part-1@assembly` (as it was
/// named when mated) is the top level's placement of that number whose name is or holds the
/// part's name (parts renamed since keep their old name in the mate); `sub-1@top/part-1@sub` is
/// that placement inside the subassembly's. None when no single one does.
pub(super) fn occurrence_for(occs: &[Value], component: &str) -> Option<Vec<Value>> {
    let mut path: Vec<Value> = Vec::new();
    let mut parent = json!(0);
    // (a part renamed since the mate was made keeps its old name in the mate: a drawing-type
    // prefix such as `F-001-` changed to `A-001-`, with the number after it the same)
    let core = |s: &str| -> String {
        let b = s.as_bytes();
        let pre = b.len() > 6 && b[0].is_ascii_uppercase() && b[1] == b'-' && b[2..5].iter().all(u8::is_ascii_digit) && b[5] == b'-';
        if pre { s[6..].to_string() } else { s.to_string() }
    };
    for seg in component.split('/') {
        let inst = seg.rsplit_once('@').map_or(seg, |x| x.0);
        let (base, n) = inst.rsplit_once('-')?;
        let n: i64 = n.parse().ok()?;
        let named = |o: &&Value, loose: bool| {
            let name = o["name"].as_str().unwrap_or("");
            let (iname, num) = name.rsplit_once(':').unwrap_or((name, ""));
            num.parse::<i64>().ok() == Some(n) && (iname == base || iname.contains(base) || base.contains(iname) || (loose && core(iname) == core(base)))
        };
        let mut found: Vec<&Value> = occs.iter().filter(|o| o["parent"] == parent).filter(|o| named(o, false)).collect();
        if found.is_empty() {
            found = occs.iter().filter(|o| o["parent"] == parent).filter(|o| named(o, true)).collect();
        }
        if found.len() != 1 {
            if std::env::var_os("SW2SC_TRACE_LEFT").is_some() {
                let names: Vec<&str> = occs.iter().filter(|o| o["parent"] == parent).filter_map(|o| o["name"].as_str()).collect();
                eprintln!("trace-left: {component} | seg {seg} -> {} found among {:?}", found.len(), names);
            }
            return None;
        }
        parent = found[0]["component"].clone();
        path.push(found[0].clone());
    }
    Some(path)
}

/// The placement a joint side holds for a SolidWorks instance (None: the assembly itself): the
/// part's own where it is placed in the assembly, or the subassembly it is in, which moves as one
/// (`id`, `path`, `top`, `transform`). None when the instance isn't in the assembly.
pub(super) fn side_occurrence(occs: &[Value], renamed: &HashMap<String, Vec<Value>>, component: Option<&str>) -> Option<Value> {
    let Some(c) = component else {
        return Some(json!({"id": 0, "path": [0], "top": 0, "transform": [[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]]}));
    };
    let chain = occurrence_for(occs, c).or_else(|| renamed.get(c).cloned())?;
    let top = &chain[0];
    Some(json!({"id": top["id"], "path": [top["id"]], "top": top["id"], "transform": top["transform"]}))
}

/// Of what a mate's record reads as planes and cylinders, the first two that meet as the mate
/// says (coincident planes in one plane, a distance's that far apart, concentric axes on one
/// line, parallel or perpendicular ones so, an angle's at its angle), sides of two different
/// instances first.
pub(super) fn meeting_pair(ents: &[Entity], kind: &str, value: Option<f64>) -> Option<(usize, usize)> {
    let meets = |a: &Entity, b: &Entity| -> bool {
        if a.kind != b.kind {
            return false;
        }
        let c = dot(a.dir, b.dir);
        let par = c.abs() > 1.0 - 1e-6;
        let w = [0, 1, 2].map(|k| b.point[k] - a.point[k]);
        match (kind, a.kind) {
            ("Coincident", "plane") => par && dot(w, a.dir).abs() < 1e-3,
            ("Distance", "plane") => par && value.is_none_or(|v| (dot(w, a.dir).abs() - v).abs() < 1e-3),
            ("Parallel", "plane") => par,
            ("Perpendicular", "plane") => c.abs() < 1e-6,
            ("PlanarAngle", "plane") => value.is_some_and(|v| {
                let g = c.clamp(-1.0, 1.0).acos().to_degrees();
                (g - v).abs() < 1e-2 || (180.0 - g - v).abs() < 1e-2
            }),
            ("Concentric", "cylinder") => {
                let along = dot(w, a.dir);
                par && (dot(w, w) - along * along).max(0.0).sqrt() < 1e-3
            }
            _ => false,
        }
    };
    let pairs: Vec<(usize, usize)> = (0..ents.len()).flat_map(|i| (i + 1..ents.len()).map(move |j| (i, j))).filter(|&(i, j)| meets(&ents[i], &ents[j])).collect();
    pairs.iter().find(|&&(i, j)| ents[i].component != ents[j].component).or(pairs.first()).copied()
}

/// The faces of a part component, in its own frame (evaluated alone, once).
pub(super) fn part_faces(cid: i64, feats: &[Value], next: i64, ev: &mut dyn crate::verify::Evaluator, cache: &mut HashMap<i64, Vec<Value>>, face_time_credit: f64) -> Vec<Value> {
    if cid == 0 {
        return vec![];
    }
    if !cache.contains_key(&cid) {
        if !faces_worth_reading(cid, feats, &*ev, face_time_credit) {
            return vec![];
        }
        let one: Vec<Value> = feats.iter().filter(|f| f["component"] == cid).cloned().collect();
        let d = json!({"format": FORMAT, "name": "part", "units": "mm", "params": [],
                       "components": [{"id": cid, "name": "part", "parent": 0}],
                       "occurrences": [{"id": next + 1, "component": cid, "parent": 0, "name": "part:1",
                                        "transform": [[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]], "grounded": true}],
                       "features": one, "next_id": next + 2});
        cache.insert(cid, ev.faces(&d).and_then(|v| v.as_array().cloned()).unwrap_or_default());
    }
    cache[&cid].clone()
}

/// Whether a part's faces and edges are read: not a part of more STEP than `BIG_PART_BYTES`,
/// nor once the import is `FACES_UNTIL_SECONDS` in (its mates' sides go on frames).
pub(super) fn faces_worth_reading(cid: i64, feats: &[Value], ev: &dyn crate::verify::Evaluator, face_time_credit: f64) -> bool {
    step_bytes(feats, Some(cid)) <= BIG_PART_BYTES && ev.now() < FACES_UNTIL_SECONDS + face_time_credit
}

/// The edges of a part component, in its own frame (evaluated alone, once).
pub(super) fn part_edges(cid: i64, feats: &[Value], next: i64, ev: &mut dyn crate::verify::Evaluator, cache: &mut HashMap<i64, Vec<Value>>, face_time_credit: f64) -> Vec<Value> {
    if cid == 0 {
        return vec![];
    }
    if !cache.contains_key(&cid) {
        if !faces_worth_reading(cid, feats, &*ev, face_time_credit) {
            return vec![];
        }
        let one: Vec<Value> = feats.iter().filter(|f| f["component"] == cid).cloned().collect();
        let d = json!({"format": FORMAT, "name": "part", "units": "mm", "params": [],
                       "components": [{"id": cid, "name": "part", "parent": 0}],
                       "occurrences": [{"id": next + 1, "component": cid, "parent": 0, "name": "part:1",
                                        "transform": [[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]], "grounded": true}],
                       "features": one, "next_id": next + 2});
        cache.insert(cid, ev.edges(&d).and_then(|v| v.as_array().cloned()).unwrap_or_default());
    }
    cache[&cid].clone()
}

/// Instances the mates name that the assembly holds under another name (a part renamed or
/// replaced after the mates were made keeps its old name in them): each is the placement among
/// its parent's whose part has a face where most of what its mates name lies, when exactly one
/// has the most and they are at least four in five.
pub(super) fn renamed_instances(mates: &[crate::mates::Mate], occs: &[Value], feats: &[Value], next: i64, ev: &mut dyn crate::verify::Evaluator, cache: &mut HashMap<i64, Vec<Value>>) -> HashMap<String, Vec<Value>> {
    let mut unknown: Vec<(String, Vec<Entity>)> = Vec::new();
    for e in mates.iter().flat_map(|m| m.entities.iter()) {
        let Some(c) = &e.component else { continue };
        if occurrence_for(occs, c).is_some() {
            continue;
        }
        match unknown.iter_mut().find(|u| &u.0 == c) {
            Some(u) => u.1.push(e.clone()),
            None => unknown.push((c.clone(), vec![e.clone()])),
        }
    }
    // (name, placement chain, share of its faces found, how many)
    let mut picks: Vec<(String, Vec<Value>, f64, usize)> = Vec::new();
    for (c, es) in unknown.iter().take(MAX_RENAMED) {
        let (prefix, parent) = match c.rsplit_once('/') {
            None => (vec![], json!(0)),
            Some((p, _)) => match occurrence_for(occs, p) {
                Some(ch) => {
                    let par = ch.last().unwrap()["component"].clone();
                    (ch, par)
                }
                None => continue,
            },
        };
        let mut scored: Vec<(usize, Vec<Value>)> = Vec::new();
        for o in occs.iter().filter(|o| o["parent"] == parent) {
            let cid = o["component"].as_i64().unwrap_or(0);
            if !feats.iter().any(|f| f["component"] == cid) {
                continue;
            }
            let mut chain = prefix.clone();
            chain.push(o.clone());
            let placed = chain[1..].iter().fold(chain[0]["transform"].clone(), |acc, o| compose(&acc, &o["transform"]));
            let faces = part_faces(cid, feats, next, ev, cache, 0.0);
            let hits = es.iter().filter(|e| face_for(&faces, e, to_local(&placed, e.point, true), to_local(&placed, e.dir, false)).is_some()).count();
            scored.push((hits, chain));
        }
        scored.sort_by_key(|s| std::cmp::Reverse(s.0));
        let need = (es.len() * 4).div_ceil(5).max(1);
        if scored.first().is_some_and(|s| s.0 >= need) && scored.get(1).is_none_or(|s| s.0 < scored[0].0) {
            let (hits, chain) = scored.swap_remove(0);
            picks.push((c.clone(), chain, hits as f64 / es.len() as f64, hits));
        }
    }
    // two names are two instances: a placement goes to the name it fits best, the surest first
    picks.sort_by(|a, b| b.2.total_cmp(&a.2).then(b.3.cmp(&a.3)));
    let mut out = HashMap::new();
    let mut taken: Vec<Value> = Vec::new();
    for (c, chain, share, hits) in picks {
        let id = chain.last().unwrap()["id"].clone();
        if taken.contains(&id) {
            continue;
        }
        if std::env::var_os("SW2SC_TRACE_LEFT").is_some() {
            eprintln!("trace-renamed: {c} -> {} ({hits}, {:.0} %)", chain.last().unwrap()["name"], share * 100.0);
        }
        taken.push(id);
        out.insert(c, chain);
    }
    out
}

/// A placement inside another, in the outer one's parent's frame (both `m[column][row]`).
pub(super) fn compose(outer: &Value, inner: &Value) -> Value {
    let c = |m: &Value, i: usize, k: usize| m[i][k].as_f64().unwrap_or(if i == k { 1.0 } else { 0.0 });
    let cols: Vec<Value> = (0..4)
        .map(|i| {
            let col: Vec<f64> = (0..4).map(|k| (0..4).map(|j| c(outer, j, k) * c(inner, i, j)).sum()).collect();
            json!(col)
        })
        .collect();
    Value::Array(cols)
}
