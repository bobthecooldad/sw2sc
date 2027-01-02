use super::*;

/// The part's sheet metal settings as the design's sheet metal rule, where it has any.
pub fn sheet_rules(feats: &[Feature]) -> Option<Value> {
    let f = feats.iter().find(|f| f.kind == "sheetrule")?;
    // (each value as read with the feature, else from its sheet metal rule record)
    let rec = f.rule.as_ref();
    // a part that bends by a bend table or deduction keeps no K-factor: the folded part doesn't
    // depend on it, only its flat pattern; SolidWorks' default (0.5) stands in
    let k = f.k_factor.or(rec.map(|r| r.k_factor)).unwrap_or(0.5);
    // a sharp bend (radius 0) SolidCraft takes as a tiny radius, as its own message says
    let radius = f.radius_mm.or(rec.map(|r| r.bend_radius)).unwrap_or(0.0).max(0.001);
    let thickness = f.thin_mm.or(rec.map(|r| r.thickness)).unwrap_or(1.0);
    let mut rule = json!({"name": f.name, "thickness": repr(round(thickness, 9)),
                          "bend_radius": repr(round(radius, 9)), "k_factor": repr(round(k, 9))});
    // the gap an edge flange's flanges leave where they meet at a corner (its D8; SolidCraft
    // keeps it as the rule's, for all corners: the first edge flange's that gives one)
    if let Some(g) = feats.iter().filter(|x| x.kind == "sheetedge").find_map(|x| x.hole.get("gap_mm").and_then(Value::as_f64)) {
        rule["gap"] = json!(repr(round(g, 9)));
        // and SolidWorks closes such a corner without cutting a relief there (the bends run on
        // to the corner; a relief there is a cut of its own): SolidCraft's tear, not its notch
        rule["corner_relief_shape"] = json!("tear");
    }
    Some(json!({"rules": [rule], "active": f.name}))
}

/// The extent of an extrude its feature ends at a point of an earlier sketch, following that point,
/// where the point is written and lies exactly at the depth found; None where not.
pub(super) fn end_at_sketch_point(n: usize, feats: &[Feature], out: &[Value]) -> Option<Value> {
    let g = &out[n];
    let f = feats.iter().find(|f| g["name"] == f.name.as_str() && (f.kind == "boss" || f.kind == "cut"))?;
    let ext = g["extent"].as_object()?;
    let (sid, pid) = f.end_point.filter(|_| f.end_type == Some(3))?;
    let sign = match ext.get("direction")?.as_str()? { "positive" => 1.0, "negative" => -1.0, _ => return None };
    if ext.len() != 3 || !ext.contains_key("convention") {
        return None;
    }
    let depth: f64 = ext.get("distance")?.as_str()?.parse().ok()?;
    let sources: Vec<&Feature> = feats.iter().filter(|x| x.fid == sid && x.kind == "sketch").collect();
    let [source] = sources.as_slice() else { return None };
    let before = || out[..n].iter().filter(|x| x["type"] == "sketch" && x["plane"]["type"] == "custom");
    let mut named = before().filter(|x| x["name"] == source.name.as_str());
    let (source, None) = (named.next()?, named.next()) else { return None };
    let own = before().find(|x| x["id"] == g["sketch"])?;
    let id = format!("p{pid}");
    let point = source["sketch"]["points"].as_array()?.iter().find(|p| p["id"] == id.as_str())?;
    let v3 = |s: &Value, key: &str| -> Option<[f64; 3]> {
        let a = s["plane"]["plane"][key].as_array()?;
        Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
    };
    let (to, tx, ty) = (v3(source, "origin")?, v3(source, "x_dir")?, v3(source, "y_dir")?);
    let (start, x, y) = (v3(own, "origin")?, v3(own, "x_dir")?, v3(own, "y_dir")?);
    let (u, v) = (point["pos"][0].as_f64()?, point["pos"][1].as_f64()?);
    let at: [f64; 3] = std::array::from_fn(|k| to[k] + u * tx[k] + v * ty[k]);
    let normal = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    let run: f64 = (0..3).map(|k| (at[k] - start[k]) * normal[k]).sum();
    if (run - depth * sign).abs() > 1e-6 {
        return None;
    }
    let mut held = g["extent"].clone();
    held["distance"] = json!("0");
    held["to"] = json!(at.map(|v| round(v, 9) + 0.0));
    held["to_ref"] = json!({"type": "sketch_point", "sketch": source["id"], "point": id});
    Some(held)
}

