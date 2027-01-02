use super::*;

/// `mass_placed` is tried this often in one search.
pub(super) const MASS_FLIPS: u8 = 3;

/// How far apart two centres of mass lie (mm).
pub(super) fn com_apart(a: &Eval, b: &Eval) -> Option<f64> {
    let (a, b) = (a.com?, b.com?);
    Some((0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt())
}

/// The design with the direction of one blind extrusion reversed, for each such extrusion.
pub(super) fn one_way_reversed(d: &Value) -> Vec<Value> {
    let Some(features) = d["features"].as_array() else { return vec![] };
    features.iter().enumerate().filter_map(|(i, f)| {
        let extent = &f["extent"];
        if f["type"] != "extrude" || extent["through_all"] == true || !extent["to"].is_null() || !extent["distance2"].is_null() {
            return None;
        }
        let other = match extent["direction"].as_str()? {
            "positive" => "negative",
            "negative" => "positive",
            _ => return None,
        };
        let mut t = d.clone();
        t["features"][i]["extent"]["direction"] = json!(other);
        Some(t)
    }).collect()
}

/// The design with one sketch on a plane turned half round its normal, and the same with one of
/// the extrusions from that sketch on reversed.
pub(super) fn turns_of(d: &Value) -> Vec<Value> {
    let Some(features) = d["features"].as_array() else { return vec![] };
    let turned = |v: &Value| json!(v.as_array().map_or(vec![], |a| a.iter().map(|c| c.as_f64().map_or(0.0, |x| 0.0 - x)).collect::<Vec<_>>()));
    let other = |i: usize| match features[i]["extent"]["direction"].as_str() {
        Some("positive") => Some("negative"),
        Some("negative") => Some("positive"),
        _ => None,
    };
    let mut alone = Vec::new();
    let mut with = Vec::new();
    for (k, f) in features.iter().enumerate().rev() {
        if f["type"] != "sketch" || f["plane"]["type"] != "custom" {
            continue;
        }
        let mut t = d.clone();
        let plane = &mut t["features"][k]["plane"]["plane"];
        for axis in ["x_dir", "y_dir"] {
            plane[axis] = turned(&plane[axis]);
        }
        for i in (k + 1..features.len()).rev() {
            if let Some(way) = other(i) {
                let mut u = t.clone();
                u["features"][i]["extent"]["direction"] = json!(way);
                with.push(u);
            }
        }
        alone.push(t);
    }
    alone.extend(with);
    alone
}

/// A face's surface, whatever way it faces along an axis: a plane by its normal and place along
/// it, a cylinder by its axis line and radius, anything else by where it lies.
pub(super) fn surface_of(f: &Value) -> String {
    let three = |v: &Value| [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0));
    let r = |x: f64| (x * 20.0).round() as i64;
    let kind = f["surface_type"].as_str().unwrap_or("");
    if kind == "plane" {
        let (n, p) = (three(&f["plane_normal"]), three(&f["point"]));
        return format!("P {:?} {}", n.map(r), r(dot(&n, &p)));
    }
    if f["cylinder"].is_object() {
        let (mut a, o) = (three(&f["cylinder"]["axis"]), three(&f["cylinder"]["origin"]));
        if a.iter().find(|c| c.abs() > 1e-6).is_some_and(|c| *c < 0.0) {
            a = a.map(|c| -c);
        }
        let along = dot(&a, &o);
        let foot = [0, 1, 2].map(|i| r(o[i] - along * a[i]));
        return format!("C {:?} {foot:?} {}", a.map(r), r(f["cylinder"]["radius"].as_f64().unwrap_or(0.0)));
    }
    format!("{kind} {:?} {:?}", three(&f["centroid"]).map(r), three(&f["point"]).map(r))
}

