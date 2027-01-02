use super::*;

/// A JSON [x, y, z] (0 where missing).
pub(super) fn v3_of(v: &Value) -> [f64; 3] {
    [0, 1, 2].map(|k| v.get(k).and_then(Value::as_f64).unwrap_or(0.0))
}

/// Whether arc `n` is construction (marked as read, or added as construction from a curve
/// record).
pub(super) fn construction_arc(sk: &Sketch, n: usize) -> bool {
    sk.arc_construction.contains(&n) || sk.construction_arcs.contains(&n)
}

/// The points standing for something outside the sketch (a model vertex, the origin). Such a
/// record names the other object where a point drawn in the sketch has its flags, so it is known
/// by its place among the point records and has no flag. The sketch cannot move it.
pub(super) fn reference_points(sk: &Sketch) -> HashSet<u32> {
    sk.raw_point_ids.iter().flatten().copied()
        .filter(|id| sk.points.contains_key(id) && !sk.point_flags.contains_key(id)).collect()
}

/// Where the one point of outside geometry lies, when it is off the sketch's origin and a circle
/// is centred on it. (Lines ending on it are no sign: each plane tried costs the search its time.)
pub fn displaced_origin(sk: &Sketch) -> Option<(f64, f64)> {
    let refs: Vec<u32> = reference_points(sk).into_iter().collect();
    let [pid] = refs[..] else { return None };
    let (x, y) = sk.points[&pid];
    let mut drawn = sk.circles.iter().map(|&(c, _)| c);
    let on = |id: u32| id != pid && sk.points.get(&id).is_some_and(|p| (p.0 - x).abs().max((p.1 - y).abs()) < 1e-9);
    (x.abs().max(y.abs()) > 1e-9 && drawn.any(on)).then_some((x, y))
}

/// Put the point standing for the model's origin at the origin. Its record can keep another
/// place. It is the origin where the sketch declares it, no other point stands for outside
/// geometry, and two or more distances of different values that name the point by record position
/// all measure exactly from the origin and none from the place kept.
pub(super) fn settle_origin(sk: &mut Sketch) {
    let refs: Vec<u32> = reference_points(sk).into_iter().collect();
    let [pid] = refs[..] else { return };
    let (x, y) = sk.points[&pid];
    let drawn = sk.lines.iter().any(|&(a, b)| a == pid || b == pid)
        || sk.arcs.iter().any(|&(a, b, c)| [a, b, c].contains(&pid))
        || sk.circles.iter().any(|&(c, _)| c == pid);
    if !sk.origin_external || drawn || x.abs().max(y.abs()) < 1e-9 { return; }
    let Some(h) = sk.raw_point_ids.iter().position(|id| *id == Some(pid)) else { return };
    let mut kept = sk.points.clone();
    kept.entry(0).or_insert((0.0, 0.0));
    let mut moved = kept.clone();
    moved.insert(pid, (0.0, 0.0));
    let mut values = HashSet::new();
    for d in &sk.dims {
        if !DISTANCES.contains(&d.cls.as_str()) || !d.value.is_finite() || d.value.abs() < 1e-9
            || !d.handles.iter().any(|t| t.cls == "sgPointHandle" && t.id as usize == h) { continue; }
        let Some(got) = record_operands(sk, &moved, d, 0, true) else { continue };
        if measured_class(sk, &moved, &d.cls, d.value, &got).is_none_or(|k| k.is_empty())
            || measured_class(sk, &kept, &d.cls, d.value, &got).is_some() { return; }
        values.insert((d.value.abs() * 1e9).round() as i64);
    }
    if values.len() > 1 { sk.points.insert(pid, (0.0, 0.0)); }
}

