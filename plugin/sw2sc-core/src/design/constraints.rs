use super::*;

// Handle aliases share a construction segment. A coincident profile edge has
// a different role: merging it would change the default revolve axis.
pub(super) fn recovered_line(sk: &mut Sketch, curves: &mut Vec<Value>, line: (u32, u32), (a, b): (usize, usize)) -> String {
    if let Some(i) = sk.lines.iter().enumerate().position(|(i, &segment)| segment == line && sk.construction.contains(&i)) {
        return format!("l{}", i + 1);
    }
    let n = sk.lines.len();
    sk.lines.push(line);
    sk.construction.insert(n);
    let cid = format!("l{}", n + 1);
    curves.push(json!({"a": a, "b": b, "construction": true, "id": cid, "type": "line"}));
    cid
}

/// A rectangle drawn in construction lines carries the profile's dimensions: where a distance
/// between points names one on no drawn curve, those lines are drawn too, under their record
/// numbers, so their relations hold the profile to the points measured.
pub(super) fn tie_measured_points(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>) {
    let drawn = drawn_points(sk);
    let loose = sk.dims.iter().filter(|d| d.cls.starts_with("sgPntPnt"))
        .flat_map(|d| &d.handles).filter(|h| h.cls == "sgPointHandle")
        .filter_map(|h| sk.raw_point_ids.get(h.id as usize).copied().flatten())
        .any(|id| index.contains_key(&id) && !drawn.contains(&id) && Some(id) != sk.origin_point());
    if !loose { return; }
    for (h, line) in sk.record_lines.clone().into_iter().enumerate() {
        let key = curve_key("line", h as u32);
        let Some((a, b, false, true)) = line else { continue };
        if sk.curve_of.contains_key(&key) || !index.contains_key(&a) || !index.contains_key(&b) { continue; }
        let cid = recovered_line(sk, curves, (a, b), (index[&a], index[&b]));
        sk.curve_of.insert(key, cid);
    }
}