/// The design from its features: the model parameters the sketches' dimensions, the extrudes'
/// depths and the fillets' radii drive.
pub fn design_tail(name: &str, feats: &[Feature], mut out: Vec<Value>, nid: i64) -> Value {
    let written: HashSet<String> = out.iter().map(|g| g["name"].as_str().unwrap_or("").to_string()).collect();
    let mut params: Vec<Value> = Vec::new();
    for f in feats.iter().filter(|f| f.kind == "sketch" && written.contains(&f.name)) {
        params.extend(f.sketch.as_ref().unwrap().params.iter().cloned());
    }
    // A shared sketch copy has the same dimensions as the original sketch.
    // Keep its named parameters and make them follow the original dimensions.
    let by_name: HashMap<String, Value> = params.iter().filter_map(|p|
        Some((p["name"].as_str()?.to_string(), p.clone()))).collect();
    for f in feats.iter().filter(|f| f.kind == "sketch" && written.contains(&f.name)) {
        let Some(how) = f.sketch.as_ref().and_then(|s| s.planes.first()).map(|p| p.1.as_str()) else { continue };
        let Some((source, _)) = how.strip_prefix("shared sketch: ").and_then(|s| s.split_once("'s ")) else { continue };
        let prefix = param_name(&f.name, "D1"); let prefix = &prefix[..prefix.len()-2];
        let base = param_name(source, "D1"); let base = &base[..base.len()-2];
        for p in &mut params {
            let Some(suffix) = p["name"].as_str().and_then(|n| n.strip_prefix(prefix)) else { continue };
            let Some(other) = by_name.get(&format!("{base}{suffix}")) else { continue };
            if p["expr"] == other["expr"] && p["unit"] == other["unit"] { p["expr"] = other["name"].clone(); }
        }
    }
    for f in feats.iter().filter(|f| (f.kind == "fillet" || f.kind == "chamfer") && !f.full_round && written.contains(&f.name)) {
        params.push(json!({"name": param_name(&f.name, "D1"), "expr": repr(round(f.radius_mm.unwrap_or(0.0), 9)), "model": true, "unit": "mm"}));
        let meeting = format!("{}{MEETING}", f.name);
        if out.iter().any(|g| g["name"].as_str().is_some_and(|n| n == f.name || n == meeting) && g.get("edge_radii").is_some()) {
            for (name, size) in &f.variable_radii_mm {
                params.push(json!({"name": param_name(&f.name, name), "expr": repr(round(*size, 9)), "model": true, "unit": "mm"}));
            }
        }
    }
    // (a draft's angle as its parameter only where it was written so: one placed by its pick's
    // faces writes it as it is)
    let by_param = |f: &Feature| out.iter().any(|g| g["name"].as_str() == Some(f.name.as_str()) && g["angle"].as_str() == Some(param_name(&f.name, "D1").as_str()));
    for f in feats.iter().filter(|f| f.kind == "draft" && written.contains(&f.name) && by_param(f)) {
        params.push(json!({"name": param_name(&f.name, "D1"), "expr": format!("{} deg", repr(round(f.draft_deg.unwrap_or(0.0), 9))), "model": true, "unit": "deg"}));
    }
    for f in feats.iter().filter(|f| f.kind == "moveface" && written.contains(&f.name)) {
        params.push(json!({"name": param_name(&f.name, "D1"), "expr": repr(round(f.move_mm.unwrap_or(0.0), 9)), "model": true, "unit": "mm"}));
    }
    for f in feats.iter().filter(|f| f.kind == "rib" && written.contains(&f.name)) {
        params.push(json!({"name": param_name(&f.name, "D1"), "expr": repr(round(f.thin_mm.unwrap_or(0.0), 9)), "model": true, "unit": "mm"}));
    }
    for f in feats.iter().filter(|f| f.kind == "rib" && written.contains(&f.name)) {
        if let Some(a) = f.draft_deg {
            params.push(json!({"name": param_name(&f.name, "D3"), "expr": format!("{} deg", repr(round(a, 9))), "model": true, "unit": "deg"}));
        }
    }
    for f in feats.iter().filter(|f| f.kind == "framemember" && written.contains(&f.name)) {
        params.extend(frame_member_parameters(f));
    }
    for f in feats.iter().filter(|f| f.kind == "rib") {
        let half = format!("{}_half", param_name(&f.name, "D1"));
        let used = |g: &Value| g["sketch"].get("constraints").and_then(Value::as_array).is_some_and(|cons| cons.iter().any(|c| c["param"] == json!(half)));
        if out.iter().any(used) {
            params.push(json!({"name": half, "expr": format!("{} / 2", param_name(&f.name, "D1")), "model": true, "unit": "mm"}));
        }
    }
    for f in feats.iter().filter(|f| f.kind == "chamfer" && written.contains(&f.name)) {
        if let Some(d2) = f.chamfer_mm2 {
            params.push(json!({"name": param_name(&f.name, f.chamfer_dim2), "expr": repr(round(d2, 9)), "model": true, "unit": "mm"}));
        }
    }
    for f in feats.iter().filter(|f| f.kind == "hole" && written.contains(&f.name)) {
        for (k, v) in &f.hole {
            if ["diameter", "depth", "cs_diameter", "cb_diameter", "cb_depth"].contains(&k.as_str()) {
                params.push(json!({"name": param_name(&f.name, k), "expr": crate::pyfmt::str_num(v), "model": true, "unit": "mm"}));
            }
        }
    }
    for f in feats.iter().filter(|f| f.circle_mm.is_some()) {
        if out.iter().any(|g| g["name"] == f.name.as_str() && g["type"] == "sweep") {
            let pname = param_name(&f.name, f.thread.get("dim").and_then(Value::as_str).unwrap_or("D1"));
            params.push(json!({"name": pname, "expr": repr(round(f.circle_mm.unwrap(), 9)), "model": true, "unit": "mm"}));
        }
    }
    let shells: HashMap<&str, &Feature> = feats.iter().filter(|f| f.kind == "shell")
        .map(|f| (f.name.as_str(), f)).collect();
    for n in 0..out.len() {
        // A shell represented by a cylindrical cut has its own thickness parameter and
        // a radius and depth linked to the original boss dimensions.
        if out[n]["type"] == "extrude" {
            if let Some(shell) = out[n]["name"].as_str().and_then(|name| shells.get(name)) {
                if let Some((_, _, ps)) = crate::shell_cylinder::shell_cylinder(feats, &out[..n], shell, 0) {
                    params.extend(ps);
                    continue;
                }
            }
        }
        // each extrude's depth as a model parameter, named after SolidWorks' D1@<feature>
        if out[n].get("type").and_then(Value::as_str) != Some("extrude") {
            continue;
        }
        if let Some(held) = end_at_sketch_point(n, feats, &out) {
            out[n]["extent"] = held;    // it has no depth of its own
            continue;
        }
        let g = &mut out[n];
        let through = g["extent"].get("through_all").and_then(Value::as_bool).unwrap_or(false);
        if g.get("extent").is_some_and(|e| e.is_object()) && !through {
            let pname = param_name(g["name"].as_str().unwrap_or(""), "D1");
            let field = if g["extent"].get("to_offset").is_some() { "to_offset" } else { "distance" };
            params.push(json!({"name": pname, "expr": g["extent"][field].clone(), "model": true, "unit": "mm"}));
            g["extent"][field] = json!(pname);
            if let Some(depth2) = g["extent"].get("distance2").cloned() {
                let pname2 = param_name(g["name"].as_str().unwrap_or(""), "D2");
                params.push(json!({"name": pname2, "expr": depth2, "model": true, "unit": "mm"}));
                g["extent"]["distance2"] = json!(pname2);
            }
        }
    }
    for g in &out {     // each extrude's draft angles, D3 and D4
        let name = g["name"].as_str().unwrap_or("");
        let Some(sides) = feats.iter().find(|f| f.name == name && (f.kind == "boss" || f.kind == "cut")).and_then(|f| f.draft_deg_sides) else { continue };
        for (field, k, v) in [("taper", "D3", sides[0]), ("taper2", "D4", sides[1])] {
            let pname = param_name(name, k);
            if let Some(v) = v.filter(|_| g["extent"][field].as_str().is_some_and(|t| t.trim_start_matches('-') == pname)) {
                params.push(json!({"name": pname, "expr": format!("{} deg", repr(round(v, 9))), "model": true, "unit": "deg"}));
            }
        }
    }
    let used: HashSet<String> = out.iter().filter(|g| g["type"] == "sketch")
        .filter_map(|g| g["sketch"]["constraints"].as_array()).flatten()
        .filter_map(|c| c["param"].as_str().map(String::from)).collect();
    for f in feats.iter().filter(|f| f.kind == "boss") {
        let pname = param_name(&f.name, "D1");
        if let Some(h) = f.depth_mm.filter(|_| used.contains(&pname) && !params.iter().any(|p| p["name"] == pname)) {
            params.push(json!({"name":pname,"expr":repr(round(h, 9)),"model":true,"unit":"mm"}));
        }
    }
    for p in params.clone() {
        let Some(name) = p["name"].as_str() else { continue };
        let derived = format!("{name}_radius");
        if used.contains(&derived) && !params.iter().any(|p| p["name"] == derived) {
            params.push(json!({"name":derived,"expr":format!("{name} / 2"),"model":true,"unit":"mm"}));
        }
    }
    crate::redundant::mark(&mut out, &mut params);
    share_sketch_params(&out, &mut params);
    imported_anchors::link(&mut out, feats);
    link_hole_points(&mut out);
    let nid = crate::thread_profiles::apply(feats, &mut out, nid);
    let mut d = json!({"format": "solidcraft/55", "name": name, "units": "mm", "params": params, "features": out, "next_id": nid});
    if let Some(sheet) = sheet_rules(feats) {
        d["sheet"] = sheet;
    }
    d
}

