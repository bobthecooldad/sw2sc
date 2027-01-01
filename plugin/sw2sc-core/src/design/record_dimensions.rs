use super::*;

pub(super) const DISTANCES: [&str; 5] = ["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist", "sgPntLineDist", "sgLLDist"];

/// A dimension's operands: point ids and curve ids.
pub(super) type Operands = (Vec<u32>, Vec<String>);

/// The points and lines a dimension's handles name, points by record position (or, not `raw`, by
/// id) and line numbers `step` off the reader's; None when one names nothing read.
pub(super) fn record_operands(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, d: &crate::features::Dim, step: i64, raw: bool) -> Option<Operands> {
    let (mut points, mut lines, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    for h in &d.handles {
        if !seen.insert((h.cls.clone(), h.id)) { continue; }
        match h.cls.as_str() {
            "sgPointHandle" => {
                let id = if raw { sk.raw_point_ids.get(h.id as usize).copied().flatten() } else { h.id.checked_add(1 + sk.handle_shift) };
                points.push(id.filter(|id| p.contains_key(id))?);
            }
            "sgLineHandle" => {
                let id = u16::try_from(h.id as i64 + step).ok()?;
                let cid = sk.curve_of.get(&("line".to_string(), id)).filter(|c| c.starts_with('l'))?;
                let n: usize = cid[1..].parse().ok()?;
                if n == 0 || n > sk.lines.len() { return None; }
                lines.push(cid.clone());
            }
            _ => return None,
        }
    }
    (points.len() + lines.len() == 2 && !(lines.len() == 2 && lines[0] == lines[1])).then_some((points, lines))
}

/// The class the operands measure exactly the value as, "" when more than one does, None when
/// none does.
pub(super) fn measured_class(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, cls: &str, val: f64, (points, lines): &Operands) -> Option<String> {
    let val = val.abs();
    let ends: Vec<_> = lines.iter().map(|c| { let (a, b) = sk.lines[c[1..].parse::<usize>().unwrap() - 1]; (p[&a], p[&b]) }).collect();
    let ways: Vec<_> = ends.iter().map(|(a, b)| (b.0 - a.0, b.1 - a.1)).collect();
    if ways.iter().any(|w| w.0.hypot(w.1) < 1e-9) { return None; }
    if lines.is_empty() {
        let (a, b) = (p[&points[0]], p[&points[1]]);
        let (dx, dy) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
        let hits: Vec<&str> = [("sgPntPntDist", dx.hypot(dy)), ("sgPntPntHorDist", dx), ("sgPntPntVertDist", dy)]
            .into_iter().filter(|(_, m)| (m - val).abs() < 1e-9).map(|(k, _)| k).collect();
        if hits.contains(&cls) { return Some(cls.to_string()); }
        // a run along an axis is its own axis distance too
        let axis: Vec<&str> = hits.iter().copied().filter(|k| *k != "sgPntPntDist").collect();
        return match (&axis[..], &hits[..]) {
            ([one], _) | (_, [one]) => Some(one.to_string()),
            (_, []) => None,
            _ => Some(String::new()),
        };
    }
    if let [u, v] = ways[..] {
        if (u.0 * v.1 - u.1 * v.0).abs() > 1e-9 * u.0.hypot(u.1) * v.0.hypot(v.1) { return None; }
    }
    let ((x, y), (dx, dy)) = (ends.last().unwrap().0, *ways.last().unwrap());
    let q = points.first().map_or(ends[0].0, |id| p[id]);
    let m = ((q.0 - x) * dy - (q.1 - y) * dx).abs() / dx.hypot(dy);
    ((m - val).abs() < 1e-9).then(|| cls.to_string())
}

pub(super) fn names_point(d: &crate::features::Dim) -> bool {
    d.handles.iter().any(|h| h.cls == "sgPointHandle")
}

/// Under one numbering, (how many of the sketch's distances with or without points measure right,
/// how many unwritten ones measure wrong, how many different values are right).
pub(super) fn survey_operands(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, step: i64, pointed: bool, unwritten: &HashSet<&str>, raw: bool) -> (usize, usize, usize) {
    let (mut good, mut values, mut wrong) = (HashSet::new(), HashSet::new(), 0usize);
    for d in &sk.dims {
        if !DISTANCES.contains(&d.cls.as_str()) || !d.value.is_finite() || pointed != names_point(d) { continue; }
        let Some(got) = record_operands(sk, p, d, step, raw) else { continue };
        let kind = measured_class(sk, p, &d.cls, d.value, &got);
        if kind.as_deref().is_some_and(|k| !k.is_empty()) && d.value.abs() > 1e-9 {
            let mut hs: Vec<(String, u32)> = d.handles.iter().map(|h| (h.cls.clone(), h.id)).collect();
            hs.sort();
            hs.dedup();
            let v = (d.value * 1e9).round() as i64;
            good.insert((hs, v));
            values.insert(v);
        } else if kind.is_none() && unwritten.contains(d.name.as_str()) {
            wrong += 1;
        }
    }
    (good.len(), wrong, values.len())
}

/// Whether the sketch's point handles are positions in its list of point records rather than
/// point ids, by which its own distances measure right more often.
pub(super) fn points_by_position(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>) -> bool {
    let best = |raw| [0, 1, -1].into_iter().map(|step| survey_operands(sk, p, step, true, &HashSet::new(), raw))
        .map(|(good, _, values)| if values > 1 { good } else { 0 }).max().unwrap();
    let raw = best(true);
    raw >= 2 && raw > best(false)
}

/// Readings of unwritten dimensions by the position of the points in the sketch's own list of
/// point records, the numbering the curve records use for their end points. A line's handle is
/// its curve record's number, for the whole sketch the same step off the reader's. The class a
/// distance is stored under does not always say along what it is measured, so its value decides,
/// when it fits one way only. Read only where the sketch bears it out: two or more of its
/// dimensions measure exactly their value this way, and no unwritten one measures something else.
/// One value alone proves nothing, unless some measure wrong at every other step.
pub(super) fn record_position_dimensions(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, remaining: &[crate::features::Dim]) -> HashMap<String, (String, Operands)> {
    let names: HashSet<&str> = remaining.iter().map(|d| d.name.as_str()).collect();
    let mut out = HashMap::new();
    for pointed in [true, false] {
        // the step most dimensions agree on; the reader's own where they don't say
        let votes = [0i64, 1, -1].map(|step| (survey_operands(sk, p, step, pointed, &names, true), step));
        let ((good, wrong, values), step) = votes.into_iter()
            .max_by_key(|&((good, wrong, _), step)| (good, std::cmp::Reverse(wrong), std::cmp::Reverse(step.abs()), step)).unwrap();
        let alone = votes.iter().all(|&((_, w, _), s)| s == step || w > 0);
        if good < 2 || wrong > 0 || (values < 2 && !alone) { continue; }
        for d in remaining {
            if !DISTANCES.contains(&d.cls.as_str()) || !d.value.is_finite() || pointed != names_point(d) { continue; }
            let Some(got) = record_operands(sk, p, d, step, true) else { continue };
            let Some(kind) = measured_class(sk, p, &d.cls, d.value, &got) else { continue };
            if kind.is_empty() || matches!(got.0[..], [a, b] if a == b || are_arc_endpoints(sk, a, b)) { continue; }
            out.insert(d.name.clone(), (kind, got));
        }
    }
    out
}

/// Whether two lines not parallel, so with no distance, lie at exactly this angle (rad): the
/// dimension is an angle whatever class it is stored under.
pub(super) fn stored_as_distance(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, crv: &[(String, u16)], val: f64) -> bool {
    let mut ways = Vec::new();
    for c in crv {
        let Some(n) = sk.curve_of.get(c).filter(|_| c.0 == "line").and_then(|cid| cid.strip_prefix('l')?.parse::<usize>().ok()) else { return false };
        let Some(&(a, b)) = n.checked_sub(1).and_then(|n| sk.lines.get(n)) else { return false };
        let (Some(a), Some(b)) = (p.get(&a), p.get(&b)) else { return false };
        ways.push((b.0 - a.0, b.1 - a.1));
    }
    let [u, v] = ways[..] else { return false };
    if (u.0 * v.1 - u.1 * v.0).abs() <= 1e-9 * u.0.hypot(u.1) * v.0.hypot(v.1) || !(0.0 < val && val < std::f64::consts::PI) { return false; }
    let turn = v.1.atan2(v.0) - u.1.atan2(u.0);
    [turn, -turn].iter().any(|t| {
        let k = (t - val) / std::f64::consts::PI;
        ((k - k.round()) * std::f64::consts::PI).abs() < 1e-9
    })
}

// Diameter dimensions can reference the vertical origin axis, which has no
// curve record. Require independent dimensions to corroborate the same axis.
pub(super) fn vertical_origin_diameters(sk: &Sketch) -> HashMap<String, u32> {
    if !sk.origin_external || sk.srec_geom.is_empty() || !sk.lines.iter().any(|(a, b)| {
        match (sk.points.get(a), sk.points.get(b)) {
            (Some(a), Some(b)) => a.0.abs() < 1e-12 && b.0.abs() < 1e-12 && (a.1 - b.1).abs() > 1e-9,
            _ => false,
        }
    }) { return HashMap::new(); }
    let mut groups: HashMap<u32, Vec<(&crate::features::Dim, Option<u32>)>> = HashMap::new();
    for d in &sk.dims {
        if d.cls != "sgPntLineDist" || !sk.diameter_names.contains(&d.name) || d.handles.len() != 2 { continue; }
        let point = d.handles.iter().find(|h| h.cls == "sgPointHandle");
        let line = d.handles.iter().find(|h| h.cls == "sgLineHandle");
        let (Some(point), Some(line)) = (point, line) else { continue };
        if line.id == 0 || line.id > u16::MAX as u32 || sk.srec_geom.contains_key(&curve_key("line", line.id)) { continue; }
        let pid = sk.raw_point_ids.get(point.id as usize).copied().flatten();
        groups.entry(line.id).or_default().push((d, pid));
    }
    let mut out = HashMap::new();
    for group in groups.values().filter(|g| g.len() >= 2) {
        let mut radii = Vec::<f64>::new();
        let mut matches = Vec::new();
        for (d, pid) in group {
            let Some((pid, (x, _))) = pid.and_then(|pid| sk.points.get(&pid).map(|p| (pid, *p))) else { break };
            if !d.value.is_finite() || !x.is_finite() || d.value <= 0.0 || x.abs() < 1e-9 || (2.0 * x.abs() - d.value).abs() >= 1e-9 { break; }
            if !radii.iter().any(|r| (r - x.abs()).abs() < 1e-9) { radii.push(x.abs()); }
            matches.push((d.name.clone(), pid));
        }
        if matches.len() == group.len() && radii.len() >= 2 { out.extend(matches); }
    }
    out
}

/// A horizontal centreline through the origin that reads no curve, told by the diameters
/// measured from it: two or more, each twice the height of a horizontal line.
pub(super) fn horizontal_origin_axis(sk: &Sketch) -> Option<u32> {
    if !sk.origin_external { return None; }
    let horizontal = |h: u32| sk.relations.iter().any(|r| r.kind == 4 && r.groups.iter().any(|g| g.len() == 1 && g[0].cls == "line" && g[0].id == h));
    let height = |h: u32| -> Option<f64> {
        let id = sk.curve_of.get(&curve_key("line", h))?.strip_prefix('l')?.parse::<usize>().ok()?;
        let &(a, b) = sk.lines.get(id.checked_sub(1)?)?;
        let (a, b) = (sk.points.get(&a)?.1, sk.points.get(&b)?.1);
        ((a - b).abs() < 1e-9).then_some(a.abs())
    };
    let mut groups: HashMap<u32, Vec<f64>> = HashMap::new();
    for d in sk.dims.iter().filter(|d| d.cls == "sgLLDist" && sk.diameter_names.contains(&d.name) && d.handles.len() == 2) {
        if d.handles.iter().any(|h| h.cls != "sgLineHandle") { continue; }
        for (axis, line) in [(d.handles[0].id, d.handles[1].id), (d.handles[1].id, d.handles[0].id)] {
            // (no curve, or one drawn from its record along the origin)
            let on_origin = !sk.curve_of.contains_key(&curve_key("line", axis)) || height(axis).is_some_and(|y| y < 1e-9);
            if axis != 0 && on_origin && horizontal(axis) {
                if let Some(y) = height(line).filter(|y| *y > 1e-9 && (2.0 * y - d.value.abs()).abs() < 1e-9) {
                    let seen = groups.entry(axis).or_default();
                    if !seen.iter().any(|v| (v - y).abs() < 1e-9) { seen.push(y); }
                }
            }
        }
    }
    let mut found = groups.into_iter().filter(|(_, ys)| ys.len() >= 2).map(|(h, _)| h);
    found.next().filter(|_| found.next().is_none())
}
