use super::*;

pub(super) fn candidates_with(prefix: &Value, fillet: &Feature, feats: &[Feature], ev: &mut dyn Evaluator, known: Option<&[Amap]>, less_one: bool, part: &[PartEdge]) -> Vec<Solution> {
    // (a solid's bends: each SolidWorks edge a SolidCraft edge of its own)
    let distinct = fillet.kind == "sheetconvert";
    let Some((mut every, raw, records)) = body_edges_records(prefix, ev) else { return vec![] };
    // SolidWorks numbers a rib's two flat faces as sides; SolidCraft calls them its start and end
    let ribs: HashSet<i64> = prefix["features"].as_array().into_iter().flatten().filter(|f| f["type"] == "rib").filter_map(|f| f["id"].as_i64()).collect();
    for e in &mut every {
        for face in [&mut e.0 .0, &mut e.0 .1] {
            if face.0 == "end" && ribs.contains(&face.1) {
                *face = ("side", face.1, format!("{RIB_FLAT}{}", face.2));
            }
        }
    }
    if every.is_empty() {
        return vec![];
    }
    let smooth = smooth_pairs(prefix);
    let imports: HashSet<i64> = prefix["features"].as_array().into_iter().flatten().filter(|f| f["type"] == "import").filter_map(|f| f["id"].as_i64()).collect();
    let mut not_seams: Vec<ScEdge> = every
        .iter()
        .filter(|e| {
            let (a, b) = &e.0;
            // (two numbered faces of one plate: a hole's halves, which meet smoothly; two pieces
            // of one curve's face, the same; an imported body's faces are all numbered: two of them
            // are two faces)
            let seam = a.0 == "side" && b.0 == "side" && a.1 == b.1 && ((!imports.contains(&a.1) && a.2.starts_with("face:") && b.2.starts_with("face:")) || a.2 == b.2);
            !seam
        })
        .cloned()
        .collect();
    // the search keeps so many answers: those on edges the part no longer has first
    if !part.is_empty() {
        let there = still_there(part);
        not_seams.sort_by_cached_key(|e| there(&e.1)); // stable
    }
    let sc: Vec<ScEdge> = not_seams.iter().filter(|e| {
        let (a, b) = &e.0;
        !(a.0 == "side" && b.0 == "side" && smooth.contains(&(a.1, key2(&a.2, &b.2))))
    }).cloned().collect();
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
    // a thin extrude's walls are two faces to each of its sketch's curves
    for f in feats_json.iter().filter(|f| !f["thin"].is_null()) {
        let id = f["id"].as_i64().unwrap_or(0);
        for fc in sc.iter().flat_map(|e| [&e.0 .0, &e.0 .1]) {
            let have = curves.entry(id).or_default();
            if fc.1 == id && fc.2.starts_with("wall:") && !have.contains(&fc.2) {
                have.push(fc.2.clone());
            }
        }
    }
    for id in &ribs {
        curves.entry(*id).or_default().extend([format!("{RIB_FLAT}start"), format!("{RIB_FLAT}end")]);
    }
    // a sheet metal plate's numbered faces stand for curves of its sketch too, and an imported
    // body's, and a mirror's or pattern's copies, for the curves they have none of
    for f in feats_json.iter().filter(|f| f["type"].as_str().is_some_and(|t| t.starts_with("sheet_") || matches!(t, "import" | "mirror" | "pattern" | "shell"))) {
        let id = f["id"].as_i64().unwrap_or(0);
        let mut extra: Vec<String> = Vec::new();
        for e in &sc {
            for fc in [&e.0 .0, &e.0 .1] {
                let own = fc.2.starts_with("face:") || (matches!(f["type"].as_str(), Some("sheet_flange" | "sheet_tab")) && fc.0 == "side") || fc.2.starts_with("far:") || fc.2.starts_with("near:") || fc.2.starts_with("inner(") || fc.2.contains('@');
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
        let wanted: HashSet<u32> = fillet.edges.iter().flat_map(|e| [e.0, e.1]).map(|r| r.fid).collect();
        let joined = feats.iter().any(|f| wanted.contains(&f.fid) && f.kind == "boss" &&
            by_name.get(f.name.as_str()).is_some_and(|g| g["operation"] == "join"));
        // the side faces by the numbers of their curves' records, where those say; then as earlier
        // rounds left the faces; then without them, as those may have been another set that only
        // looks right; then with the edges the sketch draws smooth too, as a sketch with
        // several outlines can have a pair of curves that is smooth in one place and not in another
        let mut out: Vec<Solution> = Vec::new();
        let numbered = vec![numbered_faces(fillet, feats, &design_id)];
        let agree: Vec<Amap> = known.unwrap_or(&[]).iter().filter(|k| numbered[0].iter().all(|(r, face)| k.get(r).is_none_or(|x| x == face)))
            .map(|k| k.iter().chain(&numbered[0]).map(|(r, face)| (*r, face.clone())).collect()).collect();
        let (said, more) = (!numbered[0].is_empty(), not_seams.len() > sc.len());
        let tries = [
            (said && !agree.is_empty(), Some(agree.as_slice()), &sc), (said, Some(numbered.as_slice()), &sc), (said && more, Some(numbered.as_slice()), &not_seams),
            (true, known, &sc), (known.is_some_and(|k| !k.is_empty()), None, &sc), (more, None, &not_seams),
        ];
        for (_, known, sc) in tries.into_iter().filter(|x| x.0) {
            if !out.is_empty() { break; }
            out = solve_skipping(&fillet.edges, sc, &design_id, &curves, known, &blends, &fillet.edge_ends, &every, 0, distinct, &|| ev.out_of_time());
            let aliases = if joined { merged_face_edges(prefix, feats, sc, &body_faces(prefix, ev), &wanted, &records) } else { vec![] };
            if !aliases.is_empty() {
                let augmented: Vec<ScEdge> = aliases.iter().chain(sc.iter()).cloned().collect();
                let all: Vec<ScEdge> = every.iter().chain(aliases.iter()).cloned().collect();
                let extra = solve_skipping(&fillet.edges, &augmented, &design_id, &curves, known, &blends, &fillet.edge_ends, &all, 0, distinct, &|| ev.out_of_time());
                for s in extra {
                    let names = |x: &Solution| x.0.iter().map(|p| p.1.clone()).collect::<BTreeSet<_>>();
                    if !out.iter().any(|o| names(o) == names(&s)) { out.push(s); }
                }
            }
        }
        let out = prefer_own_faces(out, fillet, &raw, &every);
        let mut out = include_inherited_edges(out, fillet, &design_id, &sc, prefix, ev);
        out.splice(0..0, shell_loops(fillet, feats, &every));
        let mut out = rank_by_edge_ends(out, fillet, &design_id, &every, &records);
        for s in mirror_seams(fillet, &design_id, &feats_json, &sc) {
            out.retain(|o| o.0 != s.0);
            out.insert(0, s);
        }
        return out;
    }
    let mut more: Vec<Solution> = Vec::new();
    for k in 0..fillet.edges.len() {
        let edges: Vec<Edge> = fillet.edges.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, e)| *e).collect();
        let ends: Vec<Edge> = if fillet.edge_ends.len() == fillet.edges.len() {
            fillet.edge_ends.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, e)| *e).collect()
        } else {
            fillet.edge_ends.clone()
        };
        for s in solve_skipping(&edges, &sc, &design_id, &curves, known, &blends, &ends, &every, 0, distinct, &|| ev.out_of_time()) {
            if more.len() < MAX_SOLUTIONS && !more.iter().any(|m| m.0 == s.0) {
                more.push(s);
            }
        }
    }
    // edges SolidWorks still names that a feature before the fillet took off (a fillet made before
    // a cut that was put in ahead of it later): up to half of them left out
    if more.is_empty() && fillet.edges.len() >= 4 {
        for s in solve_skipping(&fillet.edges, &sc, &design_id, &curves, known, &blends, &fillet.edge_ends, &every, fillet.edges.len() / 2, distinct, &|| ev.out_of_time()) {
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
            for s in solve_skipping(&edges, &sc, &design_id, &curves, known, &blends, &ends, &every, 0, distinct, &|| ev.out_of_time()) {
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
    include_inherited_edges(more, fillet, &design_id, &sc, prefix, ev)
}

/// The edge loops round a shell's inside faces that have as many edges as a fillet or chamfer on
/// the shell's faces names (a tub's floor): SolidWorks can give every inside face one number, so
/// those numbers don't tell its edges apart.
pub(super) fn shell_loops(fillet: &Feature, feats: &[Feature], every: &[ScEdge]) -> Vec<Solution> {
    let on_shell = |r: &FaceRef| r.side && feats.iter().any(|f| f.fid == r.fid && f.kind == "shell");
    if !fillet.edges.iter().all(|e| on_shell(&e.0) || on_shell(&e.1)) {
        return vec![];
    }
    let inner = |f: &ScFace| f.2.starts_with("inner(");
    let mut loops: IndexMap<&ScFace, Vec<(Value, String)>> = IndexMap::new();
    for ((a, b), mid, name) in every.iter().filter(|e| inner(&e.0 .0) && inner(&e.0 .1)) {
        for face in [a, b] {
            loops.entry(face).or_default().push((mid.clone(), name.clone()));
        }
    }
    loops.into_values().filter(|l| l.len() == fillet.edges.len()).map(|l| (l, vec![])).collect()
}

pub(super) fn include_inherited_edges(
    mut solutions: Vec<Solution>, fillet: &Feature, ids: &HashMap<u32, Vec<i64>>,
    sc: &[ScEdge], prefix: &Value, ev: &mut dyn Evaluator,
) -> Vec<Solution> {
    let repeated = |s: &Solution| s.0.iter().map(|x| &x.1).collect::<HashSet<_>>().len() < s.0.len();
    if !solutions.iter().any(repeated) { return solutions; }
    let Some(records) = ev.edges(prefix).and_then(|v| v.as_array().cloned()) else { return solutions; };
    let single_ids: HashMap<u32, i64> = ids.iter().filter_map(|(&fid, ids)|
        (ids.len() == 1).then(|| (fid, ids[0]))).collect();
    let extra: Vec<Solution> = solutions.iter()
        .flat_map(|s| inherited_edge_sets(fillet, &single_ids, sc, &records, &s.0))
        .take(8).collect();
    solutions.splice(0..0, extra);
    solutions
}

/// A sheet metal plate's sides (a base flange from a closed outline) as its sketch's region
/// numbers them: side n is the region's n-th entity, where that is a curve of ours.
pub(super) fn plate_sides(feats: &[Feature], design_id: &HashMap<u32, Vec<i64>>) -> HashMap<FaceRef, ScFace> {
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
pub(super) fn prefer_own_faces(mut out: Vec<Solution>, fillet: &Feature, raw: &[(Value, String)], every: &[ScEdge]) -> Vec<Solution> {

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

pub(super) fn key2(a: &str, b: &str) -> (String, String) {
    if a <= b { (a.into(), b.into()) } else { (b.into(), a.into()) }
}

/// (extrude id, {curve, curve}) for curves of its sketch that meet tangentially.
pub(super) fn smooth_pairs(design: &Value) -> HashSet<(i64, (String, String))> {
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
