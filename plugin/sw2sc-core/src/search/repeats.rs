use super::*;

/// The features a mirror's or pattern's record says it copies, where all of them are built.
pub(super) fn sources(f: &Feature, built: &[Feature]) -> Option<Vec<String>> {
    (!f.sources.is_empty() && f.sources.iter().all(|s| built.iter().any(|x| x.name == *s))).then(|| f.sources.clone())
}

/// The features and, for each mirror or pattern among them, what it copies, all the way down, in
/// the tree's order: repeating a pattern repeats its original with its copies.
pub(super) fn with_originals(sources: &[String], built: &[Feature]) -> Vec<String> {
    let mut names: HashSet<&String> = sources.iter().collect();
    for g in built.iter().rev() {
        if (g.kind == "mirror" || g.kind == "pattern") && names.contains(&g.name) {
            names.extend(g.sources.iter());
        }
    }
    built.iter().filter(|g| names.contains(&g.name)).map(|g| g.name.clone()).collect()
}

/// The pattern as its record places it: the direction of each row, or the axis (the way round it
/// is not read, so both, and the angle as the step or as the whole).
pub(super) fn recorded_patterns(f: &Feature) -> Vec<Value> {
    let pt = &f.pattern;
    let num = |k: &str| pt.get(k).and_then(Value::as_f64);
    let vec = |k: &str, sign: f64, nd: usize| pt.get(k).filter(|v| v.is_array()).map(|v| v3(v).map(|c| round(sign * c, nd) + 0.0));
    let n = num("count1").unwrap_or(0.0).trunc() as i64;
    let mut out = Vec::new();
    if pt.get("kind").and_then(Value::as_str) == Some("linear") {
        let (Some(dir1), Some(spacing1)) = (vec("dir1", 1.0, 12), num("spacing1")) else { return out };
        let mut p = json!({"type": "rectangular", "dir1": dir1, "count1": n.to_string(), "spacing1": repr(spacing1)});
        let n2 = num("count2").unwrap_or(1.0).max(1.0);
        if n2 > 1.0 {
            let (Some(dir2), Some(spacing2)) = (vec("dir2", 1.0, 12), num("spacing2")) else { return out };
            p["dir2"] = json!(dir2);
            p["count2"] = json!((n2.trunc() as i64).to_string());
            p["spacing2"] = json!(repr(spacing2));
        }
        let skip: Vec<Value> = skipped(f).into_iter().filter(|(i, j)| *i < n && (*j as f64) < n2).map(|(i, j)| json!([[0, i, j]])).collect();
        if !skip.is_empty() {
            p["skip"] = json!(skip);
        }
        out.push(p);
        return out;
    }
    let (Some(origin), Some(step)) = (vec("origin", 1.0, 9), num("angle")) else { return out };
    let whole = step * (n - 1) as f64;
    for tot in if n > 1 && whole < 360.0 { vec![whole, step] } else { vec![step] } {
        for sign in [1.0, -1.0] {
            let Some(axis) = vec("axis", sign, 12) else { return vec![] };
            out.push(json!({"type": "circular", "origin": origin, "axis": axis, "count": n.to_string(), "angle": format!("{} deg", g(tot))}));
        }
    }
    let skip: Vec<Value> = skipped(f).into_iter().filter(|(i, _)| *i < n).map(|(i, _)| json!([[0, i, 0]])).collect();
    if !skip.is_empty() {
        let mut with = out.clone();
        with.iter_mut().for_each(|p| p["skip"] = json!(skip));
        with.extend(out);
        out = with;
    }
    out
}

