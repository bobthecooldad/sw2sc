use super::*;

pub(super) fn v3(v: &Value) -> [f64; 3] {
    [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0))
}

/// For each rip sketch, the faces its lines cut open, as [sketch, [points]]: each flat face square
/// to the sketch's normal on whose edges both ends of a line lie (the line projected onto it runs
/// across it from edge to edge), picked at the line's middle.
pub(super) fn rip_faces(d: &Value, faces: &[Value], edges: &[Value], rips: &[String]) -> Value {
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
pub(super) fn extrude_end_planes(feature: &Value, prefix: &Value) -> Vec<Value> {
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
pub(super) fn recorded_draft_faces(d: &DraftRecord, feats: &[Feature], prefix: &Value, faces: &[Value]) -> Vec<Value> {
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
pub(super) fn planar_draft_candidates(f: &Feature, feats: &[Feature], prefix: &Value, faces: &[Value]) -> Vec<Value> {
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
pub(super) fn translation_offsets(selected: &[&Value]) -> Vec<Value> {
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
pub(super) fn move_face_candidates(f: &Feature, feats: &[Feature], prefix: &Value, faces: &[Value]) -> Vec<Value> {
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
pub(super) fn want_face(ctx: &Ctx, f: &Feature, d: &Value) -> Option<(&'static str, Option<i64>)> {
    let mf = f.mirror_face?;
    let src = ctx.feats.iter().find(|x| x.fid == mf.fid).map(|x| x.name.clone());
    let id = src.and_then(|s| d["features"].as_array()?.iter().find(|g| g["name"] == s.as_str()).and_then(|g| g["id"].as_i64()));
    Some((mf.kind(), id))
}

pub(super) fn fits_face(face: &Value, want: &Option<(&'static str, Option<i64>)>, d: &Value) -> bool {
    let Some((kind, id)) = want else { return false };
    let Some(name) = face.get("name").and_then(Value::as_str) else { return false };
    let Some(fc) = fillets::faces_in(&format!("{name}|{name}"), d) else { return false };
    fc.0 .0 == *kind && Some(fc.0 .1) == *id
}

/// Candidate points on the face named by an extrusion's end reference. A side
/// number belongs to the source format, so try the source feature's side faces
/// when there is no direct mapping to a sketch curve. The normal rebuild check
/// still decides whether any candidate is the selected face.
pub(super) fn named_end_faces<'a>(f: &Feature, feats: &[Feature], d: &Value, faces: &'a [Value]) -> Vec<&'a Value> {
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
pub(super) fn extrusion_axis(f: &Feature, feats: &[Feature], planes: &HashMap<String, usize>) -> Option<([f64; 3], [f64; 3])> {
    let sk = feats.iter().find(|x| Some(&x.name) == f.profile.as_ref())?.sketch.as_ref()?;
    let choice = f.profile.as_ref().and_then(|n| planes.get(n)).copied().unwrap_or(0);
    let ([_x, _y, n], origin) = sk.planes.get(choice.min(sk.planes.len().saturating_sub(1)))?.0;
    let norm2: f64 = n.iter().map(|v| v*v).sum();
    if !norm2.is_finite() || (norm2-1.0).abs() > 1e-8 || origin.iter().any(|v| !v.is_finite()) { return None; }
    Some((n, origin.map(|v| v*1000.0)))
}

/// Only parallel planar faces establish a distance along the sketch normal.
pub(super) fn face_axis_offset(face: &Value, n: [f64; 3], origin: [f64; 3]) -> Option<f64> {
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
pub(super) fn named_end_offsets(f: &Feature, feats: &[Feature], d: &Value, faces: &[Value], axis: ([f64; 3], [f64; 3])) -> Vec<f64> {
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

pub(super) fn end_offsets(f: &Feature) -> Vec<f64> {
    if f.end_type == Some(5) {
        let Some(v) = f.depth_mm.filter(|v| v.is_finite() && *v > 0.0) else { return vec![]; };
        vec![-v, v]
    } else { vec![0.0] }
}

/// An end a distance off a face that isn't named: the spans from the sketch plane to that
/// distance either side of each flat face across the extrude.
pub(super) fn offset_face_spans(f: &Feature, feats: &[Feature], faces: &[Value], planes: &HashMap<String, usize>) -> Vec<(&'static str, f64)> {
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
pub(super) fn named_end_spans(f: &Feature, feats: &[Feature], d: &Value, faces: &[Value], planes: &HashMap<String, usize>) -> Vec<(&'static str, f64)> {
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
pub(super) fn named_end_pairs(f: &Feature, feats: &[Feature], d: &Value, faces: &[Value], planes: &HashMap<String, usize>) -> Vec<(&'static str, f64, f64)> {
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
pub(super) fn anchored_end_pair(f: &Feature, feats: &[Feature], d: &Value, faces: &[Value], planes: &HashMap<String, usize>) -> Option<((&'static str, f64), (&'static str, f64, f64))> {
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

pub(super) fn prefer_paired_prefix(plain: Option<&Eval>, pair: Option<&Eval>) -> bool {
    let valid = |r: &Eval| r.errors.is_empty() && r.volume.is_some_and(|v| v.is_finite() && v != 0.0)
        && r.area.is_some_and(f64::is_finite) && r.lo.is_some() && r.hi.is_some() && r.com.is_some();
    match (plain.filter(|r| valid(r)), pair.filter(|r| valid(r))) {
        (Some(a), Some(b)) => geometry_key(a) != geometry_key(b),
        (None, Some(_)) => true,
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn probe_extrude_span(ctx: &mut Ctx, choices: &Choices, picks: &Picks, f: &Feature,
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

pub(super) fn source_kind_has_ends(kind: &str) -> bool {
    matches!(kind, "boss" | "cut" | "revolve" | "revcut")
}

/// A From: Offset on a through-all feature moves its start while leaving its extent unbounded.
pub(super) fn from_offset_span(f: &Feature, offset_mm: f64) -> Option<f64> {
    if f.through_all {
        None
    } else {
        f.depth_mm.filter(|d| *d != 0.0).is_none().then_some(offset_mm)
    }
}

pub(super) fn from_pair_rank(recorded_direction: Option<&str>, direction: &str, edges_off: i64) -> (bool, i64) {
    (recorded_direction.is_some_and(|recorded| recorded != direction), edges_off)
}
