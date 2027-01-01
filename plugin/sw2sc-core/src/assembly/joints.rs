use super::*;

/// Adds the assembly's own mates as SolidCraft joints, each side on the face its geometry
/// names (in the part's frame); the values a mate keeps (a distance, an angle) become
/// parameters named after it (`Distance1_D1`). Returns how many were taken and the mates left
/// out, with why.
pub fn add_joints(sw: &SwFile, design: &mut Value, ev: &mut dyn crate::verify::Evaluator, open: &mut dyn FnMut(&str) -> Option<SwFile>) -> (usize, Vec<(String, String)>) {
    joints(sw, design, ev, open, false, true)
}

/// As `add_joints`, with every side a frame on its placement and the check on the stand-in
/// alone: for a design whose parts' solids aren't in it (they are in files of their own).
pub fn add_joints_on_frames(sw: &SwFile, design: &mut Value, ev: &mut dyn crate::verify::Evaluator, open: &mut dyn FnMut(&str) -> Option<SwFile>) -> (usize, Vec<(String, String)>) {
    joints(sw, design, ev, open, true, true)
}

pub(super) fn joints(sw: &SwFile, design: &mut Value, ev: &mut dyn crate::verify::Evaluator, open: &mut dyn FnMut(&str) -> Option<SwFile>, frames: bool, simple_sides: bool) -> (usize, Vec<(String, String)>) {
    let mut mates = crate::mates::read(sw);
    // (the searches for joints that move parts stop here: what they haven't checked then is left
    // out, or kept on frames)
    let mut t_end = ev.now() + JOINT_CHECK_SECONDS;
    let occs = design["occurrences"].as_array().cloned().unwrap_or_default();
    recover_legacy_planes(sw, &mut mates, &occs, open, &|| ev.now() >= t_end);
    recover_explicit_concentric_sides(sw, &mut mates, &occs, open, &|| ev.now() >= t_end);
    recover_explicit_coincident_sides(sw, &mut mates, &occs, open, &|| ev.now() >= t_end);
    if simple_sides {
        recover_explicit_simple_concentric_sides(sw, &mut mates, &occs, open, &|| ev.now() >= t_end);
    }
    recover_explicit_distance_sides(sw, &mut mates, open, &|| ev.now() >= t_end);
    let feats = design["features"].as_array().cloned().unwrap_or_default();
    let mut next = design["next_id"].as_i64().unwrap_or(1);
    let mut faces_of: HashMap<i64, Vec<Value>> = HashMap::new();
    let mut edges_of: HashMap<i64, Vec<Value>> = HashMap::new();
    let renamed = if frames { HashMap::new() } else { renamed_instances(&mates, &occs, &feats, next, ev, &mut faces_of) };
    let parallel_recovery_started = ev.now();
    let strict_tree = tree(sw);
    let parallel_t_end = ev.now() + 60.0;
    let explicit_parallel_names = strict_tree.as_ref().map_or_else(HashSet::new, |tree| {
        recover_explicit_parallel_sides(tree, &mut mates, &occs, open, &|| ev.now() >= parallel_t_end)
    });
    // Keep the pre-existing mates' face window and check order intact; check recovered parallels after them.
    let face_time_credit = (ev.now() - parallel_recovery_started).max(0.0);
    if !explicit_parallel_names.is_empty() {
        mates.sort_by_key(|m| explicit_parallel_names.contains(&m.name));
        t_end += face_time_credit + 60.0;
    }
    let (mut joints, mut params, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    let mut pjoints: Vec<Value> = Vec::new();
    // the top-level placements each joint holds (a subassembly moves as a whole)
    let mut jtops: Vec<[i64; 2]> = Vec::new();
    for m in &mates {
        if let Some(why) = m.legacy_owner_error.as_ref().filter(|_| m.entities.is_empty()) {
            skipped.push((m.name.clone(), why.clone()));
            continue;
        }
        let kind = m.kind.as_str();
        // a mate with one side read: for coincident and parallel planes and concentric axes the
        // other side lies in the same plane or on the same axis (parallel: any plane that way), on
        // the other instance the mate names
        let mut ents = m.entities.clone();
        // more than two read (data that reads as a plane or cylinder by chance among them): the
        // two that meet as the mate says
        if ents.len() > 2 {
            if let Some((i, j)) = meeting_pair(&ents, kind, m.value) {
                ents = vec![ents[i].clone(), ents[j].clone()];
            } else {
                // (none: what follows a side on the same face of the same instance is that data)
                let mut kept: Vec<Entity> = Vec::new();
                for e in ents {
                    if !kept.iter().any(|k| k.component == e.component && k.face == e.face) {
                        kept.push(e);
                    }
                }
                ents = kept;
            }
        }
        if kind == "Coincident" && m.side_refs.len() == 2
            && m.side_refs.iter().all(|s| explicit_face_identity(&s.face).is_some()) && ents.len() < 2 {
            skipped.push((m.name.clone(), "both explicit coincident sides must resolve uniquely".into()));
            continue;
        }
        // (a distance's other side: the plane that far off, on whichever side meets a face of
        // the other part; the alternatives are tried where the side is placed)
        let mut alt: Vec<Entity> = Vec::new();
        if ents.len() == 1 && kind == "Distance" && ents[0].kind == "plane" {
            if let Some(v) = m.value {
                let others: Vec<&String> = m.instances.iter().filter(|i| Some(i.as_str()) != ents[0].component.as_deref()).collect();
                if others.len() <= 1 {
                    for s in [1.0, -1.0] {
                        let mut e = ents[0].clone();
                        e.component = others.first().map(|o| (*o).clone());
                        e.face = Some("(distance)".into());
                        e.point = [0, 1, 2].map(|k| ents[0].point[k] + s * v * ents[0].dir[k]);
                        alt.push(e);
                    }
                    ents.push(alt[0].clone());
                }
            }
        }
        if ents.len() == 1 && matches!((kind, ents[0].kind), ("Coincident" | "Parallel", "plane") | ("Concentric", "cylinder")) {
            let others: Vec<&String> = m.instances.iter().filter(|i| Some(i.as_str()) != ents[0].component.as_deref()).collect();
            // (no other instance named: the assembly's own plane or axis)
            if others.len() <= 1 {
                let mut e = ents[0].clone();
                e.component = others.first().map(|o| (*o).clone());
                e.face = None;
                ents.push(e);
            }
        }
        // a slot: the pin (a cylinder) turns about its axis and slides along the slot (the plane
        // of its wall, across the axis): a pin-slot joint whose frames lie on the pin's axis, x
        // along the slot, on the part with the slot (a) and the part with the pin (b)
        if kind == "Slot" {
            // the slot is its flat wall (the slot runs along it, across the pin), or its round end
            // (a cylinder about the pin's axis: the slot runs from it to the pin; SolidWorks lists
            // the pin first there)
            let slot = match ents.as_slice() {
                [p, w] if p.kind == "cylinder" && w.kind == "plane" => Some((p, w, cross(p.dir, w.dir))),
                [w, p] if p.kind == "cylinder" && w.kind == "plane" => Some((p, w, cross(p.dir, w.dir))),
                [p, e] if p.kind == "cylinder" && e.kind == "cylinder" && dot(p.dir, e.dir).abs() > 1.0 - 1e-6 => {
                    let w = [0, 1, 2].map(|k| e.point[k] - p.point[k]);
                    let along = dot(w, p.dir);
                    Some((p, e, [0, 1, 2].map(|k| w[k] - along * p.dir[k])))
                }
                _ => None,
            };
            let Some((pin, wall, x)) = slot else {
                skipped.push((m.name.clone(), "its sides aren't read (a slot is taken from a pin and the slot's wall or end)".into()));
                continue;
            };
            let l = dot(x, x).sqrt();
            if (wall.kind == "plane" && dot(pin.dir, wall.dir).abs() > 1e-3) || l < 1e-2 {
                let why = if l < 1e-2 { "the pin sits in the slot's end, so the way the slot runs isn't saved" } else { "its saved sides don't meet as the mate says (left over or not solved)" };
                skipped.push((m.name.clone(), why.into()));
                continue;
            }
            let (Some(oa), Some(ob)) = (side_occurrence(&occs, &renamed, wall.component.as_deref()), side_occurrence(&occs, &renamed, pin.component.as_deref())) else {
                skipped.push((m.name.clone(), "left over: it names an instance the assembly no longer holds".into()));
                continue;
            };
            if oa["top"] == ob["top"] {
                skipped.push((m.name.clone(), "both its sides are in one subassembly, which stays rigid".into()));
                continue;
            }
            let z = pin.dir;
            let x = x.map(|v| v / l);
            let frame = |o: &Value| {
                let t = &o["transform"];
                let mut side = json!({"occurrence": o["id"], "snap": {"type": "frame", "origin": to_local(t, pin.point, true), "z": to_local(t, z, false), "x": to_local(t, x, false)}});
                if o["path"].as_array().is_some_and(|p| p.len() > 1) {
                    side["path"] = o["path"].clone();
                }
                side
            };
            // (a slot whose place along it is held, by a distance or a share of its length,
            // keeps its dimension: the slide stays where it is)
            let slide = if m.value.is_some() { json!([0.0, 0.0]) } else { Value::Null };
            let j = json!({"id": next, "name": m.name, "kind": "pin_slot", "a": frame(&oa), "b": frame(&ob), "flip": true,
                           "values": [0.0, 0.0], "limits": [Value::Null, slide], "offset": 0.0, "offset_xy": [0.0, 0.0], "angle": 0.0});
            pjoints.push(j.clone());
            joints.push(j);
            next += 1;
            jtops.push([oa["top"].as_i64().unwrap_or(0), ob["top"].as_i64().unwrap_or(0)]);
            continue;
        }
        // a lock: the two placements it names held together where they are (a rigid joint, b's
        // frame its own origin, a's the same place in a's frame)
        if kind == "Lock" {
            let names: Vec<&String> = m.instances.iter().filter(|i| occurrence_for(&occs, i).or_else(|| renamed.get(*i).cloned()).is_some()).collect();
            let sides: Vec<Value> = names.iter().filter_map(|i| side_occurrence(&occs, &renamed, Some(i))).collect();
            let mut tops: Vec<Value> = Vec::new();
            for s in &sides {
                if !tops.iter().any(|t| t["top"] == s["top"]) {
                    tops.push(s.clone());
                }
            }
            if tops.len() != 2 {
                skipped.push((m.name.clone(), "its two sides aren't found (left over, or both in one subassembly)".into()));
                continue;
            }
            let (oa, ob) = (&tops[0], &tops[1]);
            let tb = &ob["transform"];
            let (o, z, x) = (to_world(tb, [0.0; 3], true), to_world(tb, [0.0, 0.0, 1.0], false), to_world(tb, [1.0, 0.0, 0.0], false));
            let ta = &oa["transform"];
            let j = json!({"id": next, "name": m.name, "kind": "rigid", "flip": true, "values": [], "limits": [], "offset": 0.0, "offset_xy": [0.0, 0.0], "angle": 0.0,
                           "a": {"occurrence": oa["id"], "snap": {"type": "frame", "origin": to_local(ta, o, true), "z": to_local(ta, z, false), "x": to_local(ta, x, false)}},
                           "b": {"occurrence": ob["id"], "snap": {"type": "frame", "origin": [0.0, 0.0, 0.0], "z": [0.0, 0.0, 1.0], "x": [1.0, 0.0, 0.0]}}});
            pjoints.push(j.clone());
            joints.push(j);
            next += 1;
            jtops.push([oa["top"].as_i64().unwrap_or(0), ob["top"].as_i64().unwrap_or(0)]);
            continue;
        }
        // a cylinder's axis at a distance from a plane (coincident: on it; tangent: its radius
        // off): a line-on-plane relation, the plane first
        let axis_on_plane = ents.len() == 2 && matches!(kind, "Distance" | "Coincident" | "Tangent") && {
            let k: Vec<&str> = ents.iter().map(|e| e.kind).collect();
            k == ["plane", "cylinder"] || k == ["cylinder", "plane"]
        };
        if axis_on_plane && ents[0].kind == "cylinder" {
            ents.swap(0, 1);
        }
        let (constraint, jkind, n) = match (kind, ents.first().map(|e| e.kind)) {
            _ if axis_on_plane => (if kind == "Distance" { "distance" } else { "" }, "line_on_plane", 4),
            ("Coincident", Some("plane")) => ("", "planar", 3),
            ("Coincident", Some("cylinder")) => ("concentric", "cylindrical", 2),
            ("Distance", Some("plane")) => ("distance", "planar", 3),
            ("Parallel", Some("plane")) => ("parallel", "parallel", 4),
            ("Concentric", Some("cylinder")) => ("concentric", "cylindrical", 2),
            ("PlanarAngle", Some("plane")) => ("angle", "angle", 5),
            ("Perpendicular", Some("plane")) => ("perpendicular", "perpendicular", 5),
            _ => {
                skipped.push((m.name.clone(), format!("{kind} mates aren't taken yet")));
                continue;
            }
        };
        if ents.len() != 2 || (!axis_on_plane && ents.iter().any(|e| e.kind != ents[0].kind)) {
            skipped.push((m.name.clone(), "its sides aren't read".into()));
            continue;
        }
        // the mate as SolidWorks solved it: its two sides where the assembly has them (a mate left
        // over from an earlier state, or not solved, would pull the parts elsewhere)
        let (a0, b0) = (&ents[0], &ents[1]);
        let par = dot(a0.dir, b0.dir).abs() > 1.0 - 1e-6;
        let explicit_coincident = kind == "Coincident" && m.side_refs.len() == 2
            && m.side_refs.iter().all(|s| explicit_face_identity(&s.face).is_some());
        let holds = match kind {
            "Coincident" if explicit_coincident => explicit_coincident_holds(a0, b0, axis_on_plane),
            // (the axis along the plane, on it, its radius or the distance off)
            _ if axis_on_plane => {
                let off = dot([0, 1, 2].map(|k| b0.point[k] - a0.point[k]), a0.dir).abs();
                dot(a0.dir, b0.dir).abs() < 1e-6
                    && match kind {
                        "Coincident" => off < 1e-3,
                        "Tangent" => b0.radius.is_some_and(|r| (off - r).abs() < 1e-3),
                        _ => true,
                    }
            }
            "Coincident" if a0.kind == "cylinder" && b0.kind == "cylinder" => {
                a0.radius.zip(b0.radius).is_some_and(|(r, s)| coaxial((a0.point, a0.dir, r), (b0.point, b0.dir, s)))
            }
            "Coincident" => par && crate::mates::offset(a0, b0).abs() < 1e-3,
            "Concentric" => {
                let w = [b0.point[0] - a0.point[0], b0.point[1] - a0.point[1], b0.point[2] - a0.point[2]];
                let along = dot(w, a0.dir);
                par && (dot(w, w) - along * along).max(0.0).sqrt() < 1e-3
            }
            "Perpendicular" => dot(a0.dir, b0.dir).abs() < 1e-6,
            // (an angle: the one between the planes, or its supplement, as the mate keeps it)
            "PlanarAngle" => m.value.is_none_or(|v| {
                let g = dot(a0.dir, b0.dir).clamp(-1.0, 1.0).acos().to_degrees();
                (g - v).abs() < 1e-2 || (180.0 - g - v).abs() < 1e-2
            }),
            _ => par,
        };
        if !holds {
            skipped.push((m.name.clone(), "its saved sides don't meet as the mate says (left over or not solved)".into()));
            continue;
        }
        let mut sides = Vec::new();
        let mut why: Option<String> = None;
        for e in &ents {
            // a side that names no instance is the assembly's own (one of its planes): the root
            let root = json!({"id": 0, "component": 0, "transform": [[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]]});
            let Some(chain) = (match e.component.as_deref() {
                Some(c) if explicit_parallel_names.contains(&m.name) => strict_tree.as_ref().and_then(|tree| strict_occurrence_chain(tree, &occs, c).map(|(chain, _)| chain)),
                Some(c) => occurrence_for(&occs, c).or_else(|| renamed.get(c).cloned()),
                None => Some(vec![root]),
            }) else {
                why = Some("left over: it names an instance the assembly no longer holds".to_string());
                break;
            };
            // a part inside a subassembly: the joint holds the subassembly, which moves as one, as
            // SolidWorks keeps a subassembly rigid; the side is a frame on the subassembly where the
            // mate's plane or axis lies (in its frame), at any depth and however often it is placed
            if chain.len() > 1 {
                let top = &chain[0];
                let t = &top["transform"];
                let o = json!({"id": top["id"], "path": [top["id"]], "top": top["id"], "transform": t});
                sides.push((o, json!({}), to_local(t, e.point, true), to_local(t, e.dir, false), Some(json!({"frame": true}))));
                continue;
            }
            // the part's placement in the assembly: its own inside each subassembly's above it
            let leaf = chain.last().unwrap();
            let placed = chain[1..].iter().fold(chain[0]["transform"].clone(), |acc, o| compose(&acc, &o["transform"]));
            let o = json!({"id": leaf["id"], "path": chain.iter().map(|o| o["id"].clone()).collect::<Vec<_>>(), "top": chain[0]["id"], "transform": placed});
            let cid = leaf["component"].as_i64().unwrap_or(0);
            let t = &o["transform"];
            let (p, d) = (to_local(t, e.point, true), to_local(t, e.dir, false));
            let faces = if frames { vec![] } else { part_faces(cid, &feats, next, ev, &mut faces_of, face_time_credit) };
            let faces = &faces;
            if std::env::var_os("SW2SC_TRACE_MATES").is_some() && face_for(faces, e, p, d).is_none() {
                let near: Vec<String> = faces
                    .iter()
                    .filter_map(|g| {
                        let (c, n) = (v3(&g["centroid"])?, v3(&g["plane_normal"]).unwrap_or([0.0; 3]));
                        Some(format!("{} n=({:.3},{:.3},{:.3}) off={:.3} cyl={}", g["name"], n[0], n[1], n[2], dot([c[0] - p[0], c[1] - p[1], c[2] - p[2]], d), !g["cylinder"].is_null()))
                    })
                    .filter(|s| !s.contains("off=-0.000") || true)
                    .take(40)
                    .collect();
                eprintln!("trace: {} side {:?} {} p=({:.3},{:.3},{:.3}) d=({:.3},{:.3},{:.3}) r={:?}\n    {}", m.name, e.component, e.kind, p[0], p[1], p[2], d[0], d[1], d[2], e.radius, near.join("\n    "));
            }
            // a reference plane or axis (the mate names no face of the part), or a face not found
            // in the part as it is now: the side is a frame on the part where the mate's plane or
            // axis lies, as the mate keeps it
            // (a distance's inferred side: the alternative that meets a face of the part)
            let (e, p, d) = match alt.iter().find(|x| cid != 0 && face_for(faces, x, to_local(t, x.point, true), d).is_some()).filter(|_| std::ptr::eq(e, &ents[1])) {
                Some(x) => (x, to_local(t, x.point, true), d),
                None => (e, p, d),
            };
            let Some(f) = (if e.face.is_some() && cid != 0 { face_for(faces, e, p, d) } else { None }) else {
                sides.push((o.clone(), json!({}), p, d, Some(json!({"frame": true}))));
                continue;
            };
            // the joint's frame on this side, in the part's frame: a face's origin is its centre
            // and its z its normal; a cylinder's origin is its axis at the end face it names
            // (the plane across its axis at its origin), its z that face's normal
            let side = if e.kind == "plane" {
                // (the centre of what its outer boundary encloses: SolidCraft's, holes or not)
                let edges = part_edges(cid, &feats, next, ev, &mut edges_of, face_time_credit);
                let centre = outer_centre(&f, &edges).or_else(|| v3(&f["centroid"]));
                centre.zip(v3(&f["plane_normal"])).map(|(o, z)| (o, z, None))
            } else {
                // (the cylinder's origin is at one of its ends, its axis pointing in: the end's
                // outward normal is the axis reversed; a pick on the wall right by that end names
                // the end where no flat face meets it, a chamfer's cone say)
                let (o, a, r) = (v3(&f["cylinder"]["origin"]), v3(&f["cylinder"]["axis"]), f["cylinder"]["radius"].as_f64());
                o.zip(a).zip(r).map(|((o, a), r)| {
                    let end = faces.iter().filter_map(|g| {
                        let (c, n) = (v3(&g["centroid"])?, v3(&g["plane_normal"])?);
                        let w = [c[0] - o[0], c[1] - o[1], c[2] - o[2]];
                        (dot(n, a).abs() > 1.0 - 1e-6 && dot(w, a).abs() < 1e-3).then(|| (dot(w, w), g["name"].clone()))
                    }).min_by(|x, y| x.0.total_cmp(&y.0)).map(|x| x.1);
                    let u = across(a);
                    let pick = [0, 1, 2].map(|k| o[k] + r * u[k] + 0.01 * a[k]);
                    (o, a.map(|v| -v), Some(json!({"end": end, "pick": pick})))
                })
            };
            let Some((origin, z, end)) = side else { break };
            if std::env::var_os("SW2SC_TRACE_CHECK").is_some() {
                eprintln!("trace-face: {} {} {} exact={} area={}", m.name, e.kind, f["name"], f["exact"], f["area"]);
            }
            sides.push((o.clone(), f, origin, z, end));
        }
        if sides.len() != 2 {
            skipped.push((m.name.clone(), why.unwrap_or_else(|| "no face found for a side".into())));
            continue;
        }
        // both sides on one placement (two parts of one subassembly, which stays rigid): a joint
        // of a placement with itself, which SolidCraft won't keep
        if sides[0].0["top"] == sides[1].0["top"] {
            skipped.push((m.name.clone(), "both its sides are in one subassembly, which stays rigid".into()));
            continue;
        }
        let (a, b) = (&ents[0], &ents[1]);
        // the frames in the assembly: a's x any direction across its z, b's x the same in the
        // world, so the joint's turn is nought
        let (ta, tb) = (&sides[0].0["transform"], &sides[1].0["transform"]);
        let (oa, za, ob, zb) = (to_world(ta, sides[0].2, true), to_world(ta, sides[0].3, false), to_world(tb, sides[1].2, true), to_world(tb, sides[1].3, false));
        let xa = across(za);
        let ya = cross(za, xa);
        let dd = [ob[0] - oa[0], ob[1] - oa[1], ob[2] - oa[2]];
        let mut flip = dot(za, zb) > 0.0;
        // An angle (perpendicular: one of 90 degrees) leaves b's z tilted from a's by the angle,
        // from facing it (with flip, from along it) towards a's y, then turned about a's z by
        // `turn`, then b about its own z by `spin`. b's x is a's x turned by `turn`, so the spin
        // is nought.
        let (mut xb, mut tilt, mut turn) = (xa, 0.0f64, 0.0f64);
        if matches!(jkind, "angle" | "perpendicular") {
            let c = dot(za, zb);
            flip = jkind == "angle" && c > 0.0;
            tilt = c.abs().clamp(0.0, 1.0).acos();
            if tilt > 1e-9 {
                let s = if flip { -1.0 } else { 1.0 };
                turn = (-s * dot(zb, xa)).atan2(s * dot(zb, ya));
            }
            xb = [0, 1, 2].map(|k| turn.cos() * xa[k] + turn.sin() * ya[k]);
        }
        // A line on a plane leaves b's z (the axis) along a's x turned about a's z by `turn`, b's
        // x along a's z, then b spun about its own z by `spin`: b's x is a's z, so the spin is
        // nought; the axis is `offset` off the plane.
        if jkind == "line_on_plane" {
            flip = false;
            turn = dot(zb, ya).atan2(dot(zb, xa));
            xb = za;
        }
        let (xa_l, xb_l) = (to_local(ta, xa, false), to_local(tb, xb, false));
        let constraint = if constraint.is_empty() { if crate::mates::aligned(a, b) { "flush" } else { "mate" } } else { constraint };
        let snap = |s: &(Value, Value, [f64; 3], [f64; 3], Option<Value>), x: [f64; 3]| {
            let mut sn = json!({"face": s.1["name"], "pick": s.1["point"], "type": "face_center", "x": x});
            if s.4.as_ref().is_some_and(|c| c["frame"] == true) {
                sn = json!({"type": "frame", "origin": s.2, "z": s.3, "x": x});
            } else if let Some(c) = &s.4 {
                sn["type"] = json!("circle_center");
                sn["pick"] = c["pick"].clone();
                if !c["end"].is_null() {
                    sn["end"] = c["end"].clone();
                }
            }
            let mut side = json!({"occurrence": s.0["id"], "snap": sn});
            if s.0["path"].as_array().is_some_and(|p| p.len() > 1) {
                side["path"] = s.0["path"].clone();
            }
            side
        };
        let (along, values) = match jkind {
            "planar" => (dot(dd, za), json!([dot(dd, xa), dot(dd, ya), 0.0])),
            "parallel" => (0.0, json!([dot(dd, xa), dot(dd, ya), dot(dd, za), 0.0])),
            "angle" | "perpendicular" => (0.0, json!([dot(dd, xa), dot(dd, ya), dot(dd, za), turn, 0.0])),
            "line_on_plane" => (dot(dd, za), json!([dot(dd, xa), dot(dd, ya), turn, 0.0])),
            _ => (0.0, json!([0.0, dot(dd, za)])),
        };
        let mut j = json!({"id": next, "name": m.name, "kind": jkind, "constraint": constraint,
                           "a": snap(&sides[0], xa_l), "b": snap(&sides[1], xb_l), "angle": if jkind == "angle" { tilt } else { 0.0 }, "offset": along,
                           "offset_xy": [0.0, 0.0], "limits": vec![Value::Null; n], "values": values});
        if jkind == "line_on_plane" {
            j.as_object_mut().map(|o| o.remove("constraint"));
        }
        next += 1;
        if flip {
            j["flip"] = json!(true);
        }
        if constraint == "distance" {
            let pname = format!("{}_D1", m.name.replace(|c: char| !c.is_alphanumeric(), "_"));
            params.push(json!({"name": pname, "expr": format!("{} mm", (along.abs() * 1e6).round() / 1e6), "unit": "mm", "model": false}));
            j["exprs"] = json!({"offset": if along < 0.0 { format!("-{pname}") } else { pname }});
        }
        if jkind == "angle" {
            let pname = format!("{}_D1", m.name.replace(|c: char| !c.is_alphanumeric(), "_"));
            params.push(json!({"name": pname, "expr": format!("{} deg", (tilt.to_degrees() * 1e6).round() / 1e6), "unit": "deg", "model": false}));
            j["exprs"] = json!({"angle": pname});
        }
        jtops.push([sides[0].0["top"].as_i64().unwrap_or(0), sides[1].0["top"].as_i64().unwrap_or(0)]);
        // (the same joint on the stand-in the check uses: its sides frames where the faces'
        // centres and normals are)
        let mut pj = j.clone();
        for (k, s, x) in [("a", &sides[0], xa_l), ("b", &sides[1], xb_l)] {
            pj[k]["snap"] = json!({"type": "frame", "origin": s.2, "z": s.3, "x": x});
        }
        // Host staging can report the original placements without solving the joints.
        // In that case use the source-derived frames, whose positions and axes we know,
        // instead of unverified face references that may resolve to different geometry.
        joints.push(joint_for_check(j, &pj, ev.verifies_joint_motion()));
        pjoints.push(pj);
    }
    let mut taken = 0;
    if !joints.is_empty() {
        // the joints hold the parts they join (in the format that keeps joints as SolidCraft
        // saves them): those come loose, but the first placement (as SolidWorks' first part,
        // fixed) and every part no joint holds stay grounded
        let first = occs.iter().find(|o| o["parent"] == 0).and_then(|o| o["id"].as_i64());
        // (a design too large to evaluate whole, or whose rebuild before and after the joints
        // won't be done in time, is checked on the stand-in alone, below)
        let est = rebuild_seconds(step_bytes(&feats, None));
        let large = frames || too_large(design) || ev.now() + 2.0 * est > LAST_CHECK_SECONDS;
        let t0 = ev.now();
        let before = if large { None } else { ev.evaluate(design) };
        // what a check of the whole design costs, and whether there's time left for one
        let cost = ev.now() - t0;
        let slow = cost > SLOW_EVAL_SECONDS;
        if std::env::var_os("SW2SC_TRACE_CHECK").is_some() {
            eprintln!("trace-check: at {:.0} s, rebuild about {est:.0} s, large {large}, before took {cost:.0} s", t0);
        }
        let room = |ev: &dyn crate::verify::Evaluator| ev.now() + cost < LAST_CHECK_SECONDS;
        let mut base = design.clone();
        if base["format"].as_str().is_some_and(|f| f < "solidcraft/74") {
            base["format"] = json!("solidcraft/74");
        }
        let mut ps = base["params"].as_array().cloned().unwrap_or_default();
        ps.extend(params);
        base["params"] = Value::Array(ps);
        base["next_id"] = json!(next);
        let build = |base: &Value, js: &[Value], set: &[usize]| -> Value {
            let mut d = base.clone();
            d["assembly"] = json!({"joints": set.iter().map(|&i| js[i].clone()).collect::<Vec<_>>()});
            let held: std::collections::HashSet<i64> = set.iter().flat_map(|&i| jtops[i]).collect();
            if let Some(os) = d["occurrences"].as_array_mut() {
                for o in os.iter_mut() {
                    let id = o["id"].as_i64();
                    if id != first && id.is_some_and(|i| held.contains(&i)) {
                        o["grounded"] = json!(false);
                    }
                }
            }
            d
        };
        // the check: every part where SolidWorks placed it (each body's centre of mass, and the
        // box of all of them, as before)
        let near = |a: Option<[f64; 3]>, b: Option<[f64; 3]>| match (a, b) {
            (Some(a), Some(b)) => (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3),
            (None, None) => true,
            _ => false,
        };
        let held = |a: &crate::verify::Eval, b: &crate::verify::Eval| {
            a.errors.is_empty() && near(a.lo, b.lo) && near(a.hi, b.hi) && near(a.com, b.com) && a.coms.len() == b.coms.len() && a.coms.iter().zip(&b.coms).all(|(x, y)| near(*x, *y))
                && a.boxes.len() == b.boxes.len() && a.boxes.iter().zip(&b.boxes).all(|(x, y)| match (x, y) { (Some(x), Some(y)) => (0..6).all(|k| (x[k] - y[k]).abs() < 1e-3), (None, None) => true, _ => false })
        };
        let all: Vec<usize> = (0..joints.len()).collect();
        // (a slow design goes to the stand-in at once: its kept joints take one check whole)
        let full_ok = !large && !slow && room(&*ev) && { before.as_ref().zip(ev.evaluate(&build(&base, &joints, &all)).as_ref()).is_some_and(|(b, a)| held(a, b)) };
        let good: Vec<usize> = if full_ok {
            all
        } else {
            // The joints that would move a part, found by halves on a stand-in first: each part
            // a few small cubes, each joint's sides frames where its faces' are, so that a check
            // takes no rebuild of the parts. The joints kept there are checked on the design.
            let proxy = proxy_design(&base, next);
            let pbefore = ev.evaluate(&build(&proxy, &pjoints, &[]));
            let trace = std::env::var_os("SW2SC_TRACE_CHECK").is_some();
            if trace {
                eprintln!("trace-check: stand-in {:?}", pbefore.as_ref().map(|p| (p.errors.clone(), p.coms.len())));
                if let Ok(p) = std::env::var("SW2SC_TRACE_CHECK") {
                    let _ = std::fs::write(&p, serde_json::to_string(&build(&proxy, &pjoints, &all)).unwrap_or_default());
                    let _ = std::fs::write(format!("{p}.joints.json"), serde_json::to_string_pretty(&json!({"faces": joints, "frames": pjoints})).unwrap_or_default());
                }
            }
            // (a stand-in SolidCraft doesn't evaluate, or whose parts come out with errors)
            let proxy_ok = pbefore.as_ref().is_some_and(|p| p.errors.is_empty() && !p.coms.is_empty());
            let proxy_why = match &pbefore {
                None => "not checked: the stand-in the joints are checked on wasn't evaluated".to_string(),
                Some(p) => format!("not checked: the stand-in the joints are checked on has errors ({})", p.errors.first().map_or("no bodies".to_string(), |e| e.chars().take(160).collect())),
            };
            let mut found = None;
            if let Some(pb) = pbefore.filter(|p| p.errors.is_empty() && !p.coms.is_empty()) {
                // (the stand-in's checks are quick: a minute of them at least, where the reading
                // of the parts' faces took the joints' time, within the plugin's ten minutes)
                let tp_end = t_end.max(ev.now() + 60.0).min(LAST_CHECK_SECONDS + 60.0);
                let (g, moving, unchecked) = culprits(&all, MAX_PROXY_CHECKS, &mut |set| (ev.now() < tp_end).then(|| ev.evaluate(&build(&proxy, &pjoints, set)).is_some_and(|a| held(&a, &pb))));
                // (where the time ran out, the joints checked so far are still kept: the rest
                // are left out as not checked)
                let whole = !large && room(&*ev);
                let confirmed = whole && !g.is_empty() && before.as_ref().zip(ev.evaluate(&build(&base, &joints, &g)).as_ref()).is_some_and(|(b, a)| held(a, b));
                if trace {
                    eprintln!("trace-check: stand-in kept {} of {}, moving {}, unchecked {}, confirmed {confirmed}", g.len(), all.len(), moving.len(), unchecked.len());
                }
                if !whole {
                    // too large to check where its faces resolve, or no time left for a check of
                    // the whole design: every joint on frames, where the stand-in has checked
                    // them (the parts' frames are the design's)
                    joints = pjoints.clone();
                    found = Some((g, moving, unchecked));
                } else if confirmed {
                    found = Some((g, moving, unchecked));
                } else if !g.is_empty() {
                    // The joints hold the parts on the stand-in but not on the design: some faces
                    // the joints snap to resolve elsewhere than their centres and normals as read
                    // here. Those joints keep their place on frames instead: the ones whose faces
                    // hold are found by halves (the rest, unchecked, take frames too).
                    let mixed = |faced: &[usize]| -> Vec<Value> { (0..joints.len()).map(|i| if faced.contains(&i) { joints[i].clone() } else { pjoints[i].clone() }).collect() };
                    let framed_ok = !room(&*ev) || before.as_ref().zip(ev.evaluate(&build(&base, &mixed(&[]), &g)).as_ref()).is_some_and(|(b, a)| held(a, b));
                    if framed_ok {
                        let (faced, _, _) = culprits(&g, MAX_CHECKS, &mut |set| (ev.now() < t_end && room(&*ev)).then(|| before.as_ref().zip(ev.evaluate(&build(&base, &mixed(set), &g)).as_ref()).is_some_and(|(b, a)| held(a, b))));
                        if trace {
                            let framed: Vec<&str> = g.iter().filter(|i| !faced.contains(i)).filter_map(|&i| joints[i]["name"].as_str()).collect();
                            eprintln!("trace-check: on frames {:?}", framed);
                        }
                        joints = mixed(&faced);
                        found = Some((g, moving, unchecked));
                    }
                }
            }
            // (else on the design itself: a large assembly is rebuilt whole for each check)
            let (g, moving, unchecked) = match found {
                Some(f) => f,
                // (nothing to check them on)
                None if large || !room(&*ev) => (vec![], vec![], all.clone()),
                None => culprits(&all, MAX_CHECKS, &mut |set| (ev.now() < t_end && room(&*ev)).then(|| before.as_ref().zip(ev.evaluate(&build(&base, &joints, set)).as_ref()).is_some_and(|(b, a)| held(a, b)))),
            };
            for i in moving {
                skipped.push((joints[i]["name"].as_str().unwrap_or("").to_string(), "it would move a part from where SolidWorks placed it".into()));
            }
            for i in unchecked {
                skipped.push((joints[i]["name"].as_str().unwrap_or("").to_string(), if proxy_ok || !large { "not checked: the search for the joints that would move parts stopped".to_string() } else { proxy_why.clone() }));
            }
            g
        };
        taken = good.len();
        *design = build(&base, &joints, &good);
        if taken == 0 {
            design.as_object_mut().map(|o| o.remove("assembly"));
        }
    }    (taken, skipped)
}

/// Without a solved-placement check, a face reference may resolve differently when the
/// assembly is opened. Use the corresponding local frames, which retain the saved placement.
pub(super) fn joint_for_check(faces: Value, frames: &Value, checks_motion: bool) -> Value {
    if checks_motion { faces } else { frames.clone() }
}

/// The joints of `all` that keep every part in place together, found by halves: a chunk is
/// kept where it adds to those kept without moving anything, else halved, down to the single
/// joints that move a part. At most `cap` checks, and none once `stays` says the time is up
/// (None). Returns the joints kept, those that move a part, and those not checked.
pub(super) fn culprits(all: &[usize], cap: usize, stays: &mut dyn FnMut(&[usize]) -> Option<bool>) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let (mut good, mut moving, mut unchecked) = (Vec::new(), Vec::new(), Vec::new());
    let mut queue: std::collections::VecDeque<Vec<usize>> = std::collections::VecDeque::new();
    let mid = all.len() / 2;
    queue.push_back(all[..mid].to_vec());
    queue.push_back(all[mid..].to_vec());
    let mut checks = 0usize;
    while let Some(chunk) = queue.pop_front() {
        if chunk.is_empty() {
            continue;
        }
        checks += 1;
        if checks > cap {
            unchecked.extend(chunk);
            continue;
        }
        let mut trial = good.clone();
        trial.extend(&chunk);
        let Some(ok) = stays(&trial) else {
            unchecked.extend(chunk);
            continue;
        };
        if ok {
            good = trial;
        } else if chunk.len() == 1 {
            moving.push(chunk[0]);
        } else {
            let h = chunk.len() / 2;
            queue.push_front(chunk[h..].to_vec());
            queue.push_front(chunk[..h].to_vec());
        }
    }
    (good, moving, unchecked)
}