/// A sketch-point grid stores its steps in sketch coordinates. Use the same selected frame as the
/// sketch feature so the SolidCraft rectangular pattern follows that sketch in model space.
pub(super) fn sketch_pattern_candidate(pt: &IndexMap<String, Value>, sk: &Sketch, choice: usize) -> Option<Value> {
    let vec2 = |key: &str| -> Option<[f64; 2]> {
        let v = pt.get(key)?.as_array()?;
        Some([v.first()?.as_f64()?, v.get(1)?.as_f64()?])
    };
    let count = |key: &str| {
        let n = pt.get(key)?.as_f64()?;
        (n >= 2.0 && n.fract() == 0.0).then_some(n)
    };
    let spacing = |key: &str| pt.get(key)?.as_f64().filter(|v| v.is_finite() && *v > 0.0);
    let dir1 = vec2("dir1_local")?;
    let dir2 = vec2("dir2_local")?;
    let count1 = count("count1")?;
    let count2 = count("count2")?;
    let spacing1 = spacing("spacing1")?;
    let spacing2 = spacing("spacing2")?;
    let frame = sk.planes.get(choice.min(sk.planes.len().saturating_sub(1)))?.0 .0;
    let world = |v: [f64; 2]| std::array::from_fn(|i| v[0] * frame[0][i] + v[1] * frame[1][i]);
    let (dir1, dir2) = (world(dir1), world(dir2));
    let unit = |v: &[f64; 3]| (dot(v, v) - 1.0).abs() < 1e-9;
    if !unit(&dir1) || !unit(&dir2) || dot(&dir1, &dir2).abs() >= 1e-9 {
        return None;
    }
    Some(json!({
        "type": "rectangular", "dir1": dir1, "count1": format!("{}", count1 as i64), "spacing1": repr(spacing1),
        "dir2": dir2, "count2": format!("{}", count2 as i64), "spacing2": repr(spacing2),
        "alignment": "right", "alignment2": "right"
    }))
}

/// Directions of a common sketch frame for the explicitly recorded sources.
/// Conflicting or missing profiles leave the ordinary axis search unchanged.
pub(super) fn source_pattern_axes(f: &Feature, feats: &[Feature], built: &[Feature], planes: &HashMap<String, usize>) -> Vec<[f64; 3]> {
    if f.path.is_some() || sources(f, built).is_none() { return vec![]; }
    let mut frame: Option<[[f64; 3]; 2]> = None;
    for name in &f.sources {
        let Some(source) = feats.iter().find(|g| g.name == *name) else { return vec![]; };
        let Some(profile) = source.profile.as_ref().and_then(|n| feats.iter().find(|g| g.name == *n)) else { return vec![]; };
        let Some(sk) = profile.sketch.as_ref() else { return vec![]; };
        let Some((plane, _)) = sk.planes.get(planes.get(&profile.name).copied().unwrap_or(0)) else { return vec![]; };
        let axes = [plane.0[0], plane.0[1]];
        if axes.iter().flatten().any(|v| !v.is_finite()) || axes.iter().any(|v| (dot(v, v) - 1.0).abs() > 1e-9)
            || dot(&axes[0], &axes[1]).abs() > 1e-9 { return vec![]; }
        if frame.is_some_and(|old| (0..2).any(|k| (dot(&old[k], &axes[k]).abs() - 1.0).abs() > 1e-9)) { return vec![]; }
        frame = Some(axes);
    }
    frame.map(|[x, y]| vec![x, x.map(|v| -v), y, y.map(|v| -v)]).unwrap_or_default()
}

pub(super) fn same_pattern_axis(a: &[f64; 3], b: &[f64; 3]) -> bool {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>() < 1e-18
}

#[cfg(test)]
mod source_pattern_axes_tests {
    use super::{source_pattern_axes, Feature, HashMap, Sketch};

    fn source(name: &str, axes: [[f64; 3]; 3]) -> (Feature, Feature) {
        let mut sketch = Sketch::new(&format!("{name}Sketch"), 0);
        sketch.add_plane(&(axes, [0.0; 3]), "synthetic", false);
        let mut profile = Feature::new("sketch", &sketch.name, 0, "");
        profile.sketch = Some(sketch);
        let mut cut = Feature::new("cut", name, 1, "");
        cut.profile = Some(profile.name.clone());
        (profile, cut)
    }