pub(super) fn sketch_constraints(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, pts: &mut Vec<Value>) -> (Vec<Value>, Vec<Value>) {
    let mut p = sk.points.clone();
    p.entry(0).or_insert((0.0, 0.0));
    let mut cons: Vec<Value> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    sk.dims_skipped = vec![];
    sk.outside_points.clear();
    sk.offsets = vec![];
    let mut offset_done: HashSet<String> = HashSet::new();
    let mut origin: Vec<u32> = vec![0];
    origin.extend(sk.origin_point());
    let origin_horizontal = sk.origin_external && !sk.curve_of.contains_key(&curve_key("line", 0))
        && p.iter().any(|(pid, (u, v))| *pid != 0 && u.abs() < 1e-12 && v.abs() < 1e-12)
        && sk.relations.iter().any(|r| r.kind == 4 && r.groups.iter().any(|g| g.len() == 1 && g[0].cls == "line" && g[0].id == 0));
    let pidx = |pid: u32| -> Option<usize> { if origin.contains(&pid) { Some(0) } else { index.get(&pid).copied() } };
    let mut p = sk.points.clone();
    p.entry(0).or_insert((0.0, 0.0));
    tie_measured_points(sk, index, curves);
    let raw_preferred = prefer_raw_dimension_points(sk, &p, &origin);
    let mut remaining = Vec::new();
    let mut unwritten = run_dims(sk, &sk.dims.clone(), index, curves, &mut cons, &mut params, &mut offset_done, origin_horizontal, false);
    // phase 2: the curve records' own numbering, per dimension — record curves are materialized
    // as construction from the file's own endpoints and overlaid for this dimension's handles
    // only, so no other dimension's reading can change
    for d in std::mem::take(&mut unwritten) {
        let mut overlay: Vec<((String, u16), String)> = Vec::new();
        for h in &d.handles {
            let kind = if h.cls == "sgLineHandle" { "line" } else if h.cls == "sgArcHandle" { "arc" } else { continue };
            let key = (kind.to_string(), h.id as u16);
            // A dimension can repeat a handle. Save and restore each overlay
            // once, or the second saved value can leak the temporary mapping.
            if overlay.iter().any(|(existing, _)| existing == &key) {
                continue;
            }
            if !sk.srec_geom.contains_key(&key) {
                continue;
            }
            if !sk.srec_of.contains_key(&key) {
                let (pa, pc, pk) = sk.srec_geom[&key];
                let cid;
                if let Some(pk) = pk {
                    let (Some(_), Some(_), Some(&ik)) = (index.get(&pa), index.get(&pc), index.get(&pk)) else { continue };
                    let (a2, c2) = arc_ends(sk, pa, pc, pk);
                    let (Some(&ia2), Some(&ic2)) = (index.get(&a2), index.get(&c2)) else { continue };
                    sk.arcs.push((pa, pc, pk));
                    let n = sk.arcs.len() - 1;
                    sk.construction_arcs.insert(n);
                    cid = format!("a{}", n + 1);
                    curves.push(json!({"a": ia2, "b": ic2, "c": ik, "construction": true, "id": cid, "type": "arc"}));
                } else {
                    let (Some(&ia), Some(&ic)) = (index.get(&pa), index.get(&pc)) else { continue };
                    cid = recovered_line(sk, curves, (pa, pc), (ia, ic));
                }
                sk.srec_of.insert(key.clone(), cid);
            }
            overlay.push((key.clone(), sk.srec_of[&key].clone()));
        }
        if overlay.is_empty() {
            remaining.push(d);
            continue;
        }
        let mut saved = Vec::new();
        for (k, v) in &overlay {
            saved.push((k.clone(), sk.curve_of.get(k).cloned()));
            sk.curve_of.insert(k.clone(), v.clone());
        }
        let left = run_dims(sk, std::slice::from_ref(&d), index, curves, &mut cons, &mut params, &mut offset_done, origin_horizontal, true);
        for (k, old) in saved {
            match old {
                Some(v) => { sk.curve_of.insert(k, v); }
                None => { sk.curve_of.shift_remove(&k); }
            }
        }
        if !left.is_empty() {
            remaining.push(d);
        }
    }
    // A raw-position reading is the last resort after both legacy passes.
    // Equal distances can identify different endpoints and change topology.
    let by_position = record_position_dimensions(sk, &p, &remaining);
    for d in remaining {
        let mut con = None;
        if raw_preferred && ["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"].contains(&d.cls.as_str())
            && d.handles.len() == 2 && d.handles.iter().all(|h| h.cls == "sgPointHandle") {
            let a = sk.raw_point_ids.get(d.handles[0].id as usize).copied().flatten();
            let b = sk.raw_point_ids.get(d.handles[1].id as usize).copied().flatten();
            if let (Some(a), Some(b)) = (a, b) {
                if !are_arc_endpoints(sk, a, b) { con = point_distance(&d.cls, d.value, a, b, &p, pidx); }
            }
        }
        if let (None, Some((kind, (points, lines)))) = (&con, by_position.get(&d.name)) {
            let at = |cid: &String| curves.iter().position(|c| c["id"] == cid.as_str());
            if lines.is_empty() {
                con = point_distance(kind, d.value, points[0], points[1], &p, pidx);
            } else if let Some(ls) = lines.iter().map(at).collect::<Option<Vec<_>>>() {
                let pid = points.first().copied().unwrap_or_else(|| sk.lines[lines[0][1..].parse::<usize>().unwrap() - 1].0);
                if let Some(q) = pidx(pid) {
                    if points.is_empty() {
                        cons.push(json!({"type": "parallel", "a": ls[0], "b": ls[1], "id": format!("k{}", cons.len() + 1)}));
                    }
                    con = Some(obj(json!({"type": "point_line_distance", "p": q, "l": ls[ls.len() - 1]})));
                }
            }
        }
        // an angle on a line only its record names (as dimensions count them), where the two
        // records' lines do stand at that angle
        if con.is_none() && d.cls == "sgAnglDim" && d.handles.len() == 2 && d.handles.iter().all(|h| h.cls == "sgLineHandle")
            && d.handles.iter().any(|h| !sk.curve_of.contains_key(&curve_key("line", h.id)))
        {
            let line = |n: usize| sk.record_lines.get(d.handles[n].id as usize).copied().flatten();
            if let (Some(a), Some(b)) = (line(0), line(1)) {
                if write_turn(sk, &d.name, d.value, &[a, b], &p, index, curves, &mut cons, &mut params) { continue; }
            }
        }
        if con.is_none() && d.cls == "sgSkOffsetDim" && d.value.abs() <= 1e-10 {
            let pname = param_name(&sk.name, &d.name);
            let cindex: HashMap<String, usize> = curves.iter().enumerate()
                .filter_map(|(i, c)| Some((c["id"].as_str()?.to_string(), i))).collect();
            if zero_offset(sk, index, &cindex, &pname, pts, &mut cons) {
                params.push(json!({"name": pname, "expr": repr(0.0), "model": true, "unit": "mm"}));
                continue;
            }
        }
        let mut many = Vec::new();
        if con.is_none() && d.cls == "sgSkOffsetDim" && d.handles.is_empty() {
            many = unnamed_offset(sk, index, curves, &cons, d.value);
            if !many.is_empty() { con = Some(many.remove(0)); }
        }
        if con.is_none() {
            con = circle_edge_distance(sk, &d, &p, index, curves, pts, &mut cons);
        }
        if let Some(mut c) = con {
            let pname = param_name(&sk.name, &d.name);
            c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
            c.insert("param".into(), json!(pname));
            c.insert("value".into(), json!(round(d.value * 1000.0, 9)));
            cons.push(Value::Object(c));
            for mut c in many {
                c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                c.insert("param".into(), json!(pname));
                c.insert("value".into(), json!(round(d.value * 1000.0, 9)));
                cons.push(Value::Object(c));
            }
            params.push(json!({"name": pname, "expr": repr(round(d.value * 1000.0, 9)), "model": true, "unit": "mm"}));
        } else {
            sk.dims_skipped.push(format!("{} ({})", d.name, d.cls));
        }
    }
    for d in sk.dims.clone() {
        let pname = param_name(&sk.name, &d.name);
        let at = cons.iter().position(|c| c["param"] == pname.as_str());
        let had = at.and_then(|n| cons[n].as_object().cloned());
        let Some(c) = origin_distance(sk, &d, index, curves, &had) else { continue };
        match at {
            Some(n) => {
                cons[n]["p"] = c["p"].clone();
                cons[n]["l"] = c["l"].clone();
            }
            None => {
                let mut c = c;
                c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                c.insert("param".into(), json!(pname));
                c.insert("value".into(), json!(round(d.value * 1000.0, 9)));
                cons.push(Value::Object(c));
                params.push(json!({"name": pname, "expr": repr(round(d.value * 1000.0, 9)), "model": true, "unit": "mm"}));
                sk.dims_skipped.retain(|x| *x != format!("{} ({})", d.name, d.cls));
            }
        }
    }
    let relations = relation_constraints(sk, index, curves);
    mark_parallel_angles_reference(&mut cons, &relations);
    for mut c in relations {
        c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
        cons.push(Value::Object(c));
    }
    sk.patterns.clear();
    write_patterns(sk, &p, index, curves, &mut cons, &mut params);
    (cons, params)
}

