use super::*;

/// The sketch's dimensions as SolidCraft driving dimensions, each with a model parameter named
/// after the SolidWorks one; a dimension whose value doesn't match a reading is left out.
/// The dimension loop, run twice: phase 1 with the point handles' curve table and the
/// value searches; phase 2 (per unwritten dimension, with the curve records' numbering
/// overlaid) without them — they ran in phase 1, and the materialized record curves
/// would only add candidates.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_dims(sk: &mut Sketch, dims: &[crate::features::Dim], index: &IndexMap<u32, usize>, curves: &mut Vec<Value>,
            cons: &mut Vec<Value>, params: &mut Vec<Value>,
            offset_done: &mut HashSet<String>, origin_horizontal: bool, phase2: bool) -> Vec<crate::features::Dim> {
    let mut unwritten: Vec<crate::features::Dim> = Vec::new();
    let cindex: HashMap<String, usize> = curves.iter().enumerate().map(|(n, c)| (c["id"].as_str().unwrap().to_string(), n)).collect();
    let mut p = sk.points.clone();
    p.entry(0).or_insert((0.0, 0.0));
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    // (point handles name point h + 1, shifted where the sketch's ids start later)
    let shift = sk.handle_shift;
    let mut origin: Vec<u32> = vec![0];
    origin.extend(sk.origin_point());
    let pidx = |pid: u32| -> Option<usize> { if origin.contains(&pid) { Some(0) } else { index.get(&pid).copied() } };
    let vertical = vertical_origin_diameters(sk);
    let axis = horizontal_origin_axis(sk);
    let mut by_record = if phase2 { HashMap::new() } else { record_line_dimensions(sk, &p) };
    // what the reader found a dimension's last record to measure exactly comes before any search
    let mut between: HashMap<String, (String, u32, u32)> = HashMap::new();
    let mut gaps: HashMap<String, [(u32, u32, bool); 2]> = HashMap::new();
    let mut turns: HashMap<String, [(u32, u32, bool, bool); 2]> = HashMap::new();
    let rounds = if phase2 { HashMap::new() } else { record_rounds(sk, &p) };
    for m in sk.measured.iter().filter(|m| !phase2 && dims.iter().any(|d| d.name == m.name)) {
        if m.handles[0].cls == "sgArcHandle" {
            let ring = |h: &Handle| sk.record_circles.get(h.id as usize).copied().flatten();
            if let [Some(a), Some(b)] = [ring(&m.handles[0]), ring(&m.handles[1])] { gaps.insert(m.name.clone(), [a, b]); }
        } else if DISTANCES[..3].contains(&m.cls.as_str()) {
            let at = |h: &Handle| sk.raw_point_ids.get(h.id as usize).copied().flatten();
            if let [Some(a), Some(b)] = [at(&m.handles[0]), at(&m.handles[1])] {
                between.insert(m.name.clone(), (m.cls.clone(), a, b));
            }
        } else if m.cls == "sgAnglDim" {
            let line = |h: &Handle| sk.record_lines.get(h.id as usize).copied().flatten();
            if let [Some(a), Some(b)] = [line(&m.handles[0]), line(&m.handles[1])] { turns.insert(m.name.clone(), [a, b]); }
        } else if let Some(Some((reading, _))) = record_line_reading(sk, &p, m) {
            by_record.insert(m.name.clone(), reading);
        }
    }
    for d in dims.iter().cloned() {
        let mut curve_seen = HashSet::new();
        let mut crv: Vec<(String, u16)> = d
            .handles
            .iter()
            .filter(|h| h.cls == "sgLineHandle" || h.cls == "sgArcHandle")
            .map(|h| curve_key(if h.cls == "sgLineHandle" { "line" } else { "arc" }, h.id))
            .filter(|key| curve_seen.insert(key.clone()))
            .collect();
        // a handle whose class wasn't read takes the curve table's, where exactly one fits
        for h in d.handles.iter().filter(|h| h.cls.is_empty()) {
            let (lk, ak) = (curve_key("line", h.id), curve_key("arc", h.id));
            let (has_l, has_a) = (sk.curve_of.contains_key(&lk), sk.curve_of.contains_key(&ak));
            if has_l != has_a {
                let key = if has_l { lk } else { ak };
                if !crv.contains(&key) {
                    crv.push(key);
                }
            }
        }
        let (val, mut cls) = (d.value, d.cls.as_str());
        if DISTANCES.contains(&cls) && !names_point(&d) && crv.len() == 2 && stored_as_distance(sk, &p, &crv, val) {
            cls = "sgAnglDim";
        }
        let mm = val * 1000.0;
        let mut con: Option<Map<String, Value>> = None;
        if let Some((kind, c)) = rounds.get(&d.name).and_then(|(kind, cid)| Some((kind, *cindex.get(cid)?))) {
            let pname = param_name(&sk.name, &d.name);
            cons.push(json!({"type": kind, "c": c, "id": format!("k{}", cons.len() + 1), "param": pname, "value": round(mm, 9)}));
            params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
            continue;
        }
        if let Some(pid) = vertical.get(&d.name).copied() {
            if let Some(pi) = pidx(pid) {
                let (first, second) = if p[&pid].0 >= 0.0 { (0, pi) } else { (pi, 0) };
                let pname = param_name(&sk.name, &d.name);
                let radial = format!("{pname}_radial");
                cons.push(json!({"type": "distance_x", "p": first, "q": second,
                    "id": format!("k{}", cons.len() + 1), "param": radial, "value": round(mm.abs() / 2.0, 9)}));
                params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
                params.push(json!({"name": radial, "expr": format!("{pname} / 2"), "model": true, "unit": "mm"}));
                continue;
            }
        }
        if let Some(reading) = by_record.get(&d.name) {
            let from = pidx(reading.0.first().copied().unwrap_or(reading.1[0].0));
            if write_record_line(sk, &d.name, mm, reading, from, index, curves, cons, params) { continue; }
        }
        if gaps.get(&d.name).is_some_and(|rings| write_gap(sk, &d.name, mm.abs(), rings, &p, index, curves, cons, params)) { continue; }
        if turns.get(&d.name).is_some_and(|lines| write_turn(sk, &d.name, val, lines, &p, index, curves, cons, params)) { continue; }
        if let Some((kind, a, b)) = between.get(&d.name) {
            // along one axis two classes fit: the one it is stored under stands
            let stored = if DISTANCES[..3].contains(&cls) { point_distance(cls, val, *a, *b, &p, pidx) } else { None };
            if let Some(mut c) = stored.or_else(|| point_distance(kind, val, *a, *b, &p, pidx)) {
                let pname = param_name(&sk.name, &d.name);
                c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                c.insert("param".into(), json!(pname));
                c.insert("value".into(), json!(round(mm, 9)));
                cons.push(Value::Object(c));
                params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
                continue;
            }
        }
        let on_axis = axis.is_some_and(|a| d.handles.iter().any(|h| h.cls == "sgLineHandle" && h.id == a));
        if on_axis || (origin_horizontal && ["sgLLDist", "sgPntLineDist"].contains(&cls) && crv.iter().any(|(kind, h)| kind == "line" && *h == 0)) {
            let factor = if sk.diameter_names.contains(&d.name) { 2.0 } else { 1.0 };
            if cls == "sgLLDist" {
                let other: Vec<String> = crv.iter().filter(|(_, h)| (*h != 0 || axis.is_some()) && axis != Some(u32::from(*h)) && sk.curve_of.contains_key(&("line".into(), *h))).map(|(_kind, h)| sk.curve_of[&("line".into(), *h)].clone()).collect();
                if other.len() == 1 && other[0].starts_with('l') && cindex.contains_key(&other[0]) {
                    if let Some(&(a, b)) = other[0][1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) {
                        if (p[&a].1 - p[&b].1).abs() < 1e-9 {
                            for pid in [a, b] {
                                if (p[&pid].1.abs() * factor - val.abs()).abs() < 1e-9 {
                                    if let Some(pi) = pidx(pid) {
                                        let (first, second) = if p[&pid].1 >= 0.0 { (0, pi) } else { (pi, 0) };
                                        con = Some(obj(json!({"type": "distance_y", "p": first, "q": second})));
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                let pts = dimension_point_options(&d.handles, &p, &order, shift, "offset");
                if pts.len() == 1 && pts[0].len() == 1 {
                    let pid = pts[0][0];
                    if (p[&pid].1.abs() * factor - val.abs()).abs() < 1e-9 {
                        if let Some(pi) = pidx(pid) {
                            let (first, second) = if p[&pid].1 >= 0.0 { (0, pi) } else { (pi, 0) };
                            con = Some(obj(json!({"type": "distance_y", "p": first, "q": second})));
                        }
                    }
                }
            }
            if con.is_some() && factor == 2.0 {
                let pname = param_name(&sk.name, &d.name);
                let radial = format!("{pname}_radial");
                let mut c = con.take().unwrap();
                c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                c.insert("param".into(), json!(radial.clone()));
                c.insert("value".into(), json!(round(mm.abs() / 2.0, 9)));
                cons.push(Value::Object(c));
                params.push(json!({"name": pname.clone(), "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
                params.push(json!({"name": radial, "expr": format!("{pname} / 2"), "model": true, "unit": "mm"}));
                continue;
            }
        } else if ["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"].contains(&cls) && !crv.iter().any(|(kind, _)| kind == "arc")
            && (crv.is_empty() || !crv.iter().all(|(kind, _)| kind == "line")) {
            for mode in ["offset", "direct", "position", "position1"] {
                if con.is_some() { break; }
                let pts = dimension_point_options(&d.handles, &p, &order, shift, mode);
                let mut matches = IndexMap::new();
                if pts.len() == 2 && pts.iter().all(|options| !options.is_empty()) {
                    for &a in &pts[0] {
                        for &b in &pts[1] {
                            if let Some(candidate) = point_distance(cls, val, a, b, &p, pidx) {
                                if let Ok(key) = serde_json::to_string(&candidate) {
                                    matches.entry(key).or_insert(candidate);
                                }
                            }
                        }
                    }
                }
                let matched = !matches.is_empty();
                if matches.len() == 1 {
                    con = matches.into_iter().next().map(|(_, value)| value);
                }
                if matched {
                    break;
                }
            }
        } else if cls == "sgPntPntDist" && crv.len() == 2 && crv.iter().all(|(kind, h)| kind == "arc" && sk.curve_of.contains_key(&(kind.clone(), *h))) {
            let mut centres = Vec::new();
            for curve in &crv {
                let cid = &sk.curve_of[curve];
                if cid.starts_with('a') {
                    if let Some(&(_a, _b, ctr)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.arcs.get(n.saturating_sub(1))) {
                        centres.push(ctr);
                    }
                } else if cid.starts_with('c') {
                    if let Some(&(ctr, _r)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.circles.get(n.saturating_sub(1))) {
                        centres.push(ctr);
                    }
                }
            }
            if centres.len() == 2 && centres[0] != centres[1] {
                con = point_distance(cls, val, centres[0], centres[1], &p, pidx);
            }
            // one centre, or two held on one spot: the distance is the gap between the rims
            if con.is_none() && centres.len() == 2 {
                con = concentric_gap(sk, &crv, &cindex, val);
            }
        } else if ["sgPntPntDist", "sgPntLineDist"].contains(&cls) && crv.len() == 2 && crv.iter().all(|(kind, _)| kind == "line") {
            let mut matches = Vec::new();
            for curve in crv.iter().filter(|_| cls == "sgPntPntDist") {
                if let Some(cid) = sk.curve_of.get(curve).filter(|cid| cid.starts_with('l')) {
                    if let Some(&(a, b)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) {
                        if (dist(p[&a], p[&b]) - val).abs() < 1e-9 {
                            matches.push((a, b));
                        }
                    }
                }
            }
            if matches.len() == 1 {
                con = point_distance(cls, val, matches[0].0, matches[0].1, &p, pidx);
            } else if crv.len() == 2 && crv.iter().all(|curve| sk.curve_of.contains_key(curve)) {
                let cids = crv.iter().map(|curve| sk.curve_of[curve].clone()).collect::<Vec<_>>();
                if cids[0] != cids[1] && cids.iter().all(|cid| cid.starts_with('l') && cindex.contains_key(cid)) {
                    let lines = cids.clone().into_iter().map(|cid| cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1)).copied())).collect::<Vec<_>>();
                    if let [Some((a, b)), Some((c, d))] = lines.as_slice() {
                        let (pa, pb, pc, pd) = (p[a], p[b], p[c], p[d]);
                        let (u, v) = ((pb.0 - pa.0, pb.1 - pa.1), (pd.0 - pc.0, pd.1 - pc.1));
                        let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
                        if lu > 0.0 && lv > 0.0 && (u.0 * v.1 - u.1 * v.0).abs() <= 1e-9 * lu * lv {
                            for pid in [a, b] {
                                let distance = ((p[pid].0 - pc.0) * v.1 - (p[pid].1 - pc.1) * v.0).abs() / lv;
                                if (distance - val.abs()).abs() < 1e-9 && pidx(*pid).is_some() {
                                    cons.push(json!({"type": "parallel", "a": cindex[&cids[0]], "b": cindex[&cids[1]], "id": format!("k{}", cons.len() + 1)}));
                                    con = Some(obj(json!({"type": "point_line_distance", "p": pidx(*pid).unwrap(), "l": cindex[&cids[1]]})));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        } else if cls == "sgCircleDim" && crv.len() == 1 && crv[0].0 == "arc" && sk.curve_of.contains_key(&crv[0]) {
            let cid = sk.curve_of[&crv[0]].clone();
            let c = &curves[cindex[&cid]];
            let mut r = c.get("r").and_then(Value::as_f64);
            if r.is_none() {
                // an arc: its radius from its points
                // (a curve read as something else than an arc has no centre: no radius to give)
                let at = |key: &str| c[key].as_u64().and_then(|i| index.iter().find(|(_, v)| **v == i as usize).map(|(k, _)| *k));
                let (ctr, st) = (at("c"), at("a"));
                if let (Some(ctr), Some(st)) = (ctr, st) {
                    r = Some(dist(p[&st], p[&ctr]) * 1000.0);
                }
            }
            if let Some(r) = r {
                if (r - mm).abs() < 1e-6 {
                    con = Some(obj(json!({"type": "radius", "c": cindex[&cid]})));
                } else if (2.0 * r - mm).abs() < 1e-6 {
                    con = Some(obj(json!({"type": "diameter", "c": cindex[&cid]})));
                }
            }
        } else if (cls == "sgPntLineDist" || cls == "sgPntPntDist") && crv.len() == 2 && crv[0].0 != crv[1].0 && crv.iter().any(|(k, _)| k == "arc") && crv.iter().any(|(k, h)| k == "line" && *h == 0 && !sk.curve_of.contains_key(&(k.clone(), *h))) {
            // "line" handle 0 is the sketch origin (mirrors Python design.py sgPntLineDist/sgPntPntDist
            // branch): the sketch reads no real lines, so this handle names the origin. Resolve the arc
            // centre, locate the origin point, and emit the point-to-point distance when it equals value.
            let centre = crv.iter()
                .find(|(k, _)| k == "arc")
                .and_then(|arc_key| sk.curve_of.get(arc_key).cloned())
                .and_then(|cid| {
                    let n: usize = cid.chars().skip(1).take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0);
                    if n < 1 {
                        return None;
                    }
                    if cid.starts_with('c') {
                        sk.circles.get(n - 1).map(|c| c.0)
                    } else if cid.starts_with('a') {
                        sk.arcs.get(n - 1).map(|a| a.2)
                    } else {
                        None
                    }
                });
            // Coincident sketch points can move. Only index zero is the fixed origin.
            if let Some(centre) = centre {
                if let (Some(&(x, y)), Some(q)) = (p.get(&centre), pidx(centre)) {
                    if q != 0 && (x.hypot(y) - val).abs() < 1e-9 {
                        con = Some(obj(json!({"type": "distance", "p": 0, "q": q})));
                    }
                }
            }
        } else if cls == "sgPntLineDist" && crv.len() == 2 && crv.iter().any(|(kind, _)| kind == "arc") && crv.iter().any(|(kind, _)| kind == "line") && crv.iter().all(|key| sk.curve_of.contains_key(key)) {
            let arc_key = crv.iter().find(|(kind, _)| kind == "arc").unwrap();
            let line_key = crv.iter().find(|(kind, _)| kind == "line").unwrap();
            let arc_cid = &sk.curve_of[arc_key];
            let line_cid = &sk.curve_of[line_key];
            let centre = if arc_cid.starts_with('a') {
                arc_cid[1..].parse::<usize>().ok().and_then(|n| sk.arcs.get(n.saturating_sub(1))).map(|a| a.2)
            } else if arc_cid.starts_with('c') {
                arc_cid[1..].parse::<usize>().ok().and_then(|n| sk.circles.get(n.saturating_sub(1))).map(|c| c.0)
            } else {
                None
            };
            if let (Some(centre), true) = (centre, line_cid.starts_with('l') && cindex.contains_key(line_cid)) {
                if let Some(&(a, b)) = line_cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) {
                    let points = &p;
                    let (pa, pb, p) = (p[&a], p[&b], p[&centre]);
                    let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
                    let length = dx.hypot(dy);
                    let distance = if length > 0.0 { ((p.0 - pa.0) * dy - (p.1 - pa.1) * dx).abs() / length } else { -1.0 };
                    // else to the circle's edge, its far side or its near one
                    let n = arc_cid[1..].parse::<usize>().ok().and_then(|n| n.checked_sub(1));
                    let radius = match n {
                        Some(n) if arc_cid.starts_with('c') => sk.circles.get(n).map(|c| c.1),
                        Some(n) => sk.arcs.get(n).map(|a| dist(points[&a.0], p)),
                        None => None,
                    };
                    if (distance - val).abs() < 1e-9 {
                        if let Some(pi) = pidx(centre) {
                            con = Some(obj(json!({"type": "point_line_distance", "p": pi, "l": cindex[line_cid]})));
                        }
                    } else if let (Some(r), Some(&c)) = (radius, cindex.get(arc_cid)) {
                        let far = (distance + r - val).abs() < 1e-9;
                        if distance >= 0.0 && (far || (distance - r - val).abs() < 1e-9) {
                            con = Some(obj(json!({"type": "line_circle_distance", "c": c, "l": cindex[line_cid], "far": far})));
                        }
                    }
                }
            }
        } else if ["sgPntLineDist", "sgPntPntDist"].contains(&cls) && crv.len() == 1 && crv[0].0 == "line" && d.handles.iter().filter(|h| h.cls == "sgPointHandle").count() == 1 {
            let mut direct_ambiguous = false;
            for mode in ["offset", "direct", "position", "position1"] {
                let pts = dimension_point_options(&d.handles, &p, &order, shift, mode);
                let mut matches = IndexMap::new();
                for options in &pts {
                    for &pid in options {
                        for curve in &crv {
                            if curve.0 != "line" {
                                continue;
                            }
                            let Some(cid) = sk.curve_of.get(curve) else { continue };
                            let Some(&ci) = cindex.get(cid) else { continue };
                            let Some(&(a, b)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) else { continue };
                            let (pa, pb) = (p[&a], p[&b]);
                            let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
                            let length = dx.hypot(dy);
                            let distance = if length > 0.0 { ((p[&pid].0 - pa.0) * dy - (p[&pid].1 - pa.1) * dx).abs() / length } else { -1.0 };
                            if let Some(pi) = pidx(pid) {
                                if (distance - val).abs() < 1e-9 {
                                    let candidate = obj(json!({"type": "point_line_distance", "p": pi, "l": ci}));
                                    if let Ok(key) = serde_json::to_string(&candidate) {
                                        matches.entry(key).or_insert(candidate);
                                    }
                                }
                            }
                        }
                    }
                }
                let matched = !matches.is_empty();
                direct_ambiguous = matches.len() > 1;
                if matches.len() == 1 {
                    con = matches.into_iter().next().map(|(_, value)| value);
                }
                if matched {
                    break;
                }
            }
            if con.is_none() && !direct_ambiguous && !phase2 {
                // Check shifted curve handles only after the direct reading fails.
                // The saved distance must identify one point and one emitted line.
                // A line that has a number of its own is no reading of a handle that names none.
                let shifts = curve_shifts(sk);
                let named = named_lines(sk, &d.handles);
                for mode in ["offset", "direct", "position", "position1"] {
                    let mut matches = HashMap::new();
                    for options in dimension_point_options(&d.handles, &p, &order, 0, mode) {
                        for pid in options {
                            let Some(pi) = pidx(pid) else { continue };
                            let Some(&point) = p.get(&pid) else { continue };
                            for shift in &shifts {
                                let h = crv[0].1 as i64 + shift;
                                if !(0..=u16::MAX as i64).contains(&h) { continue; }
                                let Some(cid) = sk.curve_of.get(&("line".into(), h as u16)) else { continue };
                                if *shift != 0 && named.contains(cid) { continue; }
                                let Some(&ci) = cindex.get(cid) else { continue };
                                let Some(n) = cid.strip_prefix('l').and_then(|v| v.parse::<usize>().ok()) else { continue };
                                let Some(&(a, b)) = n.checked_sub(1).and_then(|n| sk.lines.get(n)) else { continue };
                                let (Some(&pa), Some(&pb)) = (p.get(&a), p.get(&b)) else { continue };
                                let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
                                let length = dx.hypot(dy);
                                if length > 0.0 && (((point.0 - pa.0) * dy - (point.1 - pa.1) * dx).abs() / length - val).abs() < 1e-9 {
                                    matches.insert((pi, ci), obj(json!({"type": "point_line_distance", "p": pi, "l": ci})));
                                }
                            }
                        }
                    }
                    if !matches.is_empty() {
                        if matches.len() == 1 { con = matches.into_values().next(); }
                        break;
                    }
                }
            }
        } else if cls == "sgAnglDim" && crv.len() == 2 && crv.iter().all(|(kind, h)| kind == "line" && sk.curve_of.contains_key(&(kind.clone(), *h))) {
            let cids = [sk.curve_of[&crv[0]].clone(), sk.curve_of[&crv[1]].clone()];
            if val.is_finite() && val > 0.0 && val < 2.0*std::f64::consts::PI
                && cids[0] != cids[1] && cids.iter().all(|cid| cid.starts_with('l') && cindex.contains_key(cid)) {
                let lines = cids.clone().map(|cid| cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1)).copied()));
                if let [Some((a0, b0)), Some((a1, b1))] = lines {
                    if let Some((swap, flip)) = angle_fit([p[&a0], p[&b0]], [p[&a1], p[&b1]], val) {
                        con = Some(obj(json!({"type": "angle", "a": cindex[&cids[swap as usize]], "b": cindex[&cids[!swap as usize]], "flip": flip})));
                    }
                }
            }
        } else if cls == "sgLLDist" && crv.len() == 2 && crv.iter().all(|c| sk.curve_of.contains_key(c)) {
            let cids = [sk.curve_of[&crv[0]].clone(), sk.curve_of[&crv[1]].clone()];
            if cids[0] != cids[1] && cids.iter().all(|cid| cid.starts_with('l') && cindex.contains_key(cid)) {
                let lines = cids.clone().map(|cid| cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1)).copied()));
                if let [Some((a, b)), Some((c, d))] = lines {
                    let (pa, pb, pc, pd) = (p[&a], p[&b], p[&c], p[&d]);
                    let (u, v) = ((pb.0 - pa.0, pb.1 - pa.1), (pd.0 - pc.0, pd.1 - pc.1));
                    let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
                    if lu > 0.0 && lv > 0.0 && (u.0 * v.1 - u.1 * v.0).abs() <= 1e-9 * lu * lv {
                        for pid in [a, b] {
                            let distance = ((p[&pid].0 - pc.0) * v.1 - (p[&pid].1 - pc.1) * v.0).abs() / lv;
                            if (distance - val.abs()).abs() < 1e-9 {
                                if let Some(pi) = pidx(pid) {
                                    cons.push(json!({"type": "parallel", "a": cindex[&cids[0]], "b": cindex[&cids[1]], "id": format!("k{}", cons.len() + 1)}));
                                    con = Some(obj(json!({"type": "point_line_distance", "p": pi, "l": cindex[&cids[1]]})));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        if !phase2
            && con.is_none()
            && ["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"].contains(&cls)
            && d.handles.iter().filter(|h| h.cls == "sgPointHandle").count() == 2
        {
            // the handles resolved to no points that fit: the pair is found by the saved value —
            // two emitted point positions at exactly that measure, and only one such pair
            let mut reps: IndexMap<(i64, i64), u32> = IndexMap::new();
            let mut sorted_pids: Vec<u32> = p.keys().copied().collect();
            sorted_pids.sort_unstable();
            for pid in sorted_pids {
                if pidx(pid).is_some() {
                    let key = ((p[&pid].0 * 1e9).round() as i64, (p[&pid].1 * 1e9).round() as i64);
                    reps.entry(key).or_insert(pid);
                }
            }
            let mut keys: Vec<(i64, i64)> = reps.keys().copied().collect();
            keys.sort_unstable();
            let ids: Vec<u32> = keys.iter().map(|k| reps[k]).collect();
            let mut matches: Vec<(u32, u32)> = Vec::new();
            for x in 0..ids.len() {
                for y in (x + 1)..ids.len() {
                    let (a, b) = (ids[x], ids[y]);
                    let ((ax, ay), (bx, by)) = (p[&a], p[&b]);
                    let meas = if cls == "sgPntPntDist" { (bx - ax).hypot(by - ay) } else if cls == "sgPntPntHorDist" { (bx - ax).abs() } else { (by - ay).abs() };
                    if (meas - val).abs() < 1e-9 {
                        matches.push((a, b));
                    }
                }
            }
            if matches.len() == 1 {
                con = point_distance(cls, val, matches[0].0, matches[0].1, &p, &pidx);
            }
        }
        if !phase2 && con.is_none() && cls == "sgCircleDim" {
            // Some circle dimensions have no resolvable arc handle. A unique
            // emitted circle or arc at the recorded radius/diameter can still
            // supply the constraint. Coincident copies count as one geometry.
            let point_at = |v: &Value| -> Option<(f64, f64)> {
                let i = v.as_u64()? as usize;
                let pid = index.iter().find(|(_, n)| **n == i)?.0;
                p.get(pid).copied()
            };
            let mut matches: IndexMap<(i64, i64, i64), (String, &'static str)> = IndexMap::new();
            for curve in curves.iter() {
                let Some(centre) = point_at(&curve["c"]) else { continue };
                let radius = curve.get("r").and_then(Value::as_f64).or_else(|| {
                    if curve["type"] != "arc" { return None; }
                    let start = point_at(&curve["a"])?;
                    Some((start.0 - centre.0).hypot(start.1 - centre.1) * 1000.0)
                });
                let Some(r) = radius else { continue };
                let kind = if (r - mm).abs() < 1e-6 { "radius" }
                    else if (2.0 * r - mm).abs() < 1e-6 { "diameter" }
                    else { continue };
                let key = ((centre.0 * 1e9).round() as i64, (centre.1 * 1e9).round() as i64,
                           (r * 1e9).round() as i64);
                if let Some(id) = curve["id"].as_str() {
                    matches.entry(key).or_insert((id.to_string(), kind));
                }
            }
            if matches.len() == 1 {
                let (id, kind) = matches.into_values().next().unwrap();
                if let Some(&ci) = cindex.get(&id) {
                    con = Some(obj(json!({"type": kind, "c": ci})));
                }
            }
        }
        if !phase2 && con.is_none() && cls == "sgLLDist" && crv.len() == 2 {
            // the handles named no lines read, or lines that don't fit: the pair is found by the
            // saved value instead — two emitted lines exactly parallel at exactly that distance,
            // and only one such pair
            let mut matches: Vec<(usize, usize, u32)> = Vec::new();
            for i in 0..sk.lines.len() {
                for j in (i + 1)..sk.lines.len() {
                    let (ci, cj) = (format!("l{}", i + 1), format!("l{}", j + 1));
                    if !cindex.contains_key(&ci) || !cindex.contains_key(&cj) {
                        continue;
                    }
                    let ((a, b), (c, d)) = (sk.lines[i], sk.lines[j]);
                    let (pa, pb, pc, pd) = (p[&a], p[&b], p[&c], p[&d]);
                    let (u, v) = ((pb.0 - pa.0, pb.1 - pa.1), (pd.0 - pc.0, pd.1 - pc.1));
                    let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
                    if !(lu > 0.0 && lv > 0.0 && (u.0 * v.1 - u.1 * v.0).abs() <= 1e-9 * lu * lv) {
                        continue;
                    }
                    let distances = [a, b].map(|pid| ((p[&pid].0 - pc.0) * v.1 - (p[&pid].1 - pc.1) * v.0).abs() / lv);
                    if distances.iter().all(|distance| (distance - val.abs()).abs() < 1e-9) {
                        if let Some(pid) = [a, b].into_iter().find(|pid| pidx(*pid).is_some()) {
                            matches.push((i, j, pid));
                        }
                    }
                }
            }
            if matches.len() == 1 {
                let (i, j, pid) = matches[0];
                cons.push(json!({"type": "parallel", "a": cindex[&format!("l{}", i + 1)], "b": cindex[&format!("l{}", j + 1)], "id": format!("k{}", cons.len() + 1)}));
                con = Some(obj(json!({"type": "point_line_distance", "p": pidx(pid), "l": cindex[&format!("l{}", j + 1)]})));
            }
        } if cls == "sgSkOffsetDim" {
            let pname = param_name(&sk.name, &d.name);
            let (mut off, mut lp, mut sources) = offset_constraints(sk, index, &cindex, val, &pname, offset_done);
            if off.is_empty() {
                (off, lp, sources) = capped_offset_constraints(sk, index, &cindex, val, &pname, offset_done);
            }
            if off.is_empty() {
                (off, lp, sources) = two_sided_offset(sk, index, &cindex, &d, &pname);
            }
            let mut derived = Vec::new();
            if off.is_empty() {
                (off, lp, sources) = recorded_offset(sk, index, &cindex, &d, &pname);
            }
            if off.is_empty() {
                (off, derived) = outside_offset(sk, index, &cindex, &d, &pname);
                lp = derived.iter().map(|_| pname.clone()).collect();
            }
            if !off.is_empty() {
                sk.offsets.push(json!({"loop": lp, "sources": sources, "param": pname, "value": round(mm, 9)}));
                for mut c in off {
                    c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                    cons.push(Value::Object(c));
                }
                params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
                params.append(&mut derived);
                continue;
            }
            con = ring_offset(sk, &cindex, val, &cons);
        }
        if con.is_none() {
            con = recorded_axis_distance(sk, &d, index);
        }
        if con.is_none() {
            con = recorded_point_axis_distance(sk, &d, index);
        }
        let Some(mut c) = con else {
            unwritten.push(d.clone());
            continue;
        };
        let pname = param_name(&sk.name, &d.name);
        c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
        c.insert("param".into(), json!(pname));
        let is_angle = cls == "sgAnglDim";
        c.insert("value".into(), json!(if is_angle { val } else { round(mm, 9) }));
        cons.push(Value::Object(c));
        params.push(json!({"name": pname, "expr": if is_angle { format!("{} deg", repr(round(val.to_degrees(), 9))) } else { repr(round(mm, 9)) },
                           "model": true, "unit": if is_angle { "deg" } else { "mm" }}));
    }
    unwritten
}
