use crate::features::extrudeends;
use super::*;

fn surface_revolve_command(
    id: i64,
    name: &str,
    sketch: i64,
    curves: Option<&[String]>,
    profiles: &[Vec<String>],
    axis_sketch: i64,
    axis_curve: &str,
    angle_deg: f64,
    faced: bool,
) -> Value {
    let mut command = json!({
        "id": id, "name": name, "type": "surface_revolve", "sketch": sketch,
        "axis": {"type": "sketch_line", "sketch": axis_sketch, "curve": axis_curve},
        "angle": repr(round(angle_deg, 9)), "stays_surface": true, "faced": faced,
        "body_names": [name], "suppressed": false
    });
    if let Some(curves) = curves {
        command["curves"] = json!(curves);
    } else {
        command["profiles"] = json!({"type": "curves", "loops": profiles});
    }
    command
}

fn surface_thicken_command(
    id: i64,
    name: &str,
    source: &str,
    source_feature_id: i64,
    thickness_mm: f64,
    sign: f64,
    symmetric: bool,
) -> Value {
    json!({
        "id": id, "name": name, "type": "thicken", "suppressed": false,
        "bodies": [source], "body_features": [source_feature_id], "thickness": repr(round(sign * thickness_mm, 9)),
        "symmetric": symmetric, "operation": "new_body", "body_names": [name]
    })
}

fn surface_offset_command(id: i64, name: &str, source: &str, distance_mm: f64, face_point: Value) -> Value {
    json!({
        "id": id, "name": name, "type": "surface_offset", "body": source,
        "distance": repr(round(distance_mm, 9)), "faces": [face_point],
        "stays_surface": true, "body_names": [name], "suppressed": false
    })
}

fn surface_extend_command(id: i64, name: &str, source: &str, distance_mm: f64, edge_points: &[Value]) -> Value {
    json!({
        "id": id, "name": name, "type": "surface_extend", "body": source,
        "distance": repr(round(distance_mm, 9)), "edges": edge_points,
        "mode": "natural", "neighbours": true, "stays_surface": true, "suppressed": false
    })
}