/// The point standing for the model's origin: the one reference point lying there, or else a
/// detached point for which the relation and both record orders agree.
pub(super) fn external_origin_alias(sk: &Sketch) -> Option<u32> {
    if !sk.origin_external { return None; }
    let here: Vec<u32> = reference_points(sk).into_iter()
        .filter(|id| { let (x, y) = sk.points[id]; x.abs() < 1e-12 && y.abs() < 1e-12 }).collect();
    if let [only] = here[..] { return Some(only); }
    let mut geometry: HashSet<u32> = sk.lines.iter().flat_map(|&(a, b)| [a, b]).collect();
    geometry.extend(sk.arcs.iter().flat_map(|&(a, b, c)| [a, b, c]));
    geometry.extend(sk.circles.iter().map(|&(c, _)| c));
    geometry.extend(sk.ellipses.iter().flat_map(|&(c, m, _)| [c, m]));
    geometry.extend(sk.conics.iter().flat_map(|&(a, b, c, _)| [a, b, c]));
    geometry.extend(sk.splines.iter().flatten().copied());
    geometry.extend(sk.circle_markers.iter().copied());
    let at_origin = |id: u32| sk.points.get(&id).is_some_and(|&(x, y)| x.abs() < 1e-12 && y.abs() < 1e-12);
    let mut aliases = HashSet::new();
    for r in sk.relations.iter().filter(|r| r.kind == 9) {
        for g in &r.groups {
            if g.len() != 2 || g.iter().any(|h| h.cls != "point") { continue; }
            let ids: Option<Vec<u32>> = g.iter().map(|h| {
                let raw = sk.raw_point_ids.get(h.id as usize).copied().flatten()?;
                (sk.point_order.get(h.id as usize) == Some(&raw)).then_some(raw)
            }).collect();
            let Some(ids) = ids else { continue };
            for (a, b) in [(ids[0], ids[1]), (ids[1], ids[0])] {
                if a != b && at_origin(a) && at_origin(b) && !geometry.contains(&a)
                    && geometry.contains(&b) && sk.point_flags.get(&a).copied().unwrap_or(0) == 0 {
                    aliases.insert(a);
                }
            }
        }
    }
    (aliases.len() == 1).then(|| *aliases.iter().next().unwrap())
}

/// Radius records and spline interpolation samples are not separate sketch
/// points unless a written curve or constraint uses them.
pub(super) fn prune_circle_markers(pts: &mut Vec<Value>, curves: &mut [Value], cons: &mut [Value], markers: &HashSet<usize>) {
    if markers.is_empty() { return; }
    let fields = |c: &Value| -> Option<&'static [&'static str]> {
        match c["type"].as_str()? {
            "line" => Some(&["a", "b"]),
            "arc" => Some(&["a", "b", "c"]),
            "circle" => Some(&["c"]),
            "ellipse" => Some(&["c", "m"]),
            "conic" => Some(&["a", "b", "apex"]),
            "spline" => Some(&[]),
            _ => None,
        }
    };
    let mut used = HashSet::new();
    for c in curves.iter() {
        let Some(keys) = fields(c) else { return };
        if c["type"] == "spline" {
            let Some(ids) = c["pts"].as_array() else { return };
            for id in ids {
                let Some(i) = id.as_u64() else { return };
                if i as usize >= pts.len() { return; }
                used.insert(i as usize);
            }
        }
        for &key in keys {
            let Some(i) = c[key].as_u64() else { return };
            if i as usize >= pts.len() { return; }
            used.insert(i as usize);
        }
    }
    for c in cons.iter() {
        for key in ["p", "q"] {
            if let Some(i) = c[key].as_u64() {
                if i as usize >= pts.len() { return; }
                used.insert(i as usize);
            }
        }
        if let Some(i) = c["center"].as_u64() { used.insert(i as usize); }
    }
    let remove: HashSet<usize> = markers.difference(&used).copied().filter(|i| *i != 0).collect();
    if remove.is_empty() { return; }
    let mut remap = vec![0usize; pts.len()];
    let mut next = 0;
    for (i, target) in remap.iter_mut().enumerate() {
        if !remove.contains(&i) { *target = next; next += 1; }
    }
    let mut i = 0;
    pts.retain(|_| { let keep = !remove.contains(&i); i += 1; keep });
    for c in curves {
        if c["type"] == "spline" {
            for id in c["pts"].as_array_mut().unwrap() {
                *id = json!(remap[id.as_u64().unwrap() as usize]);
            }
        }
        for &key in fields(c).unwrap() {
            let old = c[key].as_u64().unwrap() as usize;
            c[key] = json!(remap[old]);
        }
    }
    for c in cons {
        for key in ["p", "q", "center"] {
            if let Some(old) = c[key].as_u64() { c[key] = json!(remap[old as usize]); }
        }
    }
}

