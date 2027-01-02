use super::*;

/// Prefer existing selections whose source endpoint faces meet the rebuilt
/// edge's vertices. Split intersections can have identical face pairs.
pub(super) fn rank_by_edge_ends(mut solutions: Vec<Solution>, fillet: &Feature, design_id: &HashMap<u32, Vec<i64>>,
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
pub(super) fn merged_face_edges(prefix: &Value, feats: &[Feature], sc: &[ScEdge], faces: &[Value], wanted: &HashSet<u32>, records: &[Value]) -> Vec<ScEdge> {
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
pub(super) fn numbered_faces(fillet: &Feature, feats: &[Feature], design_id: &HashMap<u32, Vec<i64>>) -> Amap {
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
pub(super) fn mirror_seams(fillet: &Feature, design_id: &HashMap<u32, Vec<i64>>, features: &[Value], sc: &[ScEdge]) -> Option<Solution> {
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
pub(super) const RIB_FLAT: &str = "rib:";