pub fn design(name: &str, feats: &mut [Feature], choices: &Choices, planes: &HashMap<String, usize>, constraints: bool, picks: &Picks, upto: Option<&str>) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let mut ids: HashMap<String, i64> = HashMap::new();
    let mut sk_of: HashMap<String, Sketch> = HashMap::new();
    let mut rounded_loops: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    let mut embedded: BTreeSet<String> = BTreeSet::new();
    let mut nid: i64 = 1;
    let mut first = true;
    let mut path_sketches_emitted: HashSet<String> = HashSet::new();
    let mut selected: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    for f in feats.iter() {
        if let (Some(profile), Some(loops)) = (f.profile.as_ref(), f.selected_loops.as_ref()) {
            if !profile.is_empty() {
                selected.insert(profile.clone(), loops.clone());
            }
        }
    }
    let pick = |k: &str| picks.get(k).filter(|v| !v.is_null());
    // the face each extrude of model edges is of (chosen in the rebuild), by its sketch
    let three = |v: &Value| -> Option<[f64; 3]> {
        let a = v.as_array()?;
        Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
    };
    let mut face_of: HashMap<String, ([f64; 3], [f64; 3])> = HashMap::new();
    for f in feats.iter() {
        if f.from_face && (f.kind == "boss" || f.kind == "cut") {
            if let (Some(prof), Some(v)) = (f.profile.as_ref(), pick(&format!("face:{}", f.name))) {
                if let (Some(p), Some(n)) = (v.get(0).and_then(three), v.get(1).and_then(three)) {
                    face_of.insert(prof.clone(), (p, n));
                }
            }
        }
    }
    // the body a cut was made on as a solid (see `solid:`), until a sheet metal feature needs it
    // as sheet metal again
    let mut solid_copy: Option<String> = None;
    let mut copies: Vec<(usize, String, String)> = Vec::new();
    // the features each mirror or pattern put down itself for the ones SolidCraft doesn't repeat
    let mut repeats: HashMap<String, Vec<i64>> = HashMap::new();
    // (those of them that add nothing, left out: the search finds which)
    let idle = |n: &str| pick(&format!("idle:{n}")).and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(Value::as_i64).collect::<Vec<i64>>());
    // a sheet metal feature that goes before the solid copy made ahead of it: from here on it
    let mut early: Option<usize> = None;
    for fi in 0..feats.len() {
        if let Some(at) = early.take() {
            before_solid(&mut out, &mut copies, at);
        }
        let f = &feats[fi];
        let kind = f.kind.clone();
        if kind == "fillet" && fi + 1 == feats.len() && fi > 0
            && pick(&format!("round_boss:{}", f.name)).and_then(Value::as_bool) == Some(true) {
            if let Some(after) = rounded_boss::replace(&mut out, nid, &feats[fi-1], f) {
                nid = after;
                continue;
            }
        }
        // a cut SolidCraft refuses on sheet metal (across a bend, or leaving walls not square to
        // the sheet), as SolidWorks cuts the folded part: on a solid copy of the sheet's body (a
        // box intersected with it), the sheet then gone
        if let Some(body) = pick(&format!("solid:{}", f.name)).and_then(Value::as_str) {
            let copy = format!("{body} solid");
            out.push(json!({"id": nid, "name": format!("{} (solid)", f.name), "type": "box", "suppressed": false,
                            "corner": [-5000, -5000, -5000], "length": "10000", "width": "10000", "height": "10000",
                            "operation": "new_body", "body_names": [copy]}));
            nid += 1;
            out.push(json!({"id": nid, "name": format!("{} (solid body)", f.name), "type": "combine", "suppressed": false,
                            "target": copy, "tools": [body], "operation": "intersect", "keep_tools": false}));
            nid += 1;
            copies.push((out.len(), body.to_string(), copy.clone()));
            solid_copy = Some(copy);
        }
        // a tab as a block on the solid copy, the way it goes from its sketch
        let block = pick(&format!("block:{}", f.name)).and_then(Value::as_str).map(String::from);
        if kind.starts_with("sheet") && kind != "sheetrule" && block.is_none() {
            // (sheet metal again, for a sheet metal feature after it; or, where SolidCraft can't make
            // it sheet metal again, the feature put before the solid copy)
            if solid_copy.is_some() && pick(&format!("early:{}", f.name)).is_some() {
                early = Some(out.len());
            } else if let Some(copy) = solid_copy.take() {
                out.push(json!({"id": nid, "name": format!("{} (sheet)", f.name), "type": "sheet_recognize", "suppressed": false, "body": copy}));
                nid += 1;
            }
        }
        match kind.as_str() {
            "sketch" => {
                if path_sketches_emitted.contains(&f.name) { continue; }
                let choice = planes.get(&f.name).copied().unwrap_or(0);
                let flips: Vec<usize> = choices.get(&format!("arcs:{}", f.name)).and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(|x| x.as_u64().map(|v| v as usize)).collect());
                // an open chain a cut uses, closed on the side the search picks
                let open = pick(&format!("open:{}", f.name)).and_then(Value::as_f64);
                // arcs the search turns the long way round
                let long: BTreeSet<usize> = pick(&format!("long:{}", f.name)).and_then(Value::as_array).map_or(BTreeSet::new(), |a| a.iter().filter_map(|x| x.as_u64().map(|v| v as usize)).collect());
                // moved in its plane (see below)
                let shift = pick(&format!("shift:{}", f.name)).and_then(Value::as_array).cloned();
                let with_edges = pick(&format!("edges:{}", f.name)).and_then(|way| {
                    let (sk, regions) = &**feats.iter().find_map(|g| g.edge_regions.as_ref().filter(|_| g.profile.as_ref() == Some(&f.name)))?;
                    crate::edge_regions::apply(sk, regions, way)
                });
                let has_rounds = picks.v.keys().any(|k| k.starts_with("round_revolve:") || k.starts_with("round_cut:"));
                let unique_profile = has_rounds && feats.iter().filter(|op|
                    op.profile.as_ref() == Some(&f.name)).count() == 1;
                let round_sources: Vec<(Feature, Feature, Option<Feature>)> = feats.iter()
                    .filter(|_| unique_profile)
                    .filter(|op| op.profile.as_ref() == Some(&f.name))
                    .filter_map(|op| {
                        if matches!(op.kind.as_str(), "revolve" | "revcut") {
                            let (a,b) = feats.iter().find_map(|a| {
                                let b = pick(&format!("round_revolve:{}", a.name))?.as_str()?;
                                Some((a, feats.iter().find(|f| f.name == b)?))
                            })?;
                            Some((op.clone(), a.clone(), Some(b.clone())))
                        } else if op.kind == "cut" {
                            None
                        } else { None }
                    }).collect();
                let cut_sources: Vec<(Feature, Feature)> = feats.iter()
                    .filter(|_| unique_profile)
                    .filter(|op| op.kind == "cut" && op.profile.as_ref() == Some(&f.name))
                    .flat_map(|op| feats.iter().filter_map(|fil| {
                        (pick(&format!("round_cut:{}", fil.name)).and_then(Value::as_str) == Some(op.name.as_str()))
                            .then(|| (op.clone(), fil.clone()))
                    })).collect();
                let fm = &mut feats[fi];
                let skm = fm.sketch.as_mut().unwrap();
                skm.choice = choice;
                let mut sk = with_centres(skm, &flips);
                if let Some((e, _)) = with_edges {
                    (sk.points, sk.lines, sk.arcs, sk.circles, sk.arc_starts) = (e.points, e.lines, e.arcs, e.circles, e.arc_starts);
                    (sk.construction, sk.construction_arcs, sk.arc_construction, sk.construction_circles) =
                        (e.construction, e.construction_arcs, e.arc_construction, e.construction_circles);
                }
                sk.long_arcs = long;
                if let Some(loops) = selected.get(&fm.name) {
                    sk = select_sketch_loops(&sk, loops);
                }
                // A candidate can recover a closed contour when some of its sides were
                // classified as construction. The original decoded sketch remains unchanged.
                if let Some(lines) = pick(&format!("profile_lines:{}", fm.name)).and_then(Value::as_array) {
                    for n in lines.iter().filter_map(Value::as_u64) {
                        sk.construction.remove(&(n as usize));
                    }
                }
                if let Some(line) = pick(&format!("revolve_closure:{}", fm.name)).and_then(Value::as_u64) {
                    sk.construction.remove(&(line as usize));
                }
                if sk.planes.is_empty() {
                    let why = format!("{} (no sketch plane)", fm.name);
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &why);
                }
                if let Some(side) = open {
                    close_open_chain(&mut sk, side);
                }
                let revolve_plans: Vec<_> = round_sources.iter().filter_map(|(op,a,b)| {
                    let b = b.as_ref()?;
                    Some((op.name.clone(), a.name.clone(), b.name.clone(),
                        crate::round_profiles::revolve_plan(op, &sk, a, b)?))
                }).collect();
                let cut_plans: Vec<_> = cut_sources.iter().filter_map(|(op,fil)| {
                    Some((op.name.clone(), fil.name.clone(), crate::round_profiles::cut_plan(op, &sk, fil)?))
                }).collect();
                let original_loops = if !revolve_plans.is_empty() || !cut_plans.is_empty() { profile_loops(&sk) } else { vec![] };
                let mut g = sketch_feature(&mut sk, nid, constraints);
                for (op,a,b,plan) in revolve_plans {
                    let mut trial = g["sketch"].clone();
                    if let Some(loops) = crate::round_profiles::apply_revolve(&mut trial, &original_loops, &plan, &mut sk) {
                        g["sketch"] = trial;
                        rounded_loops.insert(op, loops);
                        embedded.extend([a,b]);
                    }
                }
                for (op,fil,plan) in cut_plans {
                    let mut trial = g["sketch"].clone();
                    if let Some(loops) = crate::round_profiles::apply_cut(&mut trial, &original_loops, &plan) {
                        g["sketch"] = trial;
                        rounded_loops.insert(op, loops);
                        embedded.insert(fil);
                    }
                }
                if pick("dimensions_only").and_then(Value::as_bool) == Some(true) {
                    retain_sketch_dimensions(&mut g);
                }
                if pick(&format!("line_region:{}", fm.name)).is_some() {
                    if let Some((splits, _)) = crate::line_regions::line_regions(&sk) {
                        crate::line_regions::apply_line_regions(&mut g, &sk, &splits, constraints);
                    }
                }
                if let Some(mode) = pick(&format!("tangent_region:{}", fm.name)).and_then(Value::as_str) {
                    crate::tangent_regions::apply_tangent_region(&mut g, &sk, mode);
                }
                // moved in its plane (mm along its x and y), where the origin the file gives for a
                // sketch on a face puts it off its place (the search reads where from the part)
                if let Some(s) = shift.as_ref() {
                    let (du, dv) = (s[0].as_f64().unwrap_or(0.0), s[1].as_f64().unwrap_or(0.0));
                    let p = &mut g["plane"]["plane"];
                    let (x, y) = (v3_of(&p["x_dir"]), v3_of(&p["y_dir"]));
                    let o = v3_of(&p["origin"]);
                    p["origin"] = json!([0, 1, 2].map(|k| o[k] + du * x[k] + dv * y[k]));
                }
                // a sketch of model edges on a face: its outline projected from the face (its
                // params as for any sketch)
                let body = out.iter().find_map(|g| g.get("body_names").and_then(|b| b.get(0)).and_then(Value::as_str).map(String::from));
                match (face_of.get(&fm.name), body) {
                    (Some((p, n)), Some(body)) => out.push(face_sketch(&fm.name, nid, *p, *n, &body)),
                    _ => out.push(g),
                }
                // (a copy with an arc turned holds them)
                skm.params = sk.params.clone();
                skm.dims_skipped = sk.dims_skipped.clone();
                skm.offsets = sk.offsets.clone();
                skm.relations_skipped = sk.relations_skipped;
                skm.relations_written = skm.relations_written.max(sk.relations_written);
                ids.insert(fm.name.clone(), nid);
                sk_of.insert(fm.name.clone(), sk);
            }
            "framemember" => {
                let member_name = f.name.clone();
                let member = f.frame_member.clone();
                let path_name = f.path.as_ref();
                let path = path_name.and_then(|path| ids.get(path)).copied();
                let orientation = path_name.and_then(|path| sk_of.get(path)).and_then(|sk| {
                    member.as_ref().and_then(|member| member.orientations.get(&sk.choice)).copied()
                });
                let (Some(member), Some(path), Some(orientation)) = (member, path, orientation) else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &member_name);
                };
                out.push(frame_member_command(nid, &member_name, path, &member, orientation));
            }
            "boss" | "cut" => {
                // A direct conversion has no search picks. Preserve the decoded two-sided
                // span here too, without overriding an explicit search candidate.
                let default_span = if !choices.contains_key(&f.name) && pick(&format!("span:{}", f.name)).is_none() {
                    both_ways_spans(f)
                } else { None };
                let chosen = choices.get(&f.name).and_then(Value::as_array);
                let op = chosen.and_then(|a| a.get(1)).and_then(Value::as_str).map(String::from)
                    .unwrap_or_else(|| if first || f.own_body && f.kind == "boss" { "new_body".into() } else if f.kind == "cut" { "cut".into() } else { "join".into() });
                // with no search choice: the side and the start the file records, for the plane
                // the sketch was written on
                let frame = f.profile.as_ref().and_then(|p| sk_of.get(p)).and_then(|sk| sk.plane());
                let d = match chosen {
                    Some(a) => a[0].as_str().unwrap_or("positive").to_string(),
                    None if default_span.is_some() => "symmetric".to_string(),
                    None => extrudeends::recorded_direction(f, Some(&op), frame.map(|p| p.0[2]))
                        .unwrap_or(if op == "cut" { "negative" } else { "positive" }).to_string(),
                };
                let own_start = frame.filter(|_| chosen.is_none()).and_then(|p| extrudeends::recorded_start(f, &p));
                if matches!(f.end_type, Some(3..=5)) && pick(&format!("to:{}", f.name)).is_none() && pick(&format!("span:{}", f.name)).is_none() {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &f.name.clone());
                }
                let prof = f.profile.clone().unwrap_or_default();
                let sk = &sk_of[&prof];
                // loops the search leaves out (a stray curve reaching past the part)
                let skip: Vec<String> = pick(&format!("drop:{}", f.name))
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                // Through-all and offset end references retain their recorded semantics.
                let mut profiles = if pick(&format!("outer:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                    profile_loops_outer_skip(sk, &skip)
                } else {
                    profile_loops_skip(sk, &skip)
                };
                if let Some(n) = pick(&format!("line_region:{prof}")).and_then(Value::as_u64) {
                    if let Some((_, outlines)) = crate::line_regions::line_regions(sk) {
                        if let Some(outline) = outlines.get(n as usize) { profiles = vec![outline.clone()]; }
                    }
                }
                let to = pick(&format!("to:{}", f.name));
                let all = to.is_some_and(|t| t.as_str() == Some("all"));
                if let Some(loops) = rounded_loops.get(&f.name) { profiles = loops.clone(); }
                let mut g = extrude_feature(f, nid, ids[&prof], &d, &op, &profiles, to.filter(|_| !all));
                match pick(&format!("tangent_region:{prof}")).and_then(Value::as_str) {
                    Some("annulus") => g["profiles"] = json!({"type":"drawn_material"}),
                    Some("outer") => if let Some(plan) = crate::tangent_regions::tangent_regions(sk) {
                        let mut curves: Vec<String> = plan.lines.iter().map(|i| format!("l{}", i+1)).collect();
                        curves.extend(["a1".into(), "a2".into()]);
                        g["profiles"] = json!({"type":"curves", "loops":[curves]});
                    },
                    _ => (),
                }
                // lettering placed from its record is what the extrude takes of such a sketch
                // Where the search asks for "all", everything else in the sketch is construction.
                if sk.saved_text_plane.is_some() {
                    if let Some(x) = out.iter_mut().find(|x| x["id"] == json!(ids[&prof])) {
                        let letters = text_loops(&x["sketch"]);
                        if !letters.is_empty() {
                            if pick(&format!("letters:{prof}")).is_some() {
                                let ids: HashSet<String> = letters.into_iter().flat_map(|(ids, _)| ids).collect();
                                for c in x["sketch"]["curves"].as_array_mut().into_iter().flatten() {
                                    if !c["id"].as_str().is_some_and(|id| ids.contains(id)) {
                                        c["construction"] = json!(true);
                                    }
                                }
                                g["profiles"] = json!({"type": "all"});
                            } else {
                                g["profiles"] = json!({"type": "curves", "loops": profile_loops_from(letters, &skip)});
                            }
                        }
                    }
                }
                if let Some(regions) = &f.regions {     // the record says which parts of the sketch
                    g["profiles"] = crate::features::regions::profiles(sk, regions, pick(&format!("curves:{}", f.name)).is_some());
                }
                if let (Some(way), Some(e)) = (pick(&format!("edges:{prof}")), &f.edge_regions) {
                    if let Some((drawn, regions)) = crate::edge_regions::apply(&e.0, &e.1, way) {
                        g["profiles"] = crate::features::regions::profiles(&drawn, &regions, way.get("half").is_none());
                    }
                }
                if all {
                    g["extent"] = json!({"convention": "total_distance", "direction": d, "distance": "0", "through_all": true});
                }
                if let Some(offset) = pick(&format!("tooffset:{}", f.name)).and_then(Value::as_f64) {
                    if g["extent"].get("to").is_some() {
                        g["extent"]["to_offset"] = json!(repr(round(offset, 9)));
                    }

                }
                // "offset from surface": the side of the surface its dimension measures to
                if g["extent"].get("to").is_some() {
                    if let (Some(v), Some(frame)) = (f.end_offset, frame) {
                        let along: f64 = (0..3).map(|k| v[k] * frame.0[2][k]).sum::<f64>() * 1000.0;
                        let past = if d == "negative" { -along } else { along };
                        g["extent"]["to_offset"] = json!(repr(round(past, 9)));
                    }
                }
                if f.kind == "cut" && pick(&format!("flipside:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                    // flip side to cut: the profile kept, the rest taken. A square far round the
                    // sketch's loops makes them holes in one region, cut instead (see the Python)
                    if let Some(mut sk_g) = out.iter().find(|x| x["id"] == json!(ids[&prof])).cloned() {
                        sk_g["id"] = json!(nid);
                        sk_g["name"] = json!(format!("{} outside", f.name));
                        let sq = FLIP_SQUARE;
                        let k0 = sk_g["sketch"]["points"].as_array().map_or(0, |a| a.len());
                        let nl = sk_g["sketch"]["counters"]["l"].as_i64().unwrap_or(0);
                        for (n, (a, b)) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].into_iter().enumerate() {
                            sk_g["sketch"]["points"].as_array_mut().unwrap().push(json!({"fixed": true, "id": format!("q{n}"), "pos": [a * sq, b * sq]}));
                        }
                        for n in 0..4 {
                            sk_g["sketch"]["curves"].as_array_mut().unwrap().push(json!({"a": k0 + n, "b": k0 + (n + 1) % 4, "construction": false,
                                                                                         "id": format!("l{}", nl + n as i64 + 1), "type": "line"}));
                        }
                        sk_g["sketch"]["counters"]["l"] = json!(nl + 4);
                        out.push(sk_g);
                        nid += 1;
                        g["id"] = json!(nid);
                        g["sketch"] = json!(nid - 1);
                        g["profiles"] = json!({"type": "curves", "loops": [(0..4).map(|n| format!("l{}", nl + n + 1)).collect::<Vec<_>>()]});
                    }
                }
                if let Some(span) = pick(&format!("span:{}", f.name)).and_then(Value::as_f64).or(default_span) {
                    g["extent"] = json!({"convention": "total_distance", "direction": d, "distance": repr(round(span, 9))});
                    if f.kind == "cut" && matches!(f.end_type, Some(2..=5)) && span == 0.0 {
                        // up to a face, by going all the way
                        g["extent"]["distance"] = json!("0");
                        g["extent"]["through_all"] = json!(true);
                    }
                }
                if f.end_type == Some(2) {
                    g["extent"] = json!({"convention": "total_distance", "direction": d, "distance": "0", "to_next": true});
                }
                if let Some(start) = pick(&format!("start:{}", f.name)).and_then(Value::as_f64).or(own_start) {
                    // starting at a face of the body so far (verify)
                    g["extent"]["start_offset"] = json!(repr(round(start, 9)));
                }
                // a second direction's depth (a thin extrude's D2): the other way from the sketch
                if let Some(d2) = f.hole.get("depth2_mm").and_then(Value::as_f64) {
                    let e = &g["extent"];
                    let plain = e.get("to").is_none() && e.get("through_all").is_none() && e["direction"].as_str() != Some("symmetric");
                    if plain {
                        g["extent"]["distance2"] = json!(repr(round(d2, 9)));
                    }
                }
                if let Some([one, two]) = f.draft_deg_sides {
                    // walls that lean: inwards unless the search found them leaning out
                    let sign = if pick(&format!("draftout:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) { "" } else { "-" };
                    let lean = |v: Option<f64>, k: &str| v.map_or("0 deg".to_string(), |_| format!("{sign}{}", param_name(&f.name, k)));
                    g["extent"]["taper"] = json!(lean(one, "D3"));
                    if g["extent"].get("distance2").is_some() {
                        g["extent"]["taper2"] = json!(lean(two, "D4"));
                    }
                }
                if f.kind == "cut" && !f.scope.is_empty() {
                    // only the bodies its scope names, when each is one a feature here made
                    let named: Vec<Value> = f.scope.iter().filter_map(|fid| {
                        let made = feats.iter().find(|x| x.fid == *fid)?;
                        out.iter().find(|x| x["name"] == json!(made.name))?.get("body_names")?.get(0).cloned()
                    }).collect();
                    if named.len() == f.scope.len() {
                        g["targets"] = json!(named);
                    }
                }
                if let Some(th) = f.thin_mm.filter(|v| *v != 0.0) {
                    let mut cur: Vec<String> = (0..sk.lines.len()).filter(|n| !sk.construction.contains(n)).map(|n| format!("l{}", n + 1)).collect();
                    cur.extend((0..sk.arcs.len()).filter(|n| !construction_arc(sk, *n)).map(|n| format!("a{}", n + 1)));
                    cur.extend((0..sk.circles.len()).map(|n| format!("c{}", n + 1)));
                    let recorded = f.thin_end.and_then(|(base, across)| {
                        let sketch = out.iter().find(|x| x["id"] == json!(ids[&prof]))?;
                        thin_side::side(sketch, &cur, base, across, th)
                    });
                    let side = pick(&format!("thin:{}", f.name)).and_then(Value::as_str).or(recorded).unwrap_or("center").to_string();
                    g["thin"] = json!({"curves": cur, "thickness": repr(th), "side": side});
                    g["profiles"] = json!({"type": "all"});
                }
                out.push(g);
                first = false;
            }
            "surface_revolve" => {
                let prof = f.profile.clone().unwrap_or_default();
                let Some(sk) = sk_of.get(&prof) else {
                    nid += 1;
                    continue;
                };
                let Some((fid, handle)) = f.revolve_axis else {
                    nid += 1;
                    continue;
                };
                let Some(owner) = feats.iter().find(|g| g.kind == "sketch" && g.fid == fid) else {
                    nid += 1;
                    continue;
                };
                let Some(curve) = owner.sketch.as_ref().and_then(|s| s.curve_of.get(&("line".into(), handle))) else {
                    nid += 1;
                    continue;
                };
                let curves = (!sk.chain_curves.is_empty()).then_some(sk.chain_curves.as_slice());
                let profiles = if curves.is_some() { Vec::new() } else { profile_loops(sk) };
                if curves.is_none() && profiles.len() != 1 {
                    nid += 1;
                    continue;
                }
                let faced = pick(&format!("surface_revolve:{}", f.name)).and_then(Value::as_bool).unwrap_or(true);
                out.push(surface_revolve_command(nid, &f.name, ids[&prof], curves, &profiles,
                    ids[&owner.name], curve, f.angle_deg, faced));
                first = false;
            }
            "surface_offset" => {
                let Some(source) = f.surface_source.as_deref() else {
                    nid += 1;
                    continue;
                };
                let Some(distance) = f.surface_offset_mm else {
                    nid += 1;
                    continue;
                };
                let Some(point) = pick(&format!("surface_offset:{}", f.name)).cloned() else {
                    nid += 1;
                    continue;
                };
                if !point.is_array() || point.as_array().is_none_or(|a| a.len() != 3 || a.iter().any(|v| !v.is_number())) {
                    nid += 1;
                    continue;
                }
                out.push(surface_offset_command(nid, &f.name, source, distance, point));
                first = false;
            }
            "surface_extend" => {
                let Some(source) = f.surface_source.as_deref() else {
                    nid += 1;
                    continue;
                };
                let Some(distance) = f.surface_extend_mm.filter(|v| v.is_finite()) else {
                    nid += 1;
                    continue;
                };
                let Some(points) = pick(&format!("surface_extend:{}", f.name)).and_then(Value::as_array) else {
                    nid += 1;
                    continue;
                };
                if points.len() != 2 || points.iter().any(|point| {
                    point.as_array().is_none_or(|xyz| xyz.len() != 3 || xyz.iter().any(|v| !v.is_number() || !v.as_f64().is_some_and(f64::is_finite)))
                }) {
                    nid += 1;
                    continue;
                }
                out.push(surface_extend_command(nid, &f.name, source, distance, points));
                first = false;
            }
            "surface_thicken" => {
                let Some(source) = f.surface_source.as_deref() else {
                    nid += 1;
                    continue;
                };
                let Some(thickness) = f.surface_thickness_mm else {
                    nid += 1;
                    continue;
                };
                let Some(source_feature_id) = ids.get(source).copied() else {
                    nid += 1;
                    continue;
                };
                let choice = pick(&format!("surface_thicken:{}", f.name));
                let sign = choice.and_then(|v| v["sign"].as_f64()).unwrap_or(1.0);
                let symmetric = choice.and_then(|v| v["symmetric"].as_bool()).unwrap_or(false);
                out.push(surface_thicken_command(nid, &f.name, source, source_feature_id, thickness, sign, symmetric));
                first = false;
            }
            "revolve" | "revcut" => {
                let prof = f.profile.clone().unwrap_or_default();
                let sk = &sk_of[&prof];
                let axes = revolve_axis_options(sk);
                let chosen = choices.get(&f.name).and_then(Value::as_array);
                let (ai, sign) = match chosen {
                    Some(a) => (a[0].as_i64().unwrap_or(0), a[1].as_f64().unwrap_or(1.0)),
                    None => (0, 1.0),
                };
                let recorded_axis = if chosen.is_none() { f.revolve_axis.and_then(|(fid, handle)| {
                    let owner = feats.iter().find(|g| g.kind == "sketch" && g.fid == fid)?;
                    let sketch_id = ids.get(&owner.name)?;
                    let curve = owner.sketch.as_ref()?.curve_of.get(&("line".into(), handle))?;
                    Some(json!({"type": "sketch_line", "sketch": sketch_id, "curve": curve}))
                }) } else { None };
                let op = if first { "new_body" } else if f.kind == "revcut" { "cut" } else { "join" };
                let mut g = json!({"id": nid, "name": f.name, "type": "revolve", "sketch": ids[&prof], "suppressed": false,
                                   "operation": op, "profiles": {"type": "curves", "loops": profile_loops(sk)},
                                   "axis": recorded_axis.unwrap_or_else(|| axes[ai.rem_euclid(axes.len() as i64) as usize].clone()),
                                   "angle": repr(round(sign * f.angle_deg, 9)), "convention": "sketch_normal"});
                if let Some(n) = pick(&format!("line_region:{prof}")).and_then(Value::as_u64) {
                    if let Some((_, outlines)) = crate::line_regions::line_regions(sk) {
                        if let Some(outline) = outlines.get(n as usize) {
                            g["profiles"] = json!({"type": "curves", "loops": [outline]});
                        }
                    }
                }
                if let Some(loops) = rounded_loops.get(&f.name) {
                    g["profiles"] = json!({"type": "curves", "loops": loops});
                    g["axis"] = json!({"type": "sketch_axis", "axis": "y"});
                }
                if let Some(p) = pick(&format!("revolve_profile:{}", f.name)) {
                    g["profiles"] = json!({"type": "curves", "loops": [p["loop"]]});
                    g["axis"] = json!({"type": "sketch_axis", "axis": p["axis"]});
                    if let Ok(splits) = serde_json::from_value::<crate::line_regions::Splits>(p["splits"].clone()) {
                        if let Some(sketch) = out.iter_mut().find(|x| x["id"] == json!(ids[&prof])) {
                            crate::line_regions::apply_line_regions(sketch, sk, &splits, constraints);
                        }
                    }
                }
                // SolidWorks turns one side of a profile drawn across its axis. Where the two
                // sides mirror each other, a full turn of either is the same solid.
                let crossed = f.angle_deg >= 360.0 - 1e-6 && pick(&format!("revolve_profile:{}", f.name)).is_none();
                let line = g["axis"]["curve"].as_str().and_then(|c| c.strip_prefix('l')).and_then(|n| n.parse::<usize>().ok()).filter(|n| *n > 0);
                if let Some((_, axis, splits, curves)) = line.filter(|_| crossed).and_then(|n| {
                    revolve_halves(sk).into_iter().find(|h| h.0 == n - 1 && mirrored_about(sk, h.1))
                }) {
                    g["profiles"] = json!({"type": "curves", "loops": [curves]});
                    g["axis"] = json!({"type": "sketch_axis", "axis": axis});
                    if let Some(sketch) = out.iter_mut().find(|x| x["id"] == json!(ids[&prof])) {
                        crate::line_regions::apply_line_regions(sketch, sk, &splits, constraints);
                    }
                }
                if op == "new_body" {
                    g["body_names"] = json!([f.name]);
                }
                out.push(g);
                first = false;
            }
            "fillet" | "chamfer" => {
                if embedded.contains(&f.name) {
                    out.push(json!({"id": nid, "name": f.name, "type": "fillet", "suppressed": true,
                        "edges": [], "edge_names": [], "radius": param_name(&f.name, "D1")}));
                    nid += 1;
                    continue;
                }
                let Some(picked) = pick(&f.name).and_then(Value::as_array) else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                // an edge two SolidWorks faces share: once (the last of each name, in first order)
                let mut once: IndexMap<String, Value> = IndexMap::new();
                for e in picked {
                    once.insert(e[1].as_str().unwrap_or("").to_string(), e[0].clone());
                }
                // (no edges: one whose edges a round before it took, kept suppressed, as it does
                // nothing in SolidWorks either)
                // (or one SolidCraft can't build: `left_out`)
                let left_out = pick(&format!("leave:{}", f.name)).and_then(Value::as_bool).unwrap_or(false);
                let positional_picks = repeated_face_pair_edges(f)
                    && once.len() == picked.len()
                    && picked.len() == f.edges.len();
                let edge_names = if positional_picks {
                    vec![String::new(); once.len()]
                } else {
                    once.keys().cloned().collect()
                };
                let mut g = json!({"id": nid, "name": f.name, "type": f.kind, "suppressed": picked.is_empty() || left_out,
                                   "edges": once.values().cloned().collect::<Vec<_>>(), "edge_names": edge_names});
                if f.kind == "fillet" {
                    g["tangent_chain"] = json!(positional_picks);
                    // (a full round has no dimension: half the distance between its edges, as built)
                    g["radius"] = if f.full_round {
                        json!(repr(pick(&format!("round:{}", f.name)).and_then(Value::as_f64).unwrap_or(0.0)))
                    } else if pick(&format!("ease:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                        json!(format!("{} - {}", param_name(&f.name, "D1"), crate::left_out::EASE_MM))
                    } else {
                        json!(param_name(&f.name, "D1"))
                    };
                    // a size to each edge, as the rebuild settles which takes which
                    if let Some(which) = pick(&format!("radii:{}", f.name)).and_then(Value::as_array) {
                        let names: Vec<String> = std::iter::once("D1".to_string()).chain(f.variable_radii_mm.iter().map(|r| r.0.clone())).collect();
                        g["edge_radii"] = json!(which.iter().filter_map(Value::as_u64)
                            .filter_map(|n| names.get(n as usize)).map(|n| param_name(&f.name, n)).collect::<Vec<_>>());
                    }
                } else {
                    g["distance"] = json!(param_name(&f.name, "D1"));
                    if f.chamfer_mm2.is_some() {
                        g["distance2"] = json!(param_name(&f.name, f.chamfer_dim2));
                    } else if let Some(a) = f.chamfer_deg.filter(|a| (a - 45.0).abs() > 1e-9 || pick(&format!("angled:{}", f.name)).and_then(Value::as_bool).unwrap_or(false)) {
                        g["angle"] = json!(format!("{} deg", repr(round(a, 9))));
                    }
                    if pick(&format!("flip:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                        g["flip"] = json!(true);
                    }
                    if pick(&format!("nochain:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                        g["tangent_chain"] = json!(false);
                    }
                }
                // two rounds that meet in a crease across the face between them: a round of their own
                // a chamfer some of whose edges take its two sides the other way round: theirs is
                // a chamfer of its own (SolidCraft has one direction for a feature)
                if let Some((rest, turned)) = pick(&format!("flip:{}", f.name)).and_then(Value::as_array).and_then(|a| turned_chamfer(&g, a)) {
                    if let Some(rest) = rest {
                        out.push(rest);
                        nid += 1;
                    }
                    g = turned;
                    g["id"] = json!(nid);
                }
                let pairs = pick(&format!("meet:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                match meeting_round(&g, &pairs) {
                    Some((rest, mut meeting)) => {
                        out.push(rest);
                        nid += 1;
                        meeting["id"] = json!(nid);
                        out.push(meeting);
                    }
                    None => out.push(g),
                }
            }
            "sheetedge" => {
                // an edge flange: its edge as a fillet's are found, its position and side tried
                let Some(picked) = pick(&f.name).and_then(Value::as_array) else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let mut once: IndexMap<String, Value> = IndexMap::new();
                for e in picked {
                    once.insert(e[1].as_str().unwrap_or("").to_string(), e[0].clone());
                }
                let how: Vec<Value> = pick(&format!("edgeopt:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                let mut g = json!({"id": nid, "name": f.name, "type": "sheet_flange", "suppressed": false,
                                   "edges": once.values().cloned().collect::<Vec<_>>(), "edge_names": once.keys().cloned().collect::<Vec<_>>(),
                                   // (a height made up to something: the one the rebuild measured, or
                                   // a trial one)
                                   "height": repr(round(pick(&format!("edgeh:{}", f.name)).and_then(Value::as_f64).or(f.depth_mm).unwrap_or(10.0), 9)),
                                   "angle": format!("{} deg", repr(round(f.angle_deg, 9))),
                                   "position": how.first().and_then(Value::as_str).unwrap_or("inside")});
                if how.get(1).and_then(Value::as_bool).unwrap_or(false) {
                    g["flip"] = json!(true);
                }
                // its offset (D6), where the search took it
                if pick(&format!("edgeoff:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                    if let Some(o) = f.hole.get("offset_mm").and_then(Value::as_f64) {
                        g["offset"] = json!(repr(round(o, 9)));
                    }
                }
                // its own bend radius, where it doesn't use the sheet's
                if let Some(rad) = f.radius_mm {
                    g["radius"] = json!(repr(round(rad, 9)));
                }
                // ended where its edges end at rounds (without a setback SolidCraft runs on to the
                // sharp corner past them): [start, end] for each edge picked, and the relief cut
                // beside them (a tear: none). SolidCraft's setbacks hold for all of a feature's
                // flanges, so where the edges' differ, a flange for each edge
                if let Some(r) = how.get(3).and_then(Value::as_str).filter(|r| !r.is_empty()) {
                    g["bend_relief_shape"] = json!(r);
                }
                let backs: Vec<(f64, f64)> = how.get(2).and_then(Value::as_array).map_or(vec![], |a| {
                    a.iter().map(|p| (p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0))).collect()
                });
                let set = |g: &mut Value, b: (f64, f64)| {
                    for (s, key) in [(b.0, "start_setback"), (b.1, "end_setback")] {
                        if s > 0.0 {
                            g[key] = json!(repr(round(s, 9)));
                        }
                    }
                };
                if backs.len() != picked.len() || backs.iter().all(|b| *b == backs[0]) {
                    if let Some(b) = backs.first() {
                        set(&mut g, *b);
                    }
                    out.push(g);
                } else {
                    for (k, (e, b)) in picked.iter().zip(&backs).enumerate() {
                        if k > 0 {
                            nid += 1;
                        }
                        let mut h = g.clone();
                        h["id"] = json!(nid);
                        if k > 0 {
                            h["name"] = json!(format!("{} ({})", f.name, k + 1));
                        }
                        h["edges"] = json!([e[0]]);
                        h["edge_names"] = json!([e[1]]);
                        set(&mut h, *b);
                        out.push(h);
                    }
                }
            }
            "sheetunfold" | "sheetrefold" => {
                let mut g = json!({"id": nid, "name": f.name, "suppressed": false, "type": "sheet_unfold"});
                if f.kind == "sheetrefold" {
                    g["refold"] = json!(true);
                }
                out.push(g);
            }
            "sheetclose" => {
                // closed corner: a corner join for each pair of bends the rebuild picks (the
                // covering flange's inner bend edge, then the covered one's)
                let Some(pairs) = pick(&f.name).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let kind = pick(&format!("closekind:{}", f.name)).and_then(Value::as_str).unwrap_or("butt").to_string();
                for (k, p) in pairs.iter().enumerate() {
                    if k > 0 {
                        nid += 1;
                    }
                    let nm = if k == 0 { f.name.clone() } else { format!("{} ({})", f.name, k + 1) };
                    out.push(json!({"id": nid, "name": nm, "type": "sheet_corner_join", "suppressed": false,
                                    "covering": p[0], "covered": p[1], "kind": kind, "gap": "0.1 mm"}));
                }
            }
            "sheetfold" => {
                // sketched bend: a fold along the sketch's line; where the line sits in the bend,
                // the side that stays and the way it folds as the rebuild found them
                let prof = f.profile.clone().unwrap_or_default();
                let Some(sk) = sk_of.get(&prof) else {
                    nid += 1;
                    continue;
                };
                let Some(n) = (0..sk.lines.len()).find(|n| !sk.construction.contains(n)) else {
                    nid += 1;
                    continue;
                };
                let how: Vec<Value> = pick(&format!("fold:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                // the line's ends in the world, as SolidCraft keeps them beside the curve: from the
                // sketch as written (its plane and its points in it)
                let curve = format!("l{}", n + 1);
                let Some(skj) = out.iter().find(|x| x["id"] == json!(ids[&prof])) else {
                    nid += 1;
                    continue;
                };
                let v3 = |v: &Value| -> [f64; 3] { [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0)) };
                let pl = &skj["plane"]["plane"];
                let (o, x, y) = (v3(&pl["origin"]), v3(&pl["x_dir"]), v3(&pl["y_dir"]));
                let line = skj["sketch"]["curves"].as_array().and_then(|c| c.iter().find(|c| c["id"] == json!(curve))).cloned().unwrap_or_default();
                let at = |k: &str| -> Value {
                    let p = &skj["sketch"]["points"][line[k].as_u64().unwrap_or(0) as usize]["pos"];
                    let (u, v) = (p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0));
                    json!([0, 1, 2].map(|i| round(o[i] + u * x[i] + v * y[i], 9)))
                };
                let (a, b) = (at("a"), at("b"));
                let mut g = json!({"id": nid, "name": f.name, "type": "sheet_fold", "suppressed": false, "sketch": ids[&prof],
                                   "curve": curve, "a": a, "b": b, "angle": repr(round(f.angle_deg, 9)),
                                   "position": how.first().and_then(Value::as_str).unwrap_or("centerline")});
                if let Some(s) = how.get(1).and_then(Value::as_str) {
                    g["stays"] = json!(s);
                }
                // its own radius (a sharp bend as SolidCraft's tiny one, as the rule's)
                if let Some(rad) = f.radius_mm {
                    g["radius"] = json!(repr(round(rad.max(0.001), 9)));
                }
                if how.get(2).and_then(Value::as_bool) == Some(true) {
                    g["flip"] = json!(true);
                }
                out.push(g);
            }
            "sheetcorner" => {
                // break corner: a round or a chamfer of the corners the rebuild finds
                let Some(picked) = pick(&f.name).and_then(Value::as_array) else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let edges: Vec<Value> = picked.iter().map(|e| e[0].clone()).collect();
                let names: Vec<Value> = picked.iter().map(|e| e[1].clone()).collect();
                let size = repr(round(f.radius_mm.unwrap_or(0.0), 9));
                let mut g = json!({"id": nid, "name": f.name, "suppressed": false, "edges": edges, "edge_names": names});
                if f.chamfer_deg.is_some() {
                    g["type"] = json!("chamfer");
                    g["distance"] = json!(size);
                } else {
                    g["type"] = json!("fillet");
                    g["radius"] = json!(size);
                }
                out.push(g);
            }
            "draft" | "moveface" => {
                // its faces are found in the design so far (search)
                let Some(got) = pick(&format!("{}:{}", f.kind, f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let num = |v: &Value| v.as_f64().unwrap_or(0.0);
                if got.is_object() {
                    // a draft: the face the rebuild picked, tilted about the plane of the face
                    // beside it
                    let n: [f64; 3] = [0, 1, 2].map(|i| got["normal"][i].as_f64().unwrap_or(0.0));
                    // the plane's axes: x square to its normal, y = normal × x
                    let k = (0..3).min_by(|a, b| n[*a].abs().total_cmp(&n[*b].abs())).unwrap_or(0);
                    let mut x = [0.0; 3];
                    x[k] = 1.0;
                    let d = x[k] * n[k];
                    let x = [0, 1, 2].map(|i| x[i] - d * n[i]);
                    let ln = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
                    let x = x.map(|v| v / ln);
                    let y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]];
                    out.push(json!({"id": nid, "name": f.name, "type": "draft", "suppressed": false, "faces": [got["face"]],
                                    "angle": format!("{} deg", repr(round(f.angle_deg, 9))),
                                    "neutral": {"type": "custom", "plane": {"origin": got["origin"], "x_dir": x.map(|v| round(v, 12)), "y_dir": y.map(|v| round(v, 12))}},
                                    "pull": got["pull"]}));
                } else if f.kind == "draft" {
                    // [faces, a point on the neutral plane, pull]: the angle the draft's own (D1)
                    let pull: Vec<f64> = got[2].as_array().map(|a| a.iter().map(num).collect()).unwrap_or_default();
                    if pull.len() < 3 {
                        nid += 1;
                        continue;
                    }
                    let a = if pull[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                    let dot: f64 = (0..3).map(|k| a[k] * pull[k]).sum();
                    let x0 = [0, 1, 2].map(|k| a[k] - dot * pull[k]);
                    let ln = x0.iter().map(|c| c * c).sum::<f64>().sqrt();
                    let x = x0.map(|c| c / ln);
                    let y = [pull[1] * x[2] - pull[2] * x[1], pull[2] * x[0] - pull[0] * x[2], pull[0] * x[1] - pull[1] * x[0]];
                    out.push(json!({"id": nid, "name": f.name, "type": "draft", "suppressed": false,
                                    "faces": got[0], "angle": param_name(&f.name, "D1"),
                                    "neutral": {"type": "custom", "plane": {"origin": got[1], "x_dir": x, "y_dir": y}},
                                    "pull": got[2]}));
                } else {
                    let p = param_name(&f.name, "D1");
                    out.push(json!({"id": nid, "name": f.name, "type": "offset_face", "suppressed": false,
                                    "faces": got[0], "distance": if num(&got[1]) > 0.0 { p } else { format!("-{p}") }}));
                }
            }
            "sheetconvert" => {
                // the body so far made sheet metal: first its faces cut open along its rip
                // sketches (each split on the faces the rebuild found the sketch's lines run
                // across), then the face the rebuild picked, the bends round it, the sheet to the
                // side it picked
                let rips: Vec<Value> = pick(&format!("rips:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                for r in &rips {
                    let (Some(sk), Some(faces)) = (r[0].as_str().and_then(|s| ids.get(s)), r[1].as_array()) else { continue };
                    if faces.is_empty() {
                        continue;
                    }
                    out.push(json!({"id": nid, "name": format!("{} ({})", f.name, r[0].as_str().unwrap_or("")), "type": "split_face",
                                    "suppressed": false, "faces": faces, "sketch": sk,
                                    // (the plane SolidCraft keeps beside a split by a sketch, unused)
                                    "plane": {"name": "XY", "type": "origin"}}));
                    nid += 1;
                }
                let Some(got) = pick(&format!("convert:{}", f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).cloned());
                if got["recognize"].as_bool() == Some(true) {
                    // (a body bent already, its bends not read: taken as it is)
                    let rule = feats.iter().find(|x| x.kind == "sheetrule").map(|x| x.name.clone());
                    out.push(json!({"id": nid, "name": f.name, "type": "sheet_recognize", "suppressed": false,
                                    "body": body.unwrap_or(json!("Body1")), "rule": rule}));
                } else {
                    out.push(json!({"id": nid, "name": f.name, "type": "sheet_convert", "suppressed": false,
                                    "body": body.unwrap_or(json!("Body1")), "face": got["face"], "bends": got["bends"],
                                    "direction": got["direction"]}));
                }
            }
            "shell" => {
                if pick(&format!("shell_cylinder:{}", f.name)).and_then(Value::as_bool) == Some(true) {
                    if let Some((sketch, cavity, _)) = crate::shell_cylinder::shell_cylinder(feats, &out, f, nid) {
                        out.extend([sketch, cavity]);
                        nid += 2;
                        if Some(f.name.as_str()) == upto { break; }
                        continue;
                    }
                }
                let Some(got) = pick(&format!("shell:{}", f.name)) else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                out.push(json!({"id": nid, "name": f.name, "type": "shell", "suppressed": false,
                                "faces": got, "thickness": repr(f.thin_mm.unwrap_or(0.0))}));
            }
            "loft" | "loftcut" => {
                let guides: Vec<(&String, Vec<String>)> = f.guides.iter()
                    .flat_map(|s| guide_curves(&sk_of[s]).into_iter().map(move |curves| (s, curves)))
                    .collect();
                // how its guides are followed: straight from section to section ("ruled"), as
                // guide rails ("rails") or not at all ("plain")
                let way = pick(&format!("loft:{}", f.name)).and_then(Value::as_str)
                    .unwrap_or(if ruled_loft(f, &sk_of) { "ruled" } else { "rails" });
                let mut sections: Vec<Value> = f.sections.iter().map(|s| {
                    let loops = profile_loops(&sk_of[s]);
                    let profiles = if loops.is_empty() { json!({"type": "all"}) } else { json!({"type": "curves", "loops": loops}) };
                    json!({"sketch": ids[s], "profiles": profiles})
                }).collect();
                // a loft takes one contour of each section: of sections that hold several circles,
                // one circle and in the others the nearest to it (a pattern makes the rest)
                let picked = pick(&format!("loftloop:{}", f.name)).and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(ids_of) = one_circle_each(&f.sections, &sk_of, picked) {
                    for (section, curve) in sections.iter_mut().zip(ids_of) {
                        section["profiles"] = json!({"type": "curves", "loops": [[curve]]});
                    }
                }
                if f.section_face.is_some() {
                    // (which face of the design that is: chosen in the rebuild)
                    let face = pick(&format!("loftface:{}", f.name))
                        .and_then(|v| Some((v3_opt(&v["at"])?, v3_opt(&v["normal"])?)));
                    let body = out.iter().find_map(|g| g.get("body_names").and_then(|b| b.get(0)).and_then(Value::as_str).map(String::from));
                    let (Some((at, normal)), Some(body)) = (face, body) else {
                        return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &f.name.clone());
                    };
                    // (a sketch on the face with its outline projected is the profile)
                    out.push(face_sketch(&format!("{} face", f.name), nid, at, normal, &body));
                    sections.insert(0, json!({"sketch": nid, "profiles": {"type": "linked_faces", "links": ["j1"]}}));
                    nid += 1;
                }
                // ruled: a loft of its own between each two sections, joined
                let pieces: Vec<&[Value]> = if way == "ruled" { sections.windows(2).collect() } else { vec![&sections[..]] };
                let count = pieces.len();
                for (n, piece) in pieces.into_iter().enumerate() {
                    let op = if first { "new_body" } else if f.kind == "loftcut" { "cut" } else { "join" };
                    let title = if n + 1 == count { f.name.clone() } else { format!("{} part {}", f.name, n + 1) };
                    let mut g = json!({"id": nid, "name": title, "type": "loft", "suppressed": false, "sections": piece, "operation": op});
                    if way == "rails" && !guides.is_empty() {
                        g["rails"] = json!(guides.iter().map(|(s, curves)| json!({"sketch": ids[*s], "curves": curves})).collect::<Vec<_>>());
                    }
                    if first {
                        g["body_names"] = json!([f.name]);
                    }
                    out.push(g);
                    first = false;
                    if n + 1 < count {
                        nid += 1;
                    }
                }
            }
            "sweep" | "sweepcut" => {
                // a path or profile kept as no sketch of its own (taken up by another feature)
                // is written for the sweep; one there is nothing to write for leaves it out
                let mut lacking = false;
                for name in [&f.profile, &f.path].into_iter().flatten() {
                    if sk_of.contains_key(name) { continue; }
                    let held = feats.iter().find(|x| x.name == *name).and_then(|x| x.sketch.clone());
                    match held.filter(|s| !s.planes.is_empty()) {
                        Some(mut sk) => {
                            sk.choice = planes.get(name).copied().unwrap_or(sk.choice);
                            out.push(sketch_feature(&mut sk, nid, constraints));
                            ids.insert(name.clone(), nid);
                            sk_of.insert(name.clone(), sk);
                            path_sketches_emitted.insert(name.clone());
                            nid += 1;
                        }
                        None => lacking = true,
                    }
                }
                if lacking {
                    continue;
                }
                if let Some((pitch, turns)) = f.helix {
                    let Some(chosen) = pick(&format!("helix:{}", f.name)).and_then(Value::as_array) else {
                        return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &f.name.clone());
                    };
                    let sign = chosen.first().and_then(Value::as_f64).unwrap_or(-1.0);
                    let clockwise = chosen.get(1).and_then(Value::as_bool).unwrap_or(false);
                    let path = &sk_of[f.path.as_ref().unwrap()];
                    let (axes, origin) = path.plane().unwrap();
                    let c = path.points[&path.circles[0].0];
                    // The emitted path sketch may have been shifted in its selected plane.
                    let shift = pick(&format!("shift:{}", f.path.as_ref().unwrap())).and_then(Value::as_array);
                    let du = shift.and_then(|s| s.first()).and_then(Value::as_f64).unwrap_or(0.0);
                    let dv = shift.and_then(|s| s.get(1)).and_then(Value::as_f64).unwrap_or(0.0);
                    let base = [0, 1, 2].map(|k| round(1000.0 * (origin[k] + c.0 * axes[0][k] + c.1 * axes[1][k])
                        + du * axes[0][k] + dv * axes[1][k], 9));
                    let axis = axes[2].map(|x| sign * x);
                    let loops = profile_loops(&sk_of[f.profile.as_ref().unwrap()]);
                    let profiles = if loops.is_empty() { json!({"type": "all"}) } else { json!({"type": "curves", "loops": loops}) };
                    let op = if first { "new_body" } else if f.kind == "sweepcut" { "cut" } else { "join" };
                    let mut g = json!({"id": nid, "name": f.name, "type": "coil", "suppressed": false,
                        "sketch": ids[f.profile.as_ref().unwrap()], "profiles": profiles, "base": base, "axis": axis,
                        "pitch": repr(round(pitch, 9)), "turns": repr(round(turns, 9)), "clockwise": clockwise, "operation": op});
                    if first { g["body_names"] = json!([f.name]); }
                    out.push(g);
                    first = false;
                    nid += 1;
                    if Some(f.name.as_str()) == upto { break; }
                    continue;
                }
                if let Some(across) = f.circle_mm {
                    // a circle square to the path at one of its ends
                    let path = f.path.clone().unwrap_or_default();
                    let psk = &sk_of[&path];
                    let Some((origin, x_dir, y_dir)) = path_start_frame(psk) else {
                        return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &f.name.clone());
                    };
                    let apart = pick(&format!("apart:{}", f.name)).and_then(Value::as_bool).unwrap_or(false);
                    let pname = param_name(&f.name, f.thread.get("dim").and_then(Value::as_str).unwrap_or("D1"));
                    out.push(json!({"id": nid, "name": format!("{} profile", f.name), "type": "sketch", "suppressed": false,
                                    "plane": {"type": "custom", "plane": {"origin": origin, "x_dir": x_dir, "y_dir": y_dir}},
                                    "sketch": {"constraints": [{"id": "k1", "type": "diameter", "c": 0, "param": pname, "value": round(across, 9)}],
                                               "points": [{"fixed": true, "id": "origin", "pos": [0.0, 0.0]}],
                                               "curves": [{"c": 0, "construction": false, "id": "c1", "r": round(across / 2.0, 9), "type": "circle"}]}}));
                    let prof_id = nid;
                    nid += 1;
                    let op = if first || apart { "new_body" } else if f.kind == "sweepcut" { "cut" } else { "join" };
                    let mut g = json!({"id": nid, "name": f.name, "type": "sweep", "suppressed": false, "sketch": prof_id,
                                       "profiles": {"type": "curves", "loops": [["c1"]]},
                                       "path_sketch": ids[&path], "path": sweep_path_curves(psk), "operation": op});
                    if op == "new_body" {
                        g["body_names"] = json!([f.name]);
                    }
                    out.push(g);
                    first = false;
                    nid += 1;
                    if Some(f.name.as_str()) == upto { break; }
                    continue;
                }
                let swap = pick(&format!("swap:{}", f.name)).and_then(Value::as_bool).unwrap_or(false);
                let (prof, path) = if swap { (f.path.clone(), f.profile.clone()) } else { (f.profile.clone(), f.path.clone()) };
                let (prof, path) = (prof.unwrap_or_default(), path.unwrap_or_default());
                let psk = &sk_of[&path];
                let path_curves = sweep_path_curves(psk);
                // a sweep not merged into what it touches is a body of its own
                let apart = f.kind == "sweep" && pick(&format!("apart:{}", f.name)).and_then(Value::as_bool).unwrap_or(false);

                let op = if first || apart { "new_body" } else if f.kind == "sweepcut" { "cut" } else { "join" };
                let perp = if f.kind == "sweepcut" && !first { sweep_perp_profile(&sk_of[&prof], psk) } else { None };
                if let Some((origin, x_dir, y_dir, [cx, cy], rad, path_ids)) = perp {
                    // the path lies in the profile's plane, which SolidCraft's sweep refuses: sweep
                    // a synthetic profile square to the path at its start instead, and the native
                    // sweep computes the mitre exactly
                    let on_origin = cx.abs() < 1e-9 && cy.abs() < 1e-9;
                    let mut pts = vec![json!({"fixed": true, "id": "origin", "pos": [0.0, 0.0]})];
                    if !on_origin {
                        pts.push(json!({"fixed": false, "id": "p1", "pos": [cx, cy]}));
                    }
                    out.push(json!({"id": nid, "name": format!("{} profile", f.name), "type": "sketch", "suppressed": false,
                                    "plane": {"type": "custom", "plane": {"origin": origin, "x_dir": x_dir, "y_dir": y_dir}},
                                    "sketch": {"constraints": [], "points": pts,
                                               "curves": [{"c": if on_origin { 0 } else { 1 }, "construction": false, "id": "c1", "r": rad, "type": "circle"}]}}));
                    let prof_id = nid;
                    nid += 1;
                    out.push(json!({"id": nid, "name": f.name, "type": "sweep", "suppressed": false, "sketch": prof_id,
                                    "profiles": {"type": "curves", "loops": [["c1"]]},
                                    "path_sketch": ids[&path], "path": path_ids, "operation": op}));
                } else {
                    let lps = profile_loops(&sk_of[&prof]);
                    let profiles = if lps.is_empty() { json!({"type": "all"}) } else { json!({"type": "curves", "loops": lps}) };
                    let mut g = json!({"id": nid, "name": f.name, "type": "sweep", "suppressed": false, "sketch": ids[&prof],
                                       "profiles": profiles, "path_sketch": ids[&path], "path": path_curves, "operation": op});
                    if op == "new_body" {
                        g["body_names"] = json!([f.name]);
                    }
                    out.push(g);
                }
                first = false;
            }
            "move" => {
                // the part's body moved as SolidWorks moved it (rotation, then translation)
                let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).cloned());
                let rotation = f.rotation.unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
                let t = f.translate.unwrap_or([0.0; 3]);
                if (0..9).any(|k| (rotation[k] - if k % 4 == 0 { 1.0 } else { 0.0 }).abs() > 1e-9) {
                    out.push(json!({"id": nid, "name": f.name, "type": "move", "suppressed": false,
                        "bodies": body.map_or(vec![], |b| vec![b]),
                        "matrix": [rotation[0..3].iter().copied().chain([t[0]]).collect::<Vec<_>>(),
                                   rotation[3..6].iter().copied().chain([t[1]]).collect::<Vec<_>>(),
                                   rotation[6..9].iter().copied().chain([t[2]]).collect::<Vec<_>>(), [0.0, 0.0, 0.0, 1.0]]}));
                } else {
                    out.push(json!({"id": nid, "name": f.name, "type": "move", "suppressed": false,
                        "bodies": body.map_or(vec![], |b| vec![b]), "translate": t.map(|x| repr(round(x, 9)))}));
                }
            }
            "thicken" => {
                // a closed surface's volume taken out of (or added to) a solid: the surface sewn
                // into a solid, then combined with the one it works on (as the rebuild found them)
                let Some(got) = pick(&format!("thicken:{}", f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                out.push(json!({"id": nid, "name": format!("{} (stitch)", f.name), "type": "stitch", "suppressed": false,
                                "bodies": [got["tool"]], "tolerance": "0"}));
                nid += 1;
                out.push(json!({"id": nid, "name": f.name, "type": "combine", "suppressed": false, "target": got["target"],
                                "tools": [got["tool"]], "operation": got["op"], "keep_tools": false}));
            }
            "combine" => {
                // the bodies the rebuild found it takes, and how
                let Some(got) = pick(&format!("combine:{}", f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                out.push(json!({"id": nid, "name": f.name, "type": "combine", "suppressed": false, "target": got["target"],
                                "tools": got["tools"], "operation": got["op"], "keep_tools": false}));
            }
            "deletebody" => {
                // the bodies the rebuild found it removes (either search pick: `delete:` or
                // `deletebody:`)
                let Some(got) = pick(&format!("delete:{}", f.name)).or_else(|| pick(&format!("deletebody:{}", f.name))).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let bodies = if got.is_array() { got } else { json!([got]) };
                out.push(json!({"id": nid, "name": f.name, "type": "remove", "suppressed": false, "bodies": bodies}));
            }
            "scale" => {
                let Some(got) = pick(&format!("scale:{}", f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let bodies = pick(&format!("scalebodies:{}", f.name)).filter(|b| b.as_array().is_some_and(|b| !b.is_empty())).cloned().unwrap_or_else(|| {
                    let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).cloned());
                    json!(body.map_or(vec![], |b| vec![b]))
                });
                let [sx, sy, sz] = f.scale.unwrap_or([1.0; 3]);
                // (`factor` is read even where `factors` gives one for each axis)
                let mut g = json!({"id": nid, "name": f.name, "type": "scale", "suppressed": false,
                                   "bodies": bodies, "factor": "1", "origin": got});
                if (sx - sy).abs() < 1e-12 && (sx - sz).abs() < 1e-12 {
                    g["factor"] = json!(repr(sx));
                } else {
                    g["factors"] = json!([repr(sx), repr(sy), repr(sz)]);
                }
                out.push(g);
            }
            "dome" => {
                let Some(got) = pick(&format!("dome:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                // SolidCraft has no dome feature; it makes domes as a revolve of an arc: a quarter
                // profile on a plane through the face's axis, turned about it
                let v3 = |v: &Value| -> [f64; 3] { [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0)) };
                let (c, n, r) = (v3(&got[0]), v3(&got[1]), got[2].as_f64().unwrap_or(0.0));
                let h = f.dome_mm.unwrap_or(0.0);
                let u0 = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                let dt = u0[0] * n[0] + u0[1] * n[1] + u0[2] * n[2];
                let u = [u0[0] - dt * n[0], u0[1] - dt * n[1], u0[2] - dt * n[2]];
                let ln = (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]).sqrt();
                let u = [u[0] / ln, u[1] / ln, u[2] / ln];
                let big = (r * r + h * h) / (2.0 * h);
                out.push(json!({"id": nid, "name": format!("{} profile", f.name), "type": "sketch", "suppressed": false,
                    "plane": {"type": "custom", "plane": {"origin": c, "x_dir": u, "y_dir": n}},
                    "sketch": {"constraints": [], "curves": [
                        {"a": 0, "b": 1, "construction": false, "id": "l1", "type": "line"},
                        {"a": 1, "b": 2, "c": 3, "construction": false, "id": "a1", "type": "arc"},
                        {"a": 2, "b": 0, "construction": false, "id": "l2", "type": "line"}],
                      "points": [{"fixed": true, "id": "origin", "pos": [0.0, 0.0]}, {"fixed": false, "id": "rim", "pos": [r, 0.0]},
                                 {"fixed": false, "id": "apex", "pos": [0.0, h]}, {"fixed": false, "id": "ctr", "pos": [0.0, h - big]}],
                      "counters": {"a": 1, "c": 0, "k": 0, "l": 2}}}));
                nid += 1;
                out.push(json!({"id": nid, "name": f.name, "type": "revolve", "sketch": nid - 1, "suppressed": false,
                    "operation": "join", "profiles": {"type": "curves", "loops": [["l1", "a1", "l2"]]},
                    "axis": {"type": "sketch_line", "curve": "l2"}, "angle": "360", "convention": "sketch_normal"}));
            }
            "rib" => {
                // a wall from its sketch's open chain to the body. Its side of the sketch is
                // recorded (tried in the rebuild where it isn't); which way it fills, and whether
                // its ends run on, is chosen in the rebuild
                let got = pick(&format!("rib:{}", f.name)).and_then(Value::as_array).cloned();
                let flip = got.as_ref().and_then(|g| g.first()).and_then(Value::as_bool).unwrap_or(false);
                let extend = got.as_ref().and_then(|g| g.get(1)).and_then(Value::as_bool).unwrap_or(true);
                let tried = got.as_ref().and_then(|g| g.get(2)).and_then(Value::as_i64).map(|s| s as i32);
                let prof = f.profile.clone().unwrap_or_default();
                let sk = &sk_of[&prof];
                let how = match (&f.rib, sk.plane()) {
                    (Some(sides), Some(plane)) if tried.is_none() => ribs::wall_side(sides, f.thin_mm.unwrap_or(0.0), &plane, sk),
                    _ => Some(ribs::Wall::Across(tried.unwrap_or(0))),
                };
                let Some(how) = how else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let mut chain = if f.rib_walls.is_empty() { ribs::open_chain(sk).unwrap_or_default() } else { f.rib_walls.clone() };
                let (pname, mut sid) = (param_name(&f.name, "D1"), ids[&prof]);
                if let ribs::Wall::Across(side @ (1 | -1)) | ribs::Wall::Along(side @ (1 | -1)) = how {
                    // SolidCraft's wall is always midway: its sketch stands half the thickness off,
                    // or its contour does within the sketch (a copy of it where another feature
                    // uses the sketch too)
                    let mut n = out.iter().position(|g| g["id"] == json!(sid)).unwrap();
                    if feats.iter().enumerate().any(|(k, g)| k != fi && (g.profile.as_ref() == Some(&prof) || g.path.as_ref() == Some(&prof))) {
                        let mut copy = out[n].clone();
                        copy["id"] = json!(nid);
                        copy["name"] = json!(format!("{} profile", f.name));
                        out.push(copy);
                        (n, sid) = (out.len() - 1, nid);
                        nid += 1;
                    }
                    if matches!(how, ribs::Wall::Along(_)) {
                        let half = f.thin_mm.unwrap_or(0.0) / 2.0;
                        let Some(set_over) = ribs::write_beside(&mut out[n]["sketch"], &chain, side, half, &format!("{pname}_half"), &format!("r{nid}_")) else {
                            return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                        };
                        chain = set_over;
                    } else {
                        let base = out[n]["plane"].clone();
                        out[n]["plane"] = json!({"type": "offset", "base": base, "distance": format!("{}{pname} / 2", if side < 0 { "-" } else { "" })});
                    }
                }
                let mut g = json!({"id": nid, "name": f.name, "type": "rib", "sketch": sid, "suppressed": false,
                    "curves": chain, "thickness": pname, "whole_curves": true});
                if matches!(how, ribs::Wall::Along(_)) {
                    g["normal"] = json!(true);
                }
                if !f.rib_walls.is_empty() {
                    g["web"] = json!(true);   // separate lines, one wall each
                }
                if flip {
                    g["flip"] = json!(true);
                }
                if extend {
                    g["extend"] = json!(true);
                }
                if f.draft_deg.is_some() {
                    let lean = got.as_ref().and_then(|g| g.get(3)).and_then(Value::as_bool).unwrap_or(false);
                    g["draft"] = json!(format!("{}{}", if lean { "-" } else { "" }, param_name(&f.name, "D3")));
                    // SolidWorks sizes a drafted wall at its sketch line, SolidCraft midway between
                    // the contour's ends: an in-plane wall is widened by what the draft takes over that rise
                    if matches!(how, ribs::Wall::Across(0)) {
                        let h = out.iter().find(|x| x["id"] == json!(sid)).map_or(0.0, |x| ribs::rise(&x["sketch"], &chain));
                        if h > 0.0 {
                            let (sign, wide) = (if lean { '-' } else { '+' }, (2.0 * h * 1e9).round() / 1e9);
                            g["thickness"] = json!(format!("{pname} {sign} {wide} mm * tan({})", param_name(&f.name, "D3")));
                        }
                    }
                }
                out.push(g);
            }
            "pattern" => {
                let Some(got) = pick(&format!("pattern:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let moves = row_moves(&got[0]);
                let mut pattern = got[0].clone();
                let path_curves = pattern.get("path_curves").and_then(Value::as_array).cloned();
                if let Some(obj) = pattern.as_object_mut() { obj.remove("path_curves"); }
                let mut g = json!({"id": nid, "name": f.name, "type": "pattern", "suppressed": false, "features": [], "pattern": pattern});
                if got[0]["type"] == "path" {
                    // (the sketch its record names, and the tested connected component)
                    if let Some(path) = f.path.as_ref() {
                        if !out.iter().any(|x| x["name"] == json!(path) && x["type"] == "sketch") {
                            if let Some(mut psk) = sk_of.get(path).cloned().or_else(|| feats.iter().find(|x| x.name == *path).and_then(|x| x.sketch.clone())) {
                                psk.choice = planes.get(path).copied().unwrap_or(psk.choice);
                                let path_feature = sketch_feature(&mut psk, nid, constraints);
                                out.push(path_feature);
                                ids.insert(path.clone(), nid);
                                sk_of.insert(path.clone(), psk);
                                path_sketches_emitted.insert(path.clone());
                                nid += 1;
                            }
                        }
                        if let Some(path_id) = out.iter().find(|x| x["name"] == json!(path) && x["type"] == "sketch").and_then(|x| x["id"].as_i64()) {
                            g["pattern"]["path_sketch"] = json!(path_id);
                            let curves = path_curves.unwrap_or_else(|| connected_curve_chains(&sk_of[path]).into_iter().next().unwrap_or_default().into_iter().map(Value::String).collect());
                            g["pattern"]["path"] = json!(curves);
                        }
                    }
                }
                // (rounds alone, round an axis, where a round's own edges fall on another's copies,
                // so SolidCraft finds no edge there to round: every other edge they reach, once)
                if pick(&format!("rounds:{}", f.name)).and_then(Value::as_str) == Some("edges") {
                    let sources = repeated_by_solidcraft(&out, &got[1], None);
                    let sources: Vec<Value> = out.iter().filter(|x| sources.contains(&x["id"])).cloned().collect();
                    let mut rounded = turned_rounds(&sources, &got[0]);
                    let several = rounded.len() > 1;
                    for (k, c) in rounded.iter_mut().enumerate() {
                        c["id"] = json!(nid);
                        c["name"] = json!(if several { format!("{} {}", f.name, k + 1) } else { f.name.clone() });
                        nid += 1;
                    }
                    if !rounded.is_empty() {
                        // (the sources by position too, as their copies are: the names an edge
                        // cut by the copied faces takes change with the sketch's sizes)
                        for x in out.iter_mut().filter(|x| sources.iter().any(|s| s["id"] == x["id"])) {
                            let n = x["edges"].as_array().map_or(0, Vec::len);
                            x["edge_names"] = json!(vec![""; n]);
                        }
                        out.extend(rounded);
                        continue;
                    }
                }
                let put = repeat_sheet(&mut out, &mut ids, &mut sk_of, &mut copies, &mut repeats, &mut nid, &g, &got[1], &moves, &idle(&f.name));
                let mut feats_ids = repeated_by_solidcraft(&out, &got[1], put.as_deref());
                // (the rounds among them on their own, after the pattern: one for each copy, as
                // SolidCraft fails on all of them at once)
                let mut rounds: Vec<Value> = Vec::new();
                let how = pick(&format!("rounds:{}", f.name)).and_then(Value::as_str);
                if how.is_some() {
                    rounds = out.iter().filter(|x| feats_ids.contains(&x["id"]) && matches!(x["type"].as_str(), Some("fillet" | "chamfer"))).cloned().collect();
                    feats_ids.retain(|id| !rounds.iter().any(|x| x["id"] == *id));
                }
                if put.is_none() || !feats_ids.is_empty() {
                    g["id"] = json!(nid);
                    g["features"] = json!(feats_ids);
                    let rows = if pick(&format!("split:{}", f.name)).is_some() { both_rows(&g, nid + 1) } else { None };
                    if let Some(rows) = rows {
                        nid += 1;
                        out.extend(rows);
                    } else {
                        out.push(g);
                    }
                }
                for x in rounds.into_iter().filter(|_| how != Some("none")) {
                    let mut seen: Vec<[f64; 3]> = vec![[0.0; 3]];
                    for mv in &moves {
                        let by = mv.point([0.0; 3]);
                        if seen.iter().any(|s| (0..3).all(|k| (s[k] - by[k]).abs() < 1e-6)) {
                            continue;
                        }
                        seen.push(by);
                        nid += 1;
                        let mut c = x.clone();
                        c["id"] = json!(nid);
                        let n = if seen.len() == 2 { String::new() } else { format!(" {}", seen.len() - 1) };
                        c["name"] = json!(format!("{} {}{n}", x["name"].as_str().unwrap_or(""), f.name));
                        c["edges"] = json!(x["edges"].as_array().map_or(vec![], |e| e.iter().map(|p| mv.point(v3_of(p))).collect::<Vec<_>>()));
                        c["edge_names"] = json!([]);
                        out.push(c);
                    }
                }
            }
            "thread" => {
                let Some(got) = pick(&format!("thread:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let t = &f.thread;
                let num = |k: &str| t.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                let mut g = json!({"id": nid, "name": f.name, "type": "thread", "suppressed": false, "face": got[0], "from": got[1],
                                   "designation": format!("M{}x{}", g(num("diameter")), g(num("pitch")))});
                if let Some(l) = t.get("length").and_then(Value::as_f64) {
                    g["length"] = json!(repr(l));
                }
                g["modeled"] = json!(true);
                g["continuous_flanks"] = json!(true);
                if let Some(hand) = got.get(2).and_then(Value::as_str) {
                    match crate::thread_profiles::profile(feats, f).filter(|_| got.get(3).is_some()) {
                        Some(form) => {
                            form.write(&mut g, num("diameter"), hand);
                            g["_source_profile_bore"] = json!(true);
                        }
                        None => g["_source_profile_hand"] = json!(hand),
                    }
                }
                out.push(g);
            }
            "mirror" => {
                let Some(got) = pick(&format!("mirror:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let (plane, what) = (&got[0], &got[1]);
                let (x, y) = (v3_of(&plane["x_dir"]), v3_of(&plane["y_dir"]));
                let mv = Move::Mirror(v3_of(&plane["origin"]), [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]]);
                let mut g = json!({"id": nid, "name": f.name, "type": "mirror", "suppressed": false, "plane": {"type": "custom", "plane": plane}});
                let put = repeat_sheet(&mut out, &mut ids, &mut sk_of, &mut copies, &mut repeats, &mut nid, &g, what, &[mv], &idle(&f.name));
                g["id"] = json!(nid);
                if what.as_str() == Some("body") {
                    let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).cloned());
                    g["features"] = json!([]);
                    g["bodies"] = json!(body.map_or(vec![], |b| vec![b]));
                    g["combine"] = json!(true);
                } else {
                    g["features"] = json!(repeated_by_solidcraft(&out, what, put.as_deref()));
                }
                if put.is_none() || g["features"].as_array().is_some_and(|a| !a.is_empty()) {
                    out.push(g);
                }
            }
            "split" => {
                let Some(got) = pick(&format!("split:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let (tool, keep) = (&got[0], got[1].as_i64());
                // (the search names the body where the part has several)
                let body = got.get(2).and_then(Value::as_str).map(str::to_string)
                    .or_else(|| out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).and_then(Value::as_str).map(str::to_string))).unwrap_or_default();
                let mut g = json!({"id": nid, "name": f.name, "type": "split", "suppressed": false, "body": body,
                                   "plane": {"type": "origin", "name": "XY"}});
                if let Some(line) = tool.get("line") {
                    g["sketch"] = json!(ids[f.profile.as_deref().unwrap_or("")]);
                    g["line"] = line.clone();
                    if let Some(curves) = tool.get("curves") { g["curves"] = curves.clone(); }
                } else if let Some(face) = tool.get("tool") {
                    g["tool"] = face.clone();
                } else {
                    g["plane"] = json!({"type": "custom", "plane": tool["plane"]});
                }
                let mut body = body;
                if let Some(then) = tool.get("then") {
                    // the first of two separate lines: its other piece removed, the second line
                    // then splitting the piece left
                    let k = tool["first_keep"].as_i64().unwrap_or(0);
                    let other = format!("{body} (1)");
                    let (left, gone) = if k == 0 { (body, other) } else { (other, body) };
                    g["name"] = json!(format!("{} (first line)", f.name));
                    let mut second = g.clone();
                    out.push(g);
                    nid += 1;
                    out.push(json!({"id": nid, "name": format!("{} (first removed)", f.name), "type": "remove", "suppressed": false, "bodies": [gone]}));
                    nid += 1;
                    second["id"] = json!(nid);
                    second["name"] = json!(f.name);
                    second["body"] = json!(left);
                    second["line"] = then.clone();
                    body = left;
                    g = second;
                }
                out.push(g);
                if let Some(k) = keep {
                    // the other piece removed (SolidCraft names it "<body> (1)")
                    nid += 1;
                    let gone = if k == 0 { format!("{body} (1)") } else { body.clone() };
                    out.push(json!({"id": nid, "name": format!("{} (removed)", f.name), "type": "remove", "suppressed": false, "bodies": [gone]}));
                }
            }
            "surfcut" => {
                // the cutting sheets imported (the first under the boundary surface's name where
                // it made it), the solid split by each in turn; the pieces all stay — the delete
                // body feature after it removes what SolidWorks removed
                let imp_nm = feats[..fi].iter().rev().find(|x| x.cls == "moNetBlend_c").map(|x| x.name.clone()).unwrap_or_else(|| format!("{} surface", f.name));
                let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
                for (k, (txt, pt)) in f.sheets.iter().enumerate() {
                    let nm_k = if k == 0 { imp_nm.clone() } else { format!("{} ({})", imp_nm, k + 1) };
                    out.push(json!({"id": nid, "name": nm_k, "type": "import", "suppressed": false, "file": format!("{nm_k}.step"), "step": txt}));
                    nid += 1;
                    let sp_name = if k == 0 { f.name.clone() } else { format!("{} ({})", f.name, k + 1) };
                    out.push(json!({"id": nid, "name": sp_name, "type": "split", "suppressed": false, "body": body,
                                    "plane": {"type": "origin", "name": "XY"}, "tool": {"body": nm_k, "point": pt}}));
                    nid += 1;
                }
                nid -= 1; // the shared increment below counts the last one
            }
            "hole" => {
                let (through, flip) = match pick(&format!("hole:{}", f.name)).and_then(Value::as_array) {
                    Some(a) => (a[0].as_bool().unwrap_or(false), a[1].as_bool().unwrap_or(false)),
                    None => (false, false),
                };
                let h = &f.hole;
                let deg = |v: Option<&Value>, dflt: &str| v.map_or(dflt.to_string(), crate::pyfmt::str_num);
                if !f.points3d.is_empty() {
                    // one SolidCraft hole per 3D placement point (the face isn't a sketch plane),
                    // each on the axis the part's own solid gives it (hole_point_axes)
                    for (k, (pt, a)) in f.hole_axes.iter().enumerate() {
                        let mut g = json!({"id": nid, "name": if k == 0 { f.name.clone() } else { format!("{} ({})", f.name, k + 1) },
                                           "type": "hole", "suppressed": false, "diameter": param_name(&f.name, "diameter"),
                                           "direction": if flip { a.map(|c| -c) } else { *a },
                                           "position": pt.map(|c| c * 1000.0)});
                        if h.contains_key("depth") && !through {
                            g["depth"] = json!(param_name(&f.name, "depth"));
                        }
                        if h.contains_key("cs_diameter") {
                            g["hole"] = json!({"type": "countersink", "cs_diameter": param_name(&f.name, "cs_diameter"),
                                               "cs_angle": format!("{} deg", deg(h.get("cs_angle"), "90"))});
                        } else if h.contains_key("cb_diameter") {
                            g["hole"] = json!({"type": "counterbore", "cb_diameter": param_name(&f.name, "cb_diameter"),
                                               "cb_depth": param_name(&f.name, "cb_depth")});
                        }
                        if h.contains_key("tip_angle") && g.get("depth").is_some() {
                            if g.get("hole").is_none() {
                                g["hole"] = json!({"type": "drilled"});
                            }
                            g["hole"]["tip_angle"] = json!(format!("{} deg", deg(h.get("tip_angle"), "")));
                        }
                        out.push(g);
                        nid += 1;
                    }
                    if Some(feats[fi].name.as_str()) == upto {
                        break;
                    }
                    continue;
                }
                let prof = f.profile.clone().unwrap_or_default();
                let sk = &sk_of[&prof];
                let ([px, py, nrm], t) = sk.plane().unwrap();
                let mut pids: Vec<u32> = sk.points.keys().copied().collect();
                pids.sort();
                pids.retain(|q| !(*q == 1 && sk.points[q].0.abs().max(sk.points[q].1.abs()) < 1e-12));
                // the hole points are the sketch's own points, not the ends or centres of curves
                let on_curve: HashSet<u32> = sk.lines.iter().flat_map(|l| [l.0, l.1]).chain(sk.arcs.iter().flat_map(|a| [a.0, a.1, a.2])).chain(sk.circles.iter().map(|c| c.0)).collect();
                let own: Vec<u32> = pids.iter().copied().filter(|q| !on_curve.contains(q)).collect();
                if !own.is_empty() {
                    pids = own;
                }
                let mut at_origin = None;
                if let Some(chosen) = pick(&format!("holepts:{}", f.name)).and_then(Value::as_array) {
                    let ch: Vec<u32> = chosen.iter().filter_map(|x| x.as_u64().map(|v| v as u32)).collect();
                    let sel: Vec<u32> = pids.iter().copied().filter(|q| ch.contains(q)).collect();
                    if !sel.is_empty() {
                        pids = sel;
                    }
                    if !ch.is_empty() && ch.iter().all(|q| sk.placed_points.contains(q)) {
                        // the record marks these as the user's points, so all are drilled, wherever they lie
                        let origin = sk.origin_point();
                        at_origin = Some(origin.is_some_and(|q| ch.contains(&q)));
                        pids = ch.into_iter().filter(|q| Some(*q) != origin).collect();
                        pids.sort();
                    }
                }
                // (a point of its own lying on the origin is merged into it in the sketch as written)
                let on_origin = |q: &u32| sk.points[q].0.abs().max(sk.points[q].1.abs()) < 1e-12;
                if at_origin.is_none() && !pids.is_empty() && pids.iter().all(on_origin) && pick(&format!("holepts:{}", f.name)).is_none() {
                    at_origin = Some(true);
                    pids.clear();
                }
                // a point at the sketch's origin (a hole on a part's axis): SolidCraft's fixed origin point
                let at_origin = at_origin.unwrap_or(pids.is_empty() && sk.points.contains_key(&1));
                // (its sketch moved in its plane, mm: see the sketch's)
                let mv = pick(&format!("shift:{prof}")).and_then(Value::as_array).map_or((0.0, 0.0), |s| (s[0].as_f64().unwrap_or(0.0), s[1].as_f64().unwrap_or(0.0)));
                let position: Value = if let Some(q) = pids.first() {
                    let (u, v) = sk.points[q];
                    json!((0..3).map(|k| t[k] * 1000.0 + (u * 1000.0 + mv.0) * px[k] + (v * 1000.0 + mv.1) * py[k]).collect::<Vec<f64>>())
                } else if at_origin {
                    json!((0..3).map(|k| t[k] * 1000.0).collect::<Vec<f64>>())
                } else {
                    json!([0, 0, 0])
                };
                let mut hole_ids: Vec<String> = pids.iter().map(|q| format!("p{q}")).collect();
                if at_origin {
                    hole_ids.push("origin".into());
                }
                let mut points = json!({"sketch": ids[&prof], "ids": hole_ids});
                if flip {
                    points["flip"] = json!(true);
                }
                let mut direction = json!([-nrm[0], -nrm[1], -nrm[2]]);
                // one point of a 3D sketch: a single hole, drilled into the face the point is on
                if let Some(ax) = pick(&format!("holedir:{}", f.name)).filter(|_| pids.len() == 1) {
                    points["single"] = json!(true);
                    direction = ax.clone();
                }
                let mut g = json!({"id": nid, "name": f.name, "type": "hole", "suppressed": false,
                                   "diameter": param_name(&f.name, "diameter"), "direction": direction,
                                   "position": position, "points": points});
                if h.contains_key("depth") && !through {
                    g["depth"] = json!(param_name(&f.name, "depth"));
                }
                if h.contains_key("cs_diameter") {
                    g["hole"] = json!({"type": "countersink", "cs_diameter": param_name(&f.name, "cs_diameter"),
                                       "cs_angle": format!("{} deg", deg(h.get("cs_angle"), "90"))});
                } else if h.contains_key("cb_diameter") {
                    g["hole"] = json!({"type": "counterbore", "cb_diameter": param_name(&f.name, "cb_diameter"),
                                       "cb_depth": param_name(&f.name, "cb_depth")});
                }
                if h.contains_key("tip_angle") && g.get("depth").is_some() {
                    if g.get("hole").is_none() {
                        g["hole"] = json!({"type": "drilled"});
                    }
                    g["hole"]["tip_angle"] = json!(format!("{} deg", deg(h.get("tip_angle"), "")));
                }
                out.push(g);
            }
            "sheetbase" | "sheettab" => {
                let prof = f.profile.clone().unwrap_or_default();
                let Some(sk) = sk_of.get(&prof) else {
                    nid += 1;
                    continue;
                };
                let lps = profile_loops(sk);
                // how the search placed it: [extent, orientation] for a contour, [flip] for a plate
                let how: Vec<Value> = pick(&format!("sheet:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                let mut g = json!({"id": nid, "name": f.name, "suppressed": false, "sketch": ids[&prof]});
                if f.kind == "sheettab" && how.first().and_then(Value::as_str) == Some("split") && lps.len() > 1 {
                    // its outlines on faces of their own (SolidCraft takes a tab's outlines to one
                    // face): a tab for each
                    for (k, lp) in lps.iter().enumerate() {
                        if k > 0 {
                            nid += 1;
                        }
                        let nm = if k == 0 { f.name.clone() } else { format!("{} ({})", f.name, k + 1) };
                        out.push(json!({"id": nid, "name": nm, "suppressed": false, "sketch": ids[&prof], "type": "sheet_tab",
                                        "profiles": {"type": "curves", "loops": [lp]}}));
                    }
                    first = false;
                    nid += 1;
                    if Some(f.name.as_str()) == upto {
                        break;
                    }
                    continue;
                } else if let (Some(way), true) = (&block, f.kind == "sheettab") {
                    let thick = feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm).unwrap_or(1.0);
                    g["type"] = json!("extrude");
                    g["operation"] = json!("join");
                    g["profiles"] = json!({"type": "curves", "loops": lps});
                    g["extent"] = json!({"convention": "total_distance", "direction": way, "distance": repr(round(thick, 9))});
                } else if f.kind == "sheettab" {
                    g["type"] = json!("sheet_tab");
                    g["profiles"] = json!({"type": "all"});
                } else if !lps.is_empty() {
                    g["type"] = json!("sheet_base");
                    // the loops read, or (where SolidCraft closes the sketch's profiles otherwise)
                    // every profile, nested ones as holes
                    g["profiles"] = if how.get(1).and_then(Value::as_str) == Some("all") {
                        json!({"type": "all"})
                    } else {
                        json!({"type": "curves", "loops": lps})
                    };
                    g["flip"] = json!(how.first().and_then(Value::as_bool).unwrap_or(false));
                    g["body_names"] = json!([f.name]);
                } else {
                    let mut cur: Vec<String> = (0..sk.lines.len()).filter(|n| !sk.construction.contains(n)).map(|n| format!("l{}", n + 1)).collect();
                    cur.extend((0..sk.arcs.len()).filter(|n| !construction_arc(sk, *n)).map(|n| format!("a{}", n + 1)));
                    let cur = main_chain(sk, cur);
                    let extent = how.first().and_then(Value::as_str).unwrap_or("symmetric");
                    let depth = f.depth_mm.unwrap_or(0.0);
                    let (dist, sym, rev) = match extent {
                        "symmetric" => (depth / 2.0, true, false),
                        "symmetric_each" => (depth, true, false),
                        "negative" => (depth, false, true),
                        _ => (depth, false, false),
                    };
                    g["type"] = json!("sheet_contour");
                    g["curves"] = json!(cur);
                    g["distance"] = json!(repr(round(dist, 9)));
                    g["symmetric"] = json!(sym);
                    g["reverse"] = json!(rev);
                    g["orientation"] = json!(how.get(1).and_then(Value::as_str).unwrap_or("side1"));
                    g["body_names"] = json!([f.name]);
                }
                out.push(g);
                first = false;
            }
            "import" => {
                // the body as it was imported, the features after it built on it
                let fm = &mut feats[fi];
                if fm.import_step.is_none() {
                    if let Some(body) = &fm.import_body {
                        fm.import_step = Some(crate::step::body_step(body, &fm.name).unwrap_or_default());
                    }
                }
                out.push(json!({"id": nid, "name": fm.name, "type": "import", "suppressed": false,
                                "file": format!("{}.step", fm.name), "step": fm.import_step.clone().unwrap_or_default()}));
                first = false;
            }
            "plane" => {
                let ([x, y, _n], t) = f.frame.unwrap();
                let base = json!({"type": "custom", "plane": {"origin": [t[0] * 1000.0, t[1] * 1000.0, t[2] * 1000.0], "x_dir": x, "y_dir": y}});
                out.push(json!({"id": nid, "name": f.name, "type": "construction_plane", "suppressed": false,
                                "plane": {"type": "offset", "base": base, "distance": "0"}}));
            }
            _ => {}
        }
        nid += 1;
        if Some(feats[fi].name.as_str()) == upto {
            break;
        }
    }
    if let Some(at) = early {
        before_solid(&mut out, &mut copies, at);
    }
    // the features after a solid copy name it where they name the body it was made of
    for (from, body, copy) in &copies {
        for v in out.iter_mut().skip(*from) {
            rename_body(v, body, copy);
        }
    }
    design_tail(name, feats, loose_curves(out, &ids, &sk_of), nid)
}

/// A JSON array of three numbers.
fn v3_opt(v: &Value) -> Option<[f64; 3]> {
    Some([v.get(0)?.as_f64()?, v.get(1)?.as_f64()?, v.get(2)?.as_f64()?])
}

/// Where every section of a loft is a sketch of several separate circles: the circle number
/// `picked` of the first, and of each other the circle nearest to it.
fn one_circle_each(sections: &[String], sk_of: &HashMap<String, Sketch>, picked: usize) -> Option<Vec<String>> {
    let circles = |name: &String| -> Option<Vec<(String, [f64; 3])>> {
        let sk = sk_of.get(name)?;
        let loops = profile_loops(sk);
        if loops.len() < 2 {
            return None;
        }
        let (axes, origin) = sk.plane()?;
        loops.iter().map(|l| {
            let [id] = l.as_slice() else { return None };
            let n: usize = id.strip_prefix('c')?.parse().ok()?;
            let c = sk.points.get(&sk.circles.get(n.checked_sub(1)?)?.0)?;
            Some((id.clone(), [0, 1, 2].map(|k| origin[k] + c.0 * axes[0][k] + c.1 * axes[1][k])))
        }).collect()
    };
    let all: Vec<Vec<(String, [f64; 3])>> = sections.iter().map(circles).collect::<Option<_>>()?;
    let (first, at) = all.first()?.get(picked)?.clone();
    let far = |p: &[f64; 3]| (0..3).map(|k| (p[k] - at[k]).powi(2)).sum::<f64>();
    let mut out = vec![first];
    for other in &all[1..] {
        out.push(other.iter().min_by(|a, b| far(&a.1).total_cmp(&far(&b.1)))?.0.clone());
    }
    Some(out)
}

#[cfg(test)]
mod loft_tests {
    use super::*;

    #[test]
    fn a_section_of_several_circles_gives_one_and_the_nearest_to_it() {
        let sketch = |centres: [(f64, f64); 2], z: f64| {
            let mut sk = Sketch::default();
            for (i, c) in centres.into_iter().enumerate() {
                sk.points.insert(i as u32, c);
                sk.circles.push((i as u32, 0.001));
            }
            sk.planes.push((([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0, 0.0, z]), String::new()));
            sk
        };
        let sk_of = HashMap::from([
            ("a".to_string(), sketch([(0.01, 0.0), (-0.01, 0.0)], 0.0)),
            ("b".to_string(), sketch([(-0.01, 0.0), (0.01, 0.0)], 0.005)),
        ]);
        let names = vec!["a".to_string(), "b".to_string()];
        assert_eq!(one_circle_each(&names, &sk_of, 0), Some(vec!["c1".to_string(), "c2".to_string()]));
        assert_eq!(one_circle_each(&names, &sk_of, 2), None);
    }
}

#[cfg(test)]
mod surface_command_tests {
    use super::*;

    #[test]
    fn surface_commands_follow_the_cli_schema() {
        let open_chain = vec!["l1".into(), "s1".into()];
        let revolve = super::surface_revolve_command(
            4, "Surface-Revolve1", 1, Some(&open_chain), &[], 1, "l2", 360.0, false,
        );
        assert_eq!(revolve["type"], "surface_revolve");
        assert_eq!(revolve["curves"], json!(["l1", "s1"]));
        assert!(revolve.get("profiles").is_none());
        assert_eq!(revolve["axis"], json!({"type":"sketch_line", "sketch":1, "curve":"l2"}));
        assert_eq!(revolve["stays_surface"], true);
        assert_eq!(revolve["faced"], false);
        let closed = super::surface_revolve_command(
            4, "Surface-Revolve1", 1, None, &[vec!["l1".into(), "a1".into(), "l2".into()]], 1, "l3", 360.0, true,
        );
        assert_eq!(closed["profiles"], json!({"type":"curves", "loops":[["l1", "a1", "l2"]]}));
        assert!(closed.get("curves").is_none());

        let thicken = super::surface_thicken_command(5, "Thicken1", "Surface-Revolve1", 4, 3.81, -1.0, true);
        assert_eq!(thicken["type"], "thicken");
        assert_eq!(thicken["bodies"], json!(["Surface-Revolve1"]));
        assert_eq!(thicken["body_features"], json!([4]));
        assert_eq!(thicken["thickness"], "-3.81");
        assert_eq!(thicken["symmetric"], true);
        assert_eq!(thicken["operation"], "new_body");

        let offset = super::surface_offset_command(6, "Surface-Offset1", "Revolve1", 0.0, json!([1.0, 2.0, 3.0]));
        assert_eq!(offset["type"], "surface_offset");
        assert_eq!(offset["body"], "Revolve1");
        assert_eq!(offset["distance"], "0.0");
        assert_eq!(offset["faces"], json!([[1.0, 2.0, 3.0]]));
        assert_eq!(offset["stays_surface"], true);
        assert_eq!(offset["body_names"], json!(["Surface-Offset1"]));

        let extend = super::surface_extend_command(7, "Surface-Extend1", "Surface-Offset1", 5.0,
            &[json!([0.0, -20.25, 0.0]), json!([5.626, -20.25, 0.0])]);
        assert_eq!(extend["type"], "surface_extend");
        assert_eq!(extend["body"], "Surface-Offset1");
        assert_eq!(extend["distance"], "5.0");
        assert_eq!(extend["edges"], json!([[0.0, -20.25, 0.0], [5.626, -20.25, 0.0]]));
        assert_eq!(extend["mode"], "natural");
        assert_eq!(extend["neighbours"], true);
        assert_eq!(extend["stays_surface"], true);
    }
}