/// A SolidCraft sketch feature: the sketch on a custom plane (origin, x and y directions in
/// model space, mm), its points and curves. Sets the sketch's params, offsets, skips.
pub(super) fn retain_sketch_dimensions(feature: &mut Value) {
    let Some(cons) = feature["sketch"]["constraints"].as_array_mut() else { return };
    cons.retain(|c| c.get("param").and_then(Value::as_str).is_some());
    for (i, c) in cons.iter_mut().enumerate() {
        c["id"] = json!(format!("k{}", i + 1));
    }
    let count = cons.len();
    feature["sketch"]["counters"]["k"] = json!(count);
}

pub fn sketch_feature(sk: &mut Sketch, fid: i64, constraints: bool) -> Value {
    if let Some(frame) = sk.saved_text_plane {
        if let Some(i) = sk.planes.iter().position(|(p, _)| crate::features::same_frame(p, &frame)) {
            sk.choice = i;
        }
    }
    sk.ensure_implicit_origin();
    settle_origin(sk);
    let ([x, y, _n], t) = sk.plane().expect("a sketch with a plane");
    let mut pts: Vec<Value> = vec![json!({"fixed": true, "id": "origin", "pos": [0.0, 0.0]})];
    let mut index: IndexMap<u32, usize> = IndexMap::new();
    let points = sk.points.clone();
    let reference = reference_points(sk);
    let fixed_points = sk.fixed_points.clone();
    let origin_pid = sk.origin_point();
    let origin_alias = external_origin_alias(sk);
    let pt = |pid: u32, pts: &mut Vec<Value>, index: &mut IndexMap<u32, usize>| -> usize {
        if let Some(&i) = index.get(&pid) {
            return i;
        }
        let (u, v) = points[&pid];
        if (pid == 0 || Some(pid) == origin_pid || Some(pid) == origin_alias) && u.abs() < 1e-12 && v.abs() < 1e-12 {
            // the sketch origin (SolidWorks' point 1, or 2 where its ids start later; 0 where
            // recovery names it without a record): SolidCraft's fixed origin
            index.insert(pid, 0);
            return 0;
        }
        let i = pts.len();
        index.insert(pid, i);
        pts.push(json!({"fixed": fixed_points.contains(&pid) || reference.contains(&pid), "id": format!("p{pid}"), "pos": [u * 1000.0, v * 1000.0]}));
        i
    };
    let mut curves: Vec<Value> = Vec::new();
    for (n, &(a, c)) in sk.lines.iter().enumerate() {
        let (ia, ic) = (pt(a, &mut pts, &mut index), pt(c, &mut pts, &mut index));
        curves.push(json!({"a": ia, "b": ic, "construction": sk.construction.contains(&n), "id": format!("l{}", n + 1), "type": "line"}));
    }
    for (n, &(_, _, ctr)) in sk.arcs.iter().enumerate() {
        let (a, c) = arc_ends_at(sk, n);
        let (ia, ic, ictr) = (pt(a, &mut pts, &mut index), pt(c, &mut pts, &mut index), pt(ctr, &mut pts, &mut index));
        curves.push(json!({"a": ia, "b": ic, "c": ictr, "construction": construction_arc(sk, n), "id": format!("a{}", n + 1), "type": "arc"}));
    }
    for (n, &(ctr, r)) in sk.circles.iter().enumerate() {
        let ic = pt(ctr, &mut pts, &mut index);
        curves.push(json!({"c": ic, "construction": sk.construction_circles.contains(&n), "id": format!("c{}", n + 1), "r": r * 1000.0, "type": "circle"}));
    }
    for (n, &(ctr, maj, r)) in sk.ellipses.iter().enumerate() {
        let (ic, im) = (pt(ctr, &mut pts, &mut index), pt(maj, &mut pts, &mut index));
        curves.push(json!({"c": ic, "m": im, "construction": false, "id": format!("e{}", n + 1), "r": r * 1000.0, "type": "ellipse"}));
    }
    for (n, &(a, b, apex, rho)) in sk.conics.iter().enumerate() {
        let (ia, ib, ix) = (pt(a, &mut pts, &mut index), pt(b, &mut pts, &mut index), pt(apex, &mut pts, &mut index));
        curves.push(json!({"a": ia, "b": ib, "apex": ix, "rho": rho, "construction": false, "id": format!("n{}", n + 1), "type": "conic"}));
    }
    let mut spline_samples = Vec::new();
    for (n, fit) in sk.splines.iter().enumerate() {
        let Some((degree, knots, controls)) = crate::features::splines::curve(sk, n) else { continue };
        if crate::features::splines::closed_fit(sk, n) {
            let ids: Vec<usize> = fit.iter().map(|&p| pt(p, &mut pts, &mut index)).collect();
            let mut curve = json!({"id": format!("s{}", n+1), "type": "spline", "pts": ids, "degree": 3, "periodic": true});
            if sk.construction_splines.contains(&n) {
                curve["construction"] = json!(true);
            }
            curves.push(curve);
            continue;
        }
        spline_samples.extend(fit.iter().skip(1).take(fit.len()-2).copied());
        let mut ids = vec![pt(fit[0], &mut pts, &mut index)];
        for (k, &(x, y)) in controls.iter().enumerate().skip(1).take(controls.len()-2) {
            ids.push(pts.len());
            pts.push(json!({"id": format!("sp{}_{}", n+1, k), "pos": [x*1000.0, y*1000.0], "fixed": true}));
        }
        ids.push(pt(*fit.last().unwrap(), &mut pts, &mut index));
        let mut curve = json!({"id": format!("s{}", n+1), "type": "spline", "pts": ids, "degree": degree,
                               "control": true, "nurbs": {"knots": knots}});
        if sk.construction_splines.contains(&n) {
            curve["construction"] = json!(true);
        }
        curves.push(curve);
    }
    let mut ids: Vec<u32> = sk.points.keys().copied().collect();
    ids.sort();
    for pid in ids {
        pt(pid, &mut pts, &mut index);
    }
    let plane = json!({"type": "custom", "plane": {"origin": [t[0] * 1000.0, t[1] * 1000.0, t[2] * 1000.0], "x_dir": x, "y_dir": y}});
    let (mut cons, params) = if constraints { sketch_constraints(sk, &index, &mut curves, &mut pts) } else { (vec![], vec![]) };
    let mut markers: HashSet<usize> = sk.circle_markers.iter()
        .filter(|id| sk.point_flags.get(*id) == Some(&0))
        .filter_map(|id| index.get(id).copied()).collect();
    markers.extend(spline_samples.iter().filter_map(|id| index.get(id).copied()));
    // where two curves meet (a virtual sharp) moves with them, unless its record refers to a vertex
    let met: HashSet<u64> = cons.iter_mut().filter_map(|c| {
        let own = c.as_object_mut()?.remove("meet").is_some();
        c["p"].as_u64().filter(|p| own && *p > 0)
    }).collect();
    for pid in sk.unattached.difference(&sk.fixed_points.iter().copied().collect()) {
        if let Some(i) = index.get(pid).filter(|i| met.contains(&(**i as u64))) {
            pts[*i]["fixed"] = json!(false);
        }
    }
    for pid in &sk.outside_points {     // the sketch cannot move another feature's edge
        pts[index[pid]]["fixed"] = json!(true);
    }
    prune_circle_markers(&mut pts, &mut curves, &mut cons, &markers);
    sk.params = params;
    for pattern in &mut sk.patterns {   // by the points' own names
        let at = &mut pattern["kind"]["center"];
        *at = json!(if *at == 0 { "origin".to_string() } else { format!("p{at}") });
    }
    let k = cons.len();
    let mut result = json!({"id": fid, "name": sk.name, "plane": plane, "suppressed": false, "type": "sketch",
           "sketch": {"constraints": cons, "curves": curves, "points": pts,
                      "counters": {"a": sk.arcs.len(), "c": sk.circles.len(), "e": sk.ellipses.len(), "k": k, "l": sk.lines.len(), "n": sk.conics.len(), "s": sk.splines.len()}}});
    if !sk.patterns.is_empty() {
        result["sketch"]["patterns"] = json!(sk.patterns);
        result["sketch"]["counters"]["pat"] = json!(sk.patterns.len());
    }
    if !sk.spatial_lines.is_empty() {
        let wires: Vec<Value> = sk.spatial_lines.iter().map(|(id, a, b)| {
            let points = [a.map(|v| v * 1000.0), b.map(|v| v * 1000.0)];
            json!({"id": format!("w{}", *id as u32 + 1), "space": "component", "pts": points, "fit": points})
        }).collect();
        result["sketch"]["wires"] = json!(wires);
        result["sketch"]["counters"]["w"] = json!(sk.spatial_lines.iter().map(|l| l.0).max().unwrap() as usize + 1);
    }
    if !sk.spatial_points.is_empty() {
        if result["sketch"].get("wires").is_none() { result["sketch"]["wires"] = json!([]); }
        let wires = result["sketch"]["wires"].as_array_mut().unwrap();
        for (pid, p) in &sk.spatial_points {
            let points = [p.map(|v| v * 1000.0)];
            wires.push(json!({"id": format!("q{}", pid + 1), "space": "component", "pts": points, "fit": points}));
        }
        result["sketch"]["counters"]["q"] = json!(sk.spatial_points.iter().map(|p| p.0).max().unwrap() + 1);
    }
    if !sk.spatial_points.is_empty() || !sk.spatial_dims.is_empty() {
        result["sketch"]["view"] = json!({"three_d": true});
    }
    if !sk.spatial_dims.is_empty() {
        // held on the points themselves; a run to a model plane keeps the side it is on
        use crate::features::spatial::Hold;
        let wire = |(hold, i): (Hold, usize)| match hold {
            Hold::Start => json!({"wire": format!("w{}", i + 1), "index": 0}),
            Hold::End => json!({"wire": format!("w{}", i + 1), "index": 1}),
            _ => json!({"wire": format!("q{}", i + 1), "index": 0}),
        };
        let mut held = Vec::new();
        for (nm, value, [a, b]) in &sk.spatial_dims {
            let mut con = if matches!(b.0, Hold::Plane | Hold::Behind) {
                json!({"type": "plane_distance", "p": wire(*a), "plane": (["yz", "xz", "xy"][b.1])})
            } else {
                json!({"type": "distance", "a": wire(*a), "b": wire(*b)})
            };
            if b.0 == Hold::Behind { con["reversed"] = json!(true); }
            let mm = crate::pyfmt::round(value * 1000.0, 9);
            let pname = param_name(&sk.name, nm);
            con["id"] = json!(format!("k{}", k + held.len() + 1));
            con["param"] = json!(pname);
            con["value"] = json!(mm);
            held.push(con);
            sk.params.push(json!({"name": pname, "expr": crate::pyfmt::repr(mm), "model": true, "unit": "mm"}));
        }
        result["sketch"]["counters"]["k"] = json!(k + held.len());
        result["sketch"]["wire_constraints"] = json!(held);
    }
    if sk.saved_text_plane.is_some_and(|p| sk.plane().is_some_and(|q| crate::features::same_frame(&p, &q))) {
        for (i, text) in sk.texts.iter().enumerate() {
            write_stored_text(&mut result, text, i + 1);
        }
    }
    result
}