/// A hole's point that nothing in its own sketch places, but that lies on a dimensioned point of an
/// earlier layout sketch no feature uses, is placed by that sketch in SolidWorks: project the point
/// into the hole's sketch, so the holes follow the dimension.
pub(super) fn link_hole_points(features: &mut [Value]) {
    fn world(f: &Value, p: &Value) -> Option<[f64; 3]> {
        let v3 = |key: &str| -> Option<[f64; 3]> {
            let a = f["plane"]["plane"][key].as_array()?;
            Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
        };
        let (o, x, y) = (v3("origin")?, v3("x_dir")?, v3("y_dir")?);
        let (u, v) = (p["pos"][0].as_f64()?, p["pos"][1].as_f64()?);
        Some(std::array::from_fn(|k| o[k] + u * x[k] + v * y[k]))
    }
    // a projected point falls onto the sketch's plane, so a layout on a parallel plane serves
    fn projects_to(sketch: &Value, from: [f64; 3], to: [f64; 3]) -> bool {
        let axis = |key: &str| -> [f64; 3] { std::array::from_fn(|k| sketch["plane"]["plane"][key][k].as_f64().unwrap_or(0.0)) };
        let d: [f64; 3] = std::array::from_fn(|k| from[k] - to[k]);
        [axis("x_dir"), axis("y_dir")].iter().all(|a| (0..3).map(|k| a[k] * d[k]).sum::<f64>().abs() < 1e-6)
    }
    let used: Vec<Value> = features.iter()
        .flat_map(|f| [f["sketch"].clone(), f["points"]["sketch"].clone()])
        .filter(Value::is_number).collect();
    let mut links = Vec::new();
    for hole in features.iter().filter(|f| f["type"] == "hole") {
        let Some(at) = features.iter().position(|f| f["type"] == "sketch" && f["id"] == hole["points"]["sketch"]) else { continue };
        let own = &features[at];
        let constraints = own["sketch"]["constraints"].as_array();
        // nothing but points held onto copies of the places the holes come from
        if constraints.is_some_and(|c| c.iter().any(|c| c["type"] != "coincident")) || own["sketch"].get("links").is_some() {
            continue;
        }
        let points: &[Value] = own["sketch"]["points"].as_array().map_or(&[], Vec::as_slice);
        let mut here = Vec::new();
        for id in hole["points"]["ids"].as_array().into_iter().flatten() {
            let Some(k) = points.iter().position(|p| p["id"] == *id && p["fixed"] != true) else { continue };
            // the hole's own point, or the fixed one it is coincident with
            let held = constraints.into_iter().flatten().find_map(|c| {
                let (p, q) = (c["p"].as_u64()? as usize, c["q"].as_u64()? as usize);
                (p == k).then_some(q).or((q == k).then_some(p))
            });
            let point = match held {
                Some(other) if points.get(other).is_some_and(|p| p["fixed"] == true) => &points[other],
                Some(_) => continue,
                None => &points[k],
            };
            let Some(here_at) = world(own, point) else { continue };
            let mut found = Vec::new();
            for source in features[..at].iter().filter(|f| f["type"] == "sketch" && !used.contains(&f["id"])) {
                if !source["sketch"]["constraints"].as_array().is_some_and(|c| c.iter().any(|c| c.get("param").is_some())) {
                    continue;
                }
                // the first of a sketch's points at the place: any others there are coincident with it
                if let Some(p) = source["sketch"]["points"].as_array().into_iter().flatten().skip(1)
                    .find(|p| world(source, p).is_some_and(|w| projects_to(own, w, here_at))) {
                    found.push((source["id"].clone(), p["id"].clone()));
                }
            }
            if let [one] = found.as_slice() {
                here.push((point["id"].clone(), one.clone()));
            }
        }
        if !here.is_empty() {
            links.push((at, here));
        }
    }
    for (at, here) in links {
        let sketch = &mut features[at]["sketch"];
        let mut list = Vec::new();
        for (n, (id, (source, point))) in here.into_iter().enumerate() {
            let link = format!("j{}", n + 1);
            if let Some(p) = sketch["points"].as_array_mut().and_then(|a| a.iter_mut().find(|p| p["id"] == id)) {
                p["fixed"] = json!(true);
                p["link"] = json!(link);
                list.push(json!({"id": link, "kind": "project",
                                 "source": {"type": "sketch_point", "sketch": source, "point": point}}));
            }
        }
        sketch["counters"]["j"] = json!(list.len());
        sketch["links"] = json!(list);
    }
}