/// The area on each surface of a solid.
/// (in a fixed order, so two runs add the areas up the same)
pub(super) fn surface_areas(faces: &[Value]) -> std::collections::BTreeMap<String, f64> {
    let mut areas = std::collections::BTreeMap::new();
    for f in faces {
        *areas.entry(surface_of(f)).or_insert(0.0) += f["area"].as_f64().unwrap_or(0.0);
    }
    areas
}

/// The share of the part's area that lies on other surfaces in a design, or on none of its.
pub(super) fn surfaces_apart(part: &std::collections::BTreeMap<String, f64>, got: &std::collections::BTreeMap<String, f64>) -> f64 {
    let total: f64 = part.values().sum();
    let missing: f64 = part.iter().map(|(k, a)| (a - got.get(k).copied().unwrap_or(0.0)).abs()).sum();
    let extra: f64 = got.iter().filter(|(k, _)| !part.contains_key(*k)).map(|(_, a)| a.abs()).sum();
    (missing + extra) / total.max(1e-9)
}

/// How near the part's volume and area the closest design must be for its sketches to be turned.
pub(super) const TURNABLE_GAP: f64 = 0.02;

/// Each way the sketch at `k` of `d`, on a plane, can be turned: half round, mirrored either way,
/// or on another plane the file gives (`planes`, by sketch name), each with the extrusions from it
/// kept or reversed. A profile made from the same sketch (the flip side of a cut) turns with it.
pub(super) fn sketch_turns(d: &Value, k: usize, planes: &HashMap<String, Vec<Value>>) -> Vec<Value> {
    let Some(features) = d["features"].as_array() else { return vec![] };
    let f = &features[k];
    // (a profile made from a sketch is turned with it, not on its own)
    let read = |g: &Value| g["name"].as_str().is_some_and(|n| planes.contains_key(n));
    if f["type"] != "sketch" || f["plane"]["type"] != "custom" || !read(f) {
        return vec![];
    }
    let turned = |v: &Value| json!(v.as_array().map_or(vec![], |a| a.iter().map(|c| c.as_f64().map_or(0.0, |x| 0.0 - x)).collect::<Vec<_>>()));
    let plane = &f["plane"]["plane"];
    let (x, y, o) = (&plane["x_dir"], &plane["y_dir"], &plane["origin"]);
    let mut ways = vec![
        json!({"origin": o, "x_dir": turned(x), "y_dir": turned(y)}),
        json!({"origin": o, "x_dir": turned(x), "y_dir": y}),
        json!({"origin": o, "x_dir": x, "y_dir": turned(y)}),
    ];
    ways.extend(f["name"].as_str().and_then(|n| planes.get(n)).into_iter().flatten().cloned());
    let same: Vec<usize> = (k..features.len()).filter(|&i| i == k || (features[i]["plane"] == f["plane"] && !read(&features[i]))).collect();
    let users: Vec<usize> = (k + 1..features.len())
        .filter(|&i| features[i]["extent"]["direction"].is_string() && same.iter().any(|&j| i == j + 1 || i == j + 2))
        .take(3)
        .collect();
    let mut out = Vec::new();
    for way in ways {
        for reversed in 0..1usize << users.len() {
            let mut t = d.clone();
            for &j in &same {
                t["features"][j]["plane"]["plane"] = way.clone();
            }
            for (n, &i) in users.iter().enumerate() {
                if reversed >> n & 1 == 1 {
                    let other = match features[i]["extent"]["direction"].as_str() {
                        Some("positive") => "negative",
                        Some("negative") => "positive",
                        _ => continue,
                    };
                    t["features"][i]["extent"]["direction"] = json!(other);
                }
            }
            if t != *d {
                out.push(t);
            }
        }
    }
    out
}