/// Write stored straight text only where its recorded outline has one corroborated placement on
/// the saved solid. Otherwise leave the ordinary sketch writer's fallback intact.
pub fn sketch_feature_with_saved_text(sk: &mut Sketch, fid: i64, constraints: bool, vertices: &[V3]) -> Value {
    let Some(plane) = unique_saved_text_plane(sk, vertices) else {
        sk.saved_text_plane = None;
        return sketch_feature(sk, fid, constraints);
    };
    sk.choice = plane;
    sk.saved_text_plane = sk.plane();
    sketch_feature(sk, fid, constraints)
}

pub(crate) fn unique_saved_text_plane(sk: &Sketch, vertices: &[V3]) -> Option<usize> {
    const TOL: f64 = 1e-8;
    if sk.texts.is_empty() || vertices.is_empty() {
        return None;
    }
    // a layout that names no font (mode 3) is placed the same way and written as its outlines only
    if sk.texts.iter().any(|text| text.contours.is_empty()) {
        return None;
    }
    let mut local = Vec::new();
    for contour in sk.texts.iter().flat_map(|t| &t.contours) {
        for segment in contour {
            let Some(first) = segment.points.first() else { return None };
            let Some(last) = segment.points.last() else { return None };
            local.push([first[0], first[1]]);
            local.push([last[0], last[1]]);
        }
    }
    if local.is_empty() {
        return None;
    }
    let dist = |a: V3, b: V3| ((a[0]-b[0]).powi(2) + (a[1]-b[1]).powi(2) + (a[2]-b[2]).powi(2)).sqrt();
    let mut placements: Vec<(Vec<V3>, usize)> = Vec::new();
    for (index, (axes, origin)) in sk.planes.iter().map(|(frame, _)| frame).enumerate() {
        let world: Vec<V3> = local.iter().map(|p| [
            origin[0] + p[0] * axes[0][0] + p[1] * axes[1][0],
            origin[1] + p[0] * axes[0][1] + p[1] * axes[1][1],
            origin[2] + p[0] * axes[0][2] + p[1] * axes[1][2],
        ]).collect();
        if world.iter().any(|p| vertices.iter().map(|v| dist(*p, *v)).fold(f64::INFINITY, f64::min) > TOL) {
            continue;
        }
        if placements.iter().any(|(candidate, _)| {
            candidate.iter().zip(&world).all(|(a, b)| dist(*a, *b) <= TOL)
        }) {
            continue;
        }
        placements.push((world, index));
    }
    if placements.len() == 1 { Some(placements[0].1) } else { None }
}