/// Where the points and curves a sketch constraint names stand.
pub(super) fn placed_on(sketch: &Value, constraint: &Value) -> Vec<Value> {
    let point = |i: &Value| i.as_u64().map(|i| sketch["points"][i as usize]["pos"].clone());
    let curve = |i: &Value| i.as_u64().map(|i| {
        let c = &sketch["curves"][i as usize];
        json!([c["type"], point(&c["a"]), point(&c["b"]), point(&c["c"]), c["r"]])
    });
    ["p", "q", "center"].iter().map(|k| json!(point(&constraint[*k])))
        .chain(["a", "b", "c", "l"].iter().map(|k| json!(curve(&constraint[*k])))).collect()
}

/// A sketch used by two features is read once for each, the later ones as `name<n>`. Their dimensions
/// are one dimension in SolidWorks, so each copy's parameter follows the first's.
pub(super) fn share_sketch_params(features: &[Value], params: &mut [Value]) {
    let sketch = |name: &str| features.iter().find(|f| f["type"] == "sketch" && f["name"] == name).map(|f| &f["sketch"]);
    let mut shared: Vec<(String, String)> = Vec::new();
    for f in features.iter().filter(|f| f["type"] == "sketch") {
        let Some(name) = f["name"].as_str() else { continue };
        let Some((base, n)) = name.strip_suffix('>').and_then(|s| s.rsplit_once('<')) else { continue };
        let Some(first) = sketch(base) else { continue };
        if n.parse::<u32>().is_err() {
            continue;
        }
        for c in f["sketch"]["constraints"].as_array().into_iter().flatten() {
            let Some(own) = c["param"].as_str() else { continue };
            // the same dimension on the same geometry (a copy can leave out a curve, which
            // numbers its curves differently)
            let there = placed_on(&f["sketch"], c);
            let same = first["constraints"].as_array().into_iter().flatten()
                .find(|x| x["type"] == c["type"] && x["value"] == c["value"] && placed_on(first, x) == there);
            if let Some(theirs) = same.and_then(|x| x["param"].as_str()) {
                shared.push((own.to_string(), theirs.to_string()));
            }
        }
    }
    for (own, theirs) in shared {
        let names: HashSet<String> = params.iter().filter_map(|p| p["name"].as_str().map(String::from)).collect();
        let expr = |n: &str| params.iter().find(|p| p["name"] == n).and_then(|p| p["expr"].as_str()).unwrap_or("").to_string();
        // a value worked out from the dimension (the width an outside offset leaves): the two
        // copies' dimensions are what is shared, and each value stays worked out from its own
        let (mine, first) = (expr(&own), expr(&theirs));
        let inner: Vec<(String, String)> = mine.split_whitespace().zip(first.split_whitespace())
            .filter(|(a, b)| a != b && names.contains(*a) && names.contains(*b))
            .map(|(a, b)| (a.to_string(), b.to_string())).collect();
        for (own, theirs) in if inner.is_empty() { vec![(own, theirs)] } else { inner } {
            if let Some(p) = params.iter_mut().find(|p| p["name"] == own) {
                p["expr"] = json!(theirs);
            }
        }
    }
}