    #[test]
    fn recorded_sources_must_share_a_valid_frame() {
        let rotated = [[0.6, 0.8, 0.0], [-0.8, 0.6, 0.0], [0.0, 0.0, 1.0]];
        let (sk, cut) = source("Cut", rotated);
        let mut pattern = Feature::new("pattern", "Repeat", 2, "");
        pattern.sources = vec![cut.name.clone()];
        let planes = HashMap::new();
        let feats = vec![sk.clone(), cut.clone()];
        assert_eq!(source_pattern_axes(&pattern, &feats, &[cut.clone()], &planes),
                   vec![rotated[0], [-0.6, -0.8, 0.0], rotated[1], [0.8, -0.6, -0.0]]);
        pattern.path = Some("Path".into());
        assert!(source_pattern_axes(&pattern, &feats, &[cut.clone()], &planes).is_empty());
        pattern.path = None;
        let (other_sk, other) = source("Other", [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        pattern.sources.push(other.name.clone());
        let all = vec![sk, cut.clone(), other_sk, other.clone()];
        assert!(source_pattern_axes(&pattern, &all, &[cut.clone(), other], &planes).is_empty());
        pattern.sources = vec!["Missing".into()];
        assert!(source_pattern_axes(&pattern, &all, &[cut], &planes).is_empty());
    }
}

/// Candidate feature sets or the whole body to mirror. A body-mirror record
/// identifies the body as the source, so try that interpretation first.
pub(super) fn mirror_targets(f: &Feature, built: &[Feature]) -> Vec<Value> {
    let solid: Vec<&Feature> = built.iter().filter(|x| ["boss", "cut", "hole", "fillet", "chamfer"].contains(&x.kind.as_str())).collect();
    let last_boss = solid.iter().enumerate().filter(|(_, x)| x.kind == "boss").map(|(k, _)| k).max().unwrap_or(0);
    let names = |s: &[&Feature]| s.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
    let sets = [names(&solid[(last_boss + 1).min(solid.len())..]), names(&solid[1.min(solid.len())..]), names(&solid[solid.len().saturating_sub(1)..])];
    let mut whats: Vec<Value> = Vec::new();
    for (k, s) in sets.iter().enumerate() {
        if !s.is_empty() && !sets[..k].contains(s) { whats.push(json!(s)); }
    }
    whats.push(json!("body"));
    if let Some(s) = sources(f, built) {
        // (first with what a mirror or pattern among them copies, as for patterns: a part was seen
        // whose mirrored pattern has its original mirrored too, though only the pattern is named)
        let all = with_originals(&s, built);
        whats.retain(|w| *w != json!(s) && *w != json!(all));
        whats.insert(0, json!(s));
        if all != s {
            whats.insert(0, json!(all));
        }
    }
    if f.cls == "moMirrorSolid_c" {
        if let Some(i) = whats.iter().position(|w| w == "body") {
            let body = whats.remove(i);
            whats.insert(0, body);
        }
    }
    whats
}

/// `p` with a solid copy of the sheet made for the tab `name`, unless there is one already.
pub(super) fn on_solid_tab(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, p: &Picks, name: &str) -> Picks {
    let Some(prev) = i.checked_sub(1).map(|k| sh.order[k].name.clone()) else { return p.clone() };
    let (d, r) = ctx.prefix(choices, p, &prev);
    let solid = d["features"].as_array().into_iter().flatten().rev().find_map(|g| match g["type"].as_str() {
        Some("sheet_recognize") => Some(false),
        Some("box") if g["name"].as_str().is_some_and(|n| n.ends_with(" (solid)")) => Some(true),
        _ => None,
    });
    match r.and_then(|e| e.names.first().cloned()) {
        Some(body) if solid != Some(true) => p.with(&format!("solid:{name}"), json!(body)),
        _ => p.clone(),
    }
}

/// The tab of step `i` as a block as thick as the sheet on a solid copy of it, to either side of its
/// sketch: first the side that leaves fewer flat faces in planes the part has none in. In the
/// second pass only (see `Ctx::solid`).
pub(super) fn tab_as_block(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, p0: &Picks, sink: &mut Sink) -> bool {
    if !ctx.solid {
        ctx.solid_wanted = true;
        return false;
    }
    let name = sh.order[i].name.clone();
    let base = on_solid_tab(ctx, sh, i, choices, p0, &name);
    let mut ways: Vec<(usize, Picks, Option<Eval>)> = Vec::new();
    for way in ["positive", "negative"] {
        let p1 = base.with(&format!("block:{name}"), json!(way));
        let (d, r) = ctx.prefix(choices, &p1, &name);
        if r.as_ref().is_some_and(|e| e.errors.is_empty()) {
            ways.push((planes_missed(ctx, &d), p1, r));
        }
    }
    ways.sort_by_key(|w| w.0); // stable
    let mut seen = Vec::new();
    ways.into_iter().any(|(_, p1, r)| go_on(ctx, sh, i, choices, p1, r, &mut seen, true, sink))
}

/// Whether the sheet is a solid copy where `name` comes, and SolidCraft refuses to make it sheet
/// metal again, or leaves some of it out when it does (a tab joined on over a bend, without a word).
pub(super) fn not_sheet_again(ctx: &mut Ctx, choices: &Choices, picks: &Picks, name: &str) -> bool {
    let d = ctx.design(choices, picks, Some(name));
    let Some(at) = d["features"].as_array().and_then(|a| a.iter().rposition(|g| g["type"].as_str() == Some("sheet_recognize") && g["name"].as_str() == Some(&format!("{name} (sheet)")))) else { return false };
    let mut d = d;
    if let Some(a) = d["features"].as_array_mut() {
        a.truncate(at + 1);
    }
    let Some(after) = ctx.ev.evaluate(&d) else { return false };
    if after.failed.contains(&at) {
        return true;
    }
    if let Some(a) = d["features"].as_array_mut() {
        a.truncate(at);
    }
    let before = ctx.ev.evaluate(&d).and_then(|e| e.volume);
    matches!((before, after.volume), (Some(b), Some(a)) if b - a > 1e-5 * b.max(1.0))
}

/// The build up to a mirror or pattern: where its only refusals are tabs' copies that add nothing
/// (they lie inside the face already, which SolidWorks passes over), without those.
pub(super) fn copies_that_add(ctx: &mut Ctx, choices: &Choices, p: Picks, name: &str) -> (Picks, Option<Eval>) {
    let (d, r) = ctx.prefix(choices, &p, name);
    let Some(e) = r.as_ref().filter(|e| !e.errors.is_empty() && e.errors.iter().all(|m| m.contains("the tab adds no material"))) else { return (p, r) };
    let idle: Vec<i64> = e.failed.iter().filter_map(|&k| d["features"][k]["id"].as_i64()).collect();
    let p = p.with(&format!("idle:{name}"), json!(idle));
    let r = ctx.prefix(choices, &p, name).1;
    (p, r)
}

/// The copies a pattern's record leaves out, as steps along its directions (none along the second
/// counted as 0).
pub(super) fn skipped(f: &Feature) -> Vec<(i64, i64)> {
    let all = f.pattern.get("skip").and_then(Value::as_array).cloned().unwrap_or_default();
    all.iter().filter_map(|s| Some((s.get(0)?.as_i64()?, s.get(1)?.as_i64()?.max(0)))).filter(|(i, j)| i + j > 0).collect()
}

/// `try_pick` on a partial build already evaluated.
#[allow(clippy::too_many_arguments)]
pub(super) fn go_on(ctx: &mut Ctx, sh: &Shared, i: usize, choices: &Choices, p2: Picks, r: Option<Eval>, seen: &mut Vec<GeoKey>, reach: bool, sink: &mut Sink) -> bool {
    if !ok_at(ctx, sh, &r, i) {
        return false;
    }
    let r = r.unwrap();
    if reach && !sh.reachable(ctx.rf.as_ref(), &r, i) {
        return false;
    }
    let mut key = geometry_key(&r);
    if matches!(sh.order[i].kind.as_str(), "pattern" | "mirror") {
        key = key.of_copies();
    }
    if seen.contains(&key) {
        return false;
    }
    seen.push(key);
    step(ctx, sh, i + 1, choices, &p2, r.volume, sink)
}

/// What a search from step `i` on goes by, but for the solid built so far: the planes of the
/// sketches still to be used, and every choice made so far except how the cuts before it were made
/// (their direction, start and end, which show in that solid alone). None where a feature still to
/// come repeats another as it was made, or bends the sheet.
pub(super) fn going_on_from(ctx: &Ctx, sh: &Shared, i: usize, choices: &Choices, picks: &Picks, vol: Option<f64>) -> Option<String> {
    let (done, left) = sh.order.split_at_checked(i).filter(|(done, left)| !done.is_empty() && !left.is_empty())?;
    if !left.iter().all(|f| ["boss", "cut", "hole", "fillet", "chamfer"].contains(&f.kind.as_str())) || ctx.feats.iter().any(|f| f.kind.starts_with("sheet")) {
        return None;
    }
    let cuts: HashSet<&str> = done.iter().filter(|f| f.kind == "cut").map(|f| f.name.as_str()).collect();
    let made = |k: &str| k.split_once(':').is_some_and(|(what, name)| ["start", "span", "to", "flipside", "draftout"].contains(&what) && cuts.contains(name));
    let mut parts: Vec<String> = ctx.planes.iter().filter(|(n, _)| left.iter().any(|f| f.profile.as_ref() == Some(*n))).map(|(n, k)| format!("on {n}={k}")).collect();
    parts.extend(choices.iter().filter(|(k, _)| !cuts.contains(k.as_str())).map(|(k, v)| format!("way {k}={v}")));
    parts.extend(picks.v.iter().filter(|(k, _)| !made(k)).map(|(k, v)| format!("pick {k}={v}")));
    for m in picks.known.iter().flat_map(|k| k.iter()) {
        let mut faces: Vec<String> = m.iter().map(|(r, f)| format!("{r:?}={f:?}")).collect();
        faces.sort();
        parts.push(format!("faces {}", faces.join(",")));
    }
    parts.sort();
    Some(format!("{i} {:?} {} {}", (ctx.constraints, ctx.dimensions_only, ctx.relax_box, ctx.solid), k6(vol), parts.join("|")))
}

/// A design's solid as the steps after it see it: each edge of its body, by name and place, its
/// sketches' curves, its features and parameters. How a cut was made is left out, as in `going_on_from`, and so
/// is the plane of a sketch that only cuts use.
pub(super) fn solid_key(d: &Value, edges: &Value) -> String {
    fn put(v: &Value, out: &mut String) {
        match v {
            Value::Number(n) if n.is_f64() => out.push_str(&k6(n.as_f64()).to_string()),
            Value::Array(a) => a.iter().for_each(|x| { put(x, out); out.push(','); }),
            Value::Object(o) => o.iter().for_each(|(k, x)| { out.push_str(k); out.push(':'); put(x, out); out.push(','); }),
            _ => out.push_str(&v.to_string()),
        }
    }
    let mut out = String::new();
    put(edges, &mut out);
    put(&d["params"], &mut out);
    let feats = d["features"].as_array().map_or(&[][..], |a| a.as_slice());
    let cut = |f: &Value| f["type"] == "extrude" && f["operation"] == "cut";
    for f in feats {
        let part = if f["type"] == "sketch" {
            let mut users = feats.iter().filter(|g| g["sketch"] == f["id"]).peekable();
            let plane = if users.peek().is_some() && users.all(cut) { &Value::Null } else { &f["plane"] };
            json!([f["id"], f["name"], plane, f["sketch"]["points"], f["sketch"]["curves"]])
        } else if cut(f) {
            json!([f["id"], f["name"], f["sketch"]])
        } else {
            f.clone()
        };
        out.push('|');
        put(&part, &mut out);
    }
    out
}