pub(super) fn write_stored_text(feature: &mut Value, text: &crate::features::sketch_text::Text, n: usize) {
    // without a font and size there is no text to link: the outlines are plain fixed curves
    let named = text.font.as_ref().filter(|f| !f.is_empty()).zip(text.height.filter(|h| h.is_finite() && *h > 0.0));
    let link = named.map(|_| format!("j{n}"));
    let mut sketch = feature["sketch"].clone();
    let Some(points) = sketch["points"].as_array_mut() else { return };
    let mut points = std::mem::take(points);
    let Some(curves) = sketch["curves"].as_array_mut() else { return };
    let mut curves = std::mem::take(curves);
    let Some(counters) = sketch["counters"].as_object() else { return };
    let mut line_no = counters.get("l").and_then(Value::as_u64).unwrap_or(0) as usize;
    let point = |p: [f64; 3], points: &mut Vec<Value>| {
        let id = points.len();
        let mut v = json!({"id": format!("text_p{id}"), "pos": [1000.0*p[0], 1000.0*p[1]], "fixed": true});
        if let Some(link) = &link { v["link"] = json!(link); }
        points.push(v);
        id
    };
    for contour in &text.contours {
        let starts: Vec<usize> = contour.iter().map(|segment| point(segment.points[0], &mut points)).collect();
        for (i, segment) in contour.iter().enumerate() {
            let samples: Vec<(f64, f64)> = segment.points.iter().map(|p| (p[0], p[1])).collect();
            if let Some((poles, knots)) = (segment.kind == 2).then(|| crate::features::splines::natural(&samples)).flatten() {
                let mut ids = vec![starts[i]];
                ids.extend(poles[1..poles.len() - 1].iter().map(|&(x, y)| point([x, y, 0.0], &mut points)));
                ids.push(starts[(i + 1) % starts.len()]);
                line_no += 1;
                let mut v = json!({"id": format!("l{line_no}"), "type": "spline", "pts": ids, "degree": 3,
                                   "control": true, "nurbs": {"knots": knots}});
                if let Some(link) = &link { v["link"] = json!(link); }
                curves.push(v);
                continue;
            }
            let mut path = vec![starts[i]];
            if segment.kind == 2 {
                for &sample in segment.points.iter().skip(1).take(segment.points.len().saturating_sub(2)) {
                    path.push(point(sample, &mut points));
                }
            }
            path.push(starts[(i + 1) % starts.len()]);
            for pair in path.windows(2) {
                line_no += 1;
                let mut v = json!({"id": format!("l{line_no}"), "type": "line", "a": pair[0], "b": pair[1]});
                if let Some(link) = &link { v["link"] = json!(link); }
                curves.push(v);
            }
        }
    }
    sketch["points"] = json!(points);
    sketch["curves"] = json!(curves);
    sketch["counters"]["l"] = json!(line_no);
    let Some((font, height)) = named else {
        feature["sketch"] = sketch;
        return;
    };
    sketch["counters"]["j"] = json!(n);
    feature["sketch"] = sketch;
    let added = json!({"id": link, "kind":"text", "frozen":true,
        "source":{"type":"text", "text":text.words, "at":[1000.0*text.display_position[0],1000.0*text.display_position[1]], "font":font, "height":1000.0*height}});
    match feature["sketch"]["links"].as_array_mut() {
        Some(links) => links.push(added),
        None => feature["sketch"]["links"] = json!([added]),
    }
}