/// A boss whose length parameters carry opposing signed depths reaches its
/// per-side depth each way about the sketch plane. SolidCraft's symmetric extent is the total
/// distance, so the summed span is tried
/// alongside the plain ones - only when the sides are equal, which a symmetric extent can
/// represent. Unequal sides use distance2. Bosses and cuts alike (the Python
/// converter, sw2sc/design.py::_both_ways_spans, does bosses only).
pub(crate) fn both_ways_spans(f: &Feature) -> Option<f64> {
    if !["boss", "cut"].contains(&f.kind.as_str()) || !f.both_ways || f.through_all || f.depth_sides_mm.len() != 2 { return None; }
    let (_, s1, d1) = f.depth_sides_mm.iter().find(|s| s.0 == "D1")?;
    let (_, s2, d2) = f.depth_sides_mm.iter().find(|s| s.0 == "D2")?;
    if matches!(*s1, -1 | 1) && matches!(*s2, -1 | 1) && *s1 == -*s2 && d1.is_finite() && d2.is_finite() && *d1 > 0.0 && *d2 > 0.0
        && (d1 - d2).abs() <= 1e-9 * 1.0f64.max(*d1) { Some(d1 + d2) } else { None }
}

/// A second blind depth is needed when a symmetric extent cannot represent both sides.
pub(super) fn both_ways_depth2(f: &Feature) -> Option<f64> {
    if !["boss", "cut"].contains(&f.kind.as_str()) || !f.both_ways || f.through_all || f.mid_plane || f.depth_sides_mm.len() != 2 {
        return None;
    }
    let (_, s1, d1) = f.depth_sides_mm.iter().find(|s| s.0 == "D1")?;
    let (_, s2, d2) = f.depth_sides_mm.iter().find(|s| s.0 == "D2")?;
    if *s1 == -*s2 && *d1 > 0.0 && *d2 > 0.0 && (d1 - d2).abs() > 1e-9 * 1.0f64.max(*d1) {
        Some(*d2)
    } else {
        None
    }
}