/// The design with each part's solid replaced by one body of three small cubes (not in a line,
/// so that any move of the part moves its centre of mass or its box), for checking where joints leave the parts without
/// rebuilding them. Component patterns stay; every other feature goes.
pub(super) fn proxy_design(base: &Value, next: i64) -> Value {
    // (everything but the features, which can be hundreds of megabytes of solids)
    let mut d = Value::Object(base.as_object().map(|o| o.iter().filter(|(k, _)| *k != "features").map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default());
    let feats: &[Value] = base["features"].as_array().map_or(&[], |v| v.as_slice());
    let mut comps: Vec<i64> = feats.iter().filter(|f| f["type"] != "pattern").filter_map(|f| f["component"].as_i64()).filter(|c| *c != 0).collect();
    comps.sort();
    comps.dedup();
    let mut out: Vec<Value> = Vec::new();
    let mut id = next.max(base["next_id"].as_i64().unwrap_or(0));
    for c in comps {
        // (one body of the three, so that a design of thousands of placements has a body each,
        // not three: what measuring them gives a plugin back is 1 MiB at most; its centre of
        // mass and its box together move with any move of the part)
        let body = format!("stand-in {c}");
        for (k, corner) in [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 20.0, 0.0]].iter().enumerate() {
            let mut f = json!({"id": id, "name": format!("stand-in {c}.{k}"), "suppressed": false, "component": c, "type": "box",
                               "corner": corner, "length": "1", "width": "1", "height": "1", "param_names": []});
            if k == 0 {
                f["operation"] = json!("new_body");
                f["body_names"] = json!([body]);
            } else {
                f["operation"] = json!("join");
                f["targets"] = json!([body]);
                f["touching"] = json!("one_body");
            }
            out.push(f);
            id += 1;
        }
    }
    out.extend(feats.iter().filter(|f| f["type"] == "pattern").cloned());
    d["features"] = Value::Array(out);
    d["next_id"] = json!(id);
    d
}