/// The cut at `k` of `d` made after each boss that comes later instead, through all: a cut to the
/// next face that the part shows running through a boss too was moved below it in the tree.
/// `to_next` names the part's cuts that end at the next face.
pub(super) fn cut_later(d: &Value, k: usize, to_next: &HashSet<String>) -> Vec<Value> {
    let Some(features) = d["features"].as_array() else { return vec![] };
    let f = &features[k];
    if !f["name"].as_str().is_some_and(|n| to_next.contains(n)) || f["extent"]["direction"].is_null() {
        return vec![];
    }
    let mut cut = f.clone();
    cut["extent"] = json!({"convention": "total_distance", "direction": f["extent"]["direction"], "distance": "0", "through_all": true});
    (k + 1..features.len())
        .filter(|&i| features[i]["type"] == "extrude" && features[i]["operation"] == "join")
        .map(|i| {
            let mut moved = features.clone();
            moved.remove(k);
            moved.insert(i, cut.clone());
            let mut t = d.clone();
            t["features"] = Value::Array(moved);
            t
        })
        .collect()
}

/// The search's closest design, near the part in volume and area, with its sketches turned one at
/// a time, each keeping the turn that puts the most of the part's surfaces where the part has
/// them: a hole's sketch read mirrored leaves volume and area almost as they are, and too many
/// sketches of a long tree may be read that way for every pairing of their planes to be tried.
pub(super) fn turn_to_faces(ctx: &mut Ctx, budget: f64) -> Option<Value> {
    let rf = ctx.rf.clone()?;
    let closest = ctx.out.closest.as_ref()?;
    if ctx.out.gave_up.is_some() || !closest.errors.is_empty() || gap(closest, &rf) > TURNABLE_GAP {
        return None;
    }
    let mut design = ctx.out.closest_design.clone()?;
    let planes: HashMap<String, Vec<Value>> = ctx
        .feats
        .iter()
        .filter_map(|f| {
            let frames = f.sketch.as_ref()?.planes.iter().map(|(([x, y, _], t), _)| {
                json!({"origin": t.map(|v| v * 1000.0), "x_dir": x, "y_dir": y})
            });
            Some((f.name.clone(), frames.collect()))
        })
        .collect();
    let to_next: HashSet<String> = ctx.feats.iter().filter(|f| f.kind == "cut" && f.end_type == Some(2)).map(|f| f.name.clone()).collect();
    // (a tree asked for is built in what is left: no time of its own past the search's)
    let until = if ctx.keep_partial { ctx.last_deadline } else { ctx.ev.now() + budget };
    if ctx.ev.now() > until {
        return None;
    }
    ctx.deadline.set(until);
    let reference = ctx.reference.clone();
    let part = surface_areas(&ctx.body_faces(&reference));
    if part.is_empty() {
        return None;
    }
    let mut apart = surfaces_apart(&part, &surface_areas(&ctx.body_faces(&design)));
    // (each sweep that goes on betters the score, so the sweeps end; the limit only guards)
    for _ in 0..6 {
        let before = apart;
        for k in 0..design["features"].as_array().map_or(0, |a| a.len()) {
            let mut best: Option<(f64, Value)> = None;
            for t in sketch_turns(&design, k, &planes).into_iter().chain(cut_later(&design, k, &to_next)) {
                if ctx.ev.now() > until {
                    return None;
                }
                let Some(r) = ctx.ev.evaluate(&t) else { continue };
                if !r.errors.is_empty() {
                    continue;
                }
                let score = surfaces_apart(&part, &surface_areas(&ctx.body_faces(&t)));
                if score < apart - 1e-6 && best.as_ref().is_none_or(|b| score < b.0) {
                    best = Some((score, t));
                }
            }
            let Some((score, t)) = best else { continue };
            if std::env::var_os("SW2SC_TRACE").is_some() {
                eprintln!("trace: sketch {} turned: surfaces apart {apart:.5} -> {score:.5} at {:.0}s", design["features"][k]["name"], ctx.ev.now() - until + budget);
            }
            (apart, design) = (score, t);
            if same(ctx.ev.evaluate(&design).as_ref(), Some(&rf)) && ctx.judge(&design) {
                return Some(ctx.instead.clone().unwrap_or(design));
            }
        }
        if apart >= before {
            break;
        }
    }
    None
}