/// An angle forced by a recorded parallel relation cannot independently drive its lines.
pub(super) fn mark_parallel_angles_reference(cons: &mut [Value], relations: &[Map<String, Value>]) {
    fn pair(c: &Map<String, Value>) -> Option<(u64, u64)> {
        let (a, b) = (c.get("a")?.as_u64()?, c.get("b")?.as_u64()?);
        (a != b).then_some((a.min(b), a.max(b)))
    }
    let parallel: HashSet<_> = relations.iter()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("parallel"))
        .filter_map(pair).collect();
    for c in cons {
        let Some(obj) = c.as_object_mut() else { continue };
        if obj.get("type").and_then(Value::as_str) != Some("angle") { continue; }
        let Some(value) = obj.get("value").and_then(Value::as_f64) else { continue };
        if value.is_finite() && value.sin().abs() < 1e-9
            && pair(obj).is_some_and(|p| parallel.contains(&p)) {
            obj.insert("driven".into(), json!(true));
        }
    }
}

pub(super) fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// A tangent whose line has no curve id of its own, only its record (as dimensions name it):
/// the line with that record's ends, where it does touch the arc or circle.
pub(super) fn record_line_tangent(sk: &Sketch, curves: &[Value], kind: u32, grp: &[Handle]) -> Option<Map<String, Value>> {
    let [a, b] = grp else { return None };
    let (line, arc) = if a.cls == "line" { (a, b) } else { (b, a) };
    if kind != 6 || line.cls != "line" || arc.cls != "arc" || sk.curve_of.contains_key(&curve_key("line", line.id)) {
        return None;
    }
    let &(u, v, ..) = sk.record_lines.get(line.id as usize)?.as_ref()?;
    let l = sk.lines.iter().position(|&(a, b)| (a, b) == (u, v) || (a, b) == (v, u))?;
    let cid = sk.curve_of.get(&curve_key("arc", arc.id))?;
    let n = cid.get(1..)?.parse::<usize>().ok()?.checked_sub(1)?;
    let (centre, radius) = if cid.starts_with('c') {
        let &(c, r) = sk.circles.get(n)?;
        (*sk.points.get(&c)?, r)
    } else {
        let &(s, _, c) = sk.arcs.get(n)?;
        let (s, c) = (*sk.points.get(&s)?, *sk.points.get(&c)?);
        (c, dist(s, c))
    };
    let (p, q) = (*sk.points.get(&u)?, *sk.points.get(&v)?);
    let length = dist(p, q);
    if length <= 1e-7 || ((((centre.0 - p.0) * (q.1 - p.1) - (centre.1 - p.1) * (q.0 - p.0)).abs() / length) - radius).abs() > 1e-9 {
        return None;
    }
    let at = |id: String| curves.iter().position(|c| c["id"] == id.as_str());
    Some(obj(json!({"type": "tangent", "a": at(format!("l{}", l + 1))?, "b": at(cid.clone())?})))
}

/// An offset naming no curves whose curves all have relations of their own: the one pair of
/// parallel lines at that distance, side by side, that no other dimension drives; or else the
/// concentric arcs at that gap, where they all have the same two radii (copies of one wall).
pub(super) fn unnamed_offset(sk: &Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, cons: &[Value], val: f64) -> Vec<Map<String, Value>> {
    const T: f64 = 1e-7;
    if !val.is_finite() || val <= T { return vec![]; }
    let p = &sk.points;
    let cid = |id: &str| curves.iter().position(|c| c["id"] == id);
    let at: HashMap<usize, (f64, f64)> = index.iter().filter_map(|(pid, i)| Some((*i, *p.get(pid)?))).collect();
    let drawn: Vec<usize> = (0..sk.lines.len()).filter(|i| !sk.construction.contains(i)).collect();
    let mut pairs = Vec::new();
    for (k, &i) in drawn.iter().enumerate() {
        for &j in &drawn[k + 1..] {
            let (a, b) = sk.lines[i];
            let (c, d) = sk.lines[j];
            let (a, b, c, d) = (p[&a], p[&b], p[&c], p[&d]);
            let lu = (b.0 - a.0).hypot(b.1 - a.1);
            if lu <= T { continue; }
            let u = ((b.0 - a.0) / lu, (b.1 - a.1) / lu);
            let along = |z: (f64, f64)| (z.0 - a.0) * u.0 + (z.1 - a.1) * u.1;
            let across = |z: (f64, f64)| (z.1 - a.1) * u.0 - (z.0 - a.0) * u.1;
            let side = across(c);
            if (across(d) - side).abs() > T || (side.abs() - val).abs() > T { continue; }
            let (s, e) = (along(c).min(along(d)), along(c).max(along(d)));
            if e.min(lu) - s.max(0.0) <= T { continue; }
            let driven = cons.iter().any(|k| {
                if k["type"] != "point_line_distance" { return false; }
                let (Some(q), Some(l)) = (k["p"].as_u64(), k["l"].as_u64()) else { return false };
                let (Some(&q), Some((la, lb))) = (at.get(&(q as usize)), curves.get(l as usize).and_then(|c| {
                    Some((*at.get(&(c["a"].as_u64()? as usize))?, *at.get(&(c["b"].as_u64()? as usize))?))
                })) else { return false };
                let parallel = ((lb.0 - la.0) * u.1 - (lb.1 - la.1) * u.0).abs() < T;
                let (m, n) = (across(la), across(q));
                parallel && ((m.abs() < T && (n - side).abs() < T) || ((m - side).abs() < T && n.abs() < T))
            });
            if driven { continue; }
            if let (Some(ca), Some(cb), Some(&pa)) = (cid(&format!("l{}", i + 1)), cid(&format!("l{}", j + 1)), index.get(&sk.lines[i].0)) {
                pairs.push((ca, cb, pa, i, j));
            }
        }
    }
    if let [(a, b, q, ..)] = pairs[..] {
        // the value goes on the distance, so it comes first
        return vec![obj(json!({"type": "point_line_distance", "p": q, "l": b})), obj(json!({"type": "parallel", "a": a, "b": b}))];
    }
    // several pairs are one offset where each runs into arcs that far apart in radius (the corners
    // of an offset outline); otherwise which pair it is can't be told
    let radii = |i: usize| -> Vec<f64> {
        let (a, b) = sk.lines[i];
        sk.arcs.iter().enumerate()
            .filter(|(n, arc)| !sk.construction_arcs.contains(n) && [arc.0, arc.1].iter().any(|e| *e == a || *e == b))
            .map(|(_, arc)| dist(p[&arc.0], p[&arc.2]))
            .collect()
    };
    let cornered = pairs.iter().all(|&(.., i, j)| radii(i).iter().any(|r| radii(j).iter().any(|s| ((r - s).abs() - val).abs() < T)));
    if !pairs.is_empty() && cornered {
        return pairs.into_iter().flat_map(|(a, b, q, ..)| {
            [obj(json!({"type": "point_line_distance", "p": q, "l": b})), obj(json!({"type": "parallel", "a": a, "b": b}))]
        }).collect();
    }
    // or where the outline has been edited since: a half round of half the distance closes one
    // pair's ends (an offset path's end cap), and that pair and those running into arcs about
    // one centre that far apart in radius are the offset's
    let capped = |i: usize, j: usize| capped_round(sk, i, j, val);
    if pairs.iter().any(|&(.., i, j)| capped(i, j)) {
        return pairs.into_iter().filter(|&(.., i, j)| capped(i, j) || rounded_corner(sk, i, j, val)).flat_map(|(a, b, q, ..)| {
            [obj(json!({"type": "point_line_distance", "p": q, "l": b})), obj(json!({"type": "parallel", "a": a, "b": b}))]
        }).collect();
    }
    // as many pairs of places as there are dimensions of this value still to write (the same
    // offset drawn twice, say above and below a centre line, each side perhaps in several
    // pieces): each takes one, and since they are equal it makes no difference which
    let mm = round(val * 1000.0, 9);
    let written = cons.iter().filter(|k| k["value"].as_f64() == Some(mm)).filter_map(|k| k["param"].as_str()).collect::<HashSet<_>>().len();
    let waiting = sk.dims.iter().filter(|d| d.cls == "sgSkOffsetDim" && d.handles.is_empty() && (d.value - val).abs() < T)
        .count().saturating_sub(written);
    // (where a line lies, whatever piece of it this is: its direction and distance from the origin)
    let place = |i: usize| -> [i64; 3] {
        let (a, b) = (p[&sk.lines[i].0], p[&sk.lines[i].1]);
        let l = (b.0 - a.0).hypot(b.1 - a.1);
        let mut u = ((b.0 - a.0) / l, (b.1 - a.1) / l);
        if u.1 < -T || (u.1.abs() <= T && u.0 < 0.0) { u = (-u.0, -u.1); }
        [u.0, u.1, a.1 * u.0 - a.0 * u.1].map(|v| (v / T).round() as i64)
    };
    let places: HashSet<[[i64; 3]; 2]> = pairs.iter().map(|&(.., i, j)| { let mut k = [place(i), place(j)]; k.sort(); k }).collect();
    let apart: HashSet<[i64; 3]> = places.iter().flatten().copied().collect();
    if waiting > 0 && places.len() == waiting && apart.len() == 2 * waiting {
        let (a, b, q, ..) = pairs[0];
        return vec![obj(json!({"type": "point_line_distance", "p": q, "l": b})), obj(json!({"type": "parallel", "a": a, "b": b}))];
    }
    let mitred: Vec<Map<String, Value>> = mitred_pairs(sk, val).into_iter().filter_map(|(i, j)| {
        let (a, b) = (cid(&format!("l{}", i + 1))?, cid(&format!("l{}", j + 1))?);
        let &q = index.get(&sk.lines[i].0)?;
        Some([obj(json!({"type": "point_line_distance", "p": q, "l": b})), obj(json!({"type": "parallel", "a": a, "b": b}))])
    }).flatten().collect();
    if !mitred.is_empty() || !pairs.is_empty() {
        return mitred;
    }
    let arcs: Vec<(usize, (f64, f64), f64)> = (0..sk.arcs.len()).filter(|i| !sk.construction_arcs.contains(i))
        .filter_map(|i| Some((cid(&format!("a{}", i + 1))?, p[&sk.arcs[i].2], dist(p[&sk.arcs[i].0], p[&sk.arcs[i].2])))).collect();
    let mut rings = Vec::new();
    for &(a, ca, ra) in &arcs {
        for &(b, cb, rb) in &arcs {
            if dist(ca, cb) < T && (rb - ra - val).abs() < T { rings.push((a, b, ra)); }
        }
    }
    let sized = |c: usize| cons.iter().any(|k| ["diameter", "radius"].contains(&k["type"].as_str().unwrap_or("")) && k["c"] == json!(c));
    let Some(&(_, _, radius)) = rings.first() else { return vec![] };
    if rings.iter().any(|&(a, b, r)| (r - radius).abs() > T || (sized(a) && sized(b))) { return vec![]; }
    rings.into_iter().map(|(a, b, _)| obj(json!({"type": "circle_circle_distance", "a": a, "b": b, "circles": "nested"}))).collect()
}
