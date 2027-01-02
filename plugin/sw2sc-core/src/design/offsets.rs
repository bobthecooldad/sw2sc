use super::*;

/// A drawn arc of half `val`'s radius from an end of one line to an end of the other.
pub(super) fn capped_round(sk: &Sketch, i: usize, j: usize, val: f64) -> bool {
    let ((a, b), (c, d)) = (sk.lines[i], sk.lines[j]);
    sk.arcs.iter().enumerate().any(|(n, &(s, e, m))| {
        !sk.construction_arcs.contains(&n)
            && (([a, b].contains(&s) && [c, d].contains(&e)) || ([c, d].contains(&s) && [a, b].contains(&e)))
            && (dist(sk.points[&s], sk.points[&m]) - val / 2.0).abs() < 1e-7
    })
}

/// Arcs at an end of each line, about one centre and `val` apart in radius.
pub(super) fn rounded_corner(sk: &Sketch, i: usize, j: usize, val: f64) -> bool {
    let at = |l: usize| {
        let (a, b) = sk.lines[l];
        sk.arcs.iter().enumerate()
            .filter(move |(n, arc)| !sk.construction_arcs.contains(n) && [arc.0, arc.1].iter().any(|e| *e == a || *e == b))
            .map(|(_, arc)| (sk.points[&arc.2], dist(sk.points[&arc.0], sk.points[&arc.2])))
    };
    at(i).any(|(c, r)| at(j).any(|(d, s)| dist(c, d) < 1e-7 && ((r - s).abs() - val).abs() < 1e-7))
}

/// A horizontal or vertical distance from a point to the far or near side of a circle: a
/// construction point is held at that side and the distance runs from it.
pub(super) fn circle_edge_distance(
    sk: &Sketch, d: &crate::features::Dim, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>,
    curves: &[Value], pts: &mut Vec<Value>, cons: &mut Vec<Value>,
) -> Option<Map<String, Value>> {
    let up = match d.cls.as_str() { "sgPntPntVertDist" => true, "sgPntPntHorDist" => false, _ => return None };
    let [a, b] = &d.handles[..] else { return None };
    let (point, arc) = if a.cls == "sgPointHandle" { (a, b) } else { (b, a) };
    if point.cls != "sgPointHandle" || arc.cls != "sgArcHandle" { return None; }
    let cid = sk.curve_of.get(&curve_key("arc", arc.id))?;
    let n = cid.get(1..)?.parse::<usize>().ok()?.checked_sub(1)?;
    let (centre, radius) = if cid.starts_with('c') {
        let &(c, r) = sk.circles.get(n)?;
        (c, r)
    } else {
        let &(s, _, c) = sk.arcs.get(n)?;
        (c, dist(*p.get(&s)?, *p.get(&c)?))
    };
    let curve = curves.iter().position(|c| c["id"] == cid.as_str())?;
    let &pid = sk.raw_point_ids.get(point.id as usize)?.as_ref()?;
    let (&q, &c) = (p.get(&pid)?, p.get(&centre)?);
    let along = |z: (f64, f64)| if up { z.1 } else { z.0 };
    let sides: Vec<f64> = [-1.0, 1.0].into_iter().filter(|s| ((along(q) - along(c) - s * radius).abs() - d.value).abs() < 1e-9).collect();
    let [side] = sides[..] else { return None };
    let (&qi, &ci) = (index.get(&pid)?, index.get(&centre)?);
    let edge = if up { (c.0, c.1 + side * radius) } else { (c.0 + side * radius, c.1) };
    let e = pts.len();
    pts.push(json!({"fixed": false, "id": format!("e_{}", d.name), "pos": [edge.0 * 1000.0, edge.1 * 1000.0]}));
    cons.push(json!({"type": "point_on_curve", "p": e, "c": curve, "id": format!("k{}", cons.len() + 1)}));
    cons.push(json!({"type": if up { "vertical_points" } else { "horizontal_points" }, "p": e, "q": ci, "id": format!("k{}", cons.len() + 1)}));
    let (from, to) = if along(q) >= along(edge) { (e, qi) } else { (qi, e) };
    Some(obj(json!({"type": if up { "distance_y" } else { "distance_x" }, "p": from, "q": to})))
}

/// A distance naming two arcs or circles about one spot, whose radii differ by it: the gap
/// between their rims.
pub(super) fn concentric_gap(sk: &Sketch, crv: &[(String, u16)], cindex: &HashMap<String, usize>, val: f64) -> Option<Map<String, Value>> {
    let mut rims = Vec::new();
    for curve in crv {
        let cid = sk.curve_of.get(curve)?;
        let n = cid.get(1..)?.parse::<usize>().ok()?.checked_sub(1)?;
        let (centre, radius) = if cid.starts_with('c') {
            *sk.circles.get(n)?
        } else {
            let &(s, _, c) = sk.arcs.get(n)?;
            (c, dist(*sk.points.get(&s)?, *sk.points.get(&c)?))
        };
        rims.push((*sk.points.get(&centre)?, radius, *cindex.get(cid)?));
    }
    let [(a, ra, i), (b, rb, j)] = rims[..] else { return None };
    if dist(a, b) > 1e-9 || val <= 1e-7 || ((ra - rb).abs() - val).abs() > 1e-8 { return None; }
    let (inner, outer) = if ra < rb { (i, j) } else { (j, i) };
    Some(obj(json!({"type": "circle_circle_distance", "a": inner, "b": outer, "circles": "nested"})))
}

/// A point-to-line distance that holds from the origin, where the point's number is read as a
/// point no curve uses, or as none, or as different points for two such distances: the origin,
/// which is not among the sketch's points.
pub(super) fn origin_distance(sk: &Sketch, d: &crate::features::Dim, index: &IndexMap<u32, usize>, curves: &[Value], con: &Option<Map<String, Value>>) -> Option<Map<String, Value>> {
    if d.cls != "sgPntLineDist" || d.handles.len() != 2 { return None; }
    let point = d.handles.iter().find(|h| h.cls == "sgPointHandle")?.id;
    // the line of a distance from this same point, where it is as far from the origin as stated
    let from_origin = |dim: &crate::features::Dim| -> Option<usize> {
        if dim.cls != "sgPntLineDist" || dim.handles.len() != 2 || !dim.handles.iter().any(|h| h.cls == "sgPointHandle" && h.id == point) { return None; }
        let line = dim.handles.iter().find(|h| h.cls == "sgLineHandle")?;
        let cid = sk.curve_of.get(&curve_key("line", line.id))?;
        let &(a, b) = sk.lines.get(cid.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)?)?;
        let (a, b) = (*sk.points.get(&a)?, *sk.points.get(&b)?);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = dx.hypot(dy);
        (length > 0.0 && ((a.0 * dy - a.1 * dx).abs() / length - dim.value).abs() < 1e-9)
            .then(|| curves.iter().position(|c| c["id"] == cid.as_str())).flatten()
    };
    let line = from_origin(d)?;
    // two distances from one point that both hold from the origin name it even where no record does
    let shared = sk.dims.iter().filter(|x| from_origin(x).is_some()).count() > 1;
    if let Some(c) = con {
        if c["type"] != "point_line_distance" { return None; }
        let used = c["p"].as_u64()? as usize;
        let drawn = curves.iter().any(|c| c["construction"] != true && ["a", "b", "c"].iter().any(|k| c[*k].as_u64() == Some(used as u64)));
        let orphan = !curves.iter().any(|c| ["a", "b", "c"].iter().any(|k| c[*k].as_u64() == Some(used as u64)));
        // moving a point no curve uses shapes nothing, so such a reading gives way to the origin
        if index.get(&0) == Some(&used) || !(shared || orphan || (sk.origin_external && !drawn)) { return None; }
    } else if !(sk.origin_external || shared) {
        return None;
    }
    Some(obj(json!({"type": "point_line_distance", "p": 0, "l": line})))
}

/// An offset naming no curves, between two circles: the gap between the only two concentric
/// circles whose radii differ by it, where no more than one of them has a size of its own.
pub(super) fn ring_offset(sk: &Sketch, cindex: &HashMap<String, usize>, val: f64, cons: &[Value]) -> Option<Map<String, Value>> {
    let p = &sk.points;
    let drawn: Vec<usize> = (0..sk.circles.len()).filter(|n| !sk.construction_circles.contains(n)).collect();
    let mut pairs = drawn.iter().flat_map(|&i| drawn.iter().map(move |&j| (i, j))).filter(|&(i, j)| {
        let (a, b) = (sk.circles[i], sk.circles[j]);
        let (x, y) = (p[&a.0], p[&b.0]);
        (x.0 - y.0).hypot(x.1 - y.1) < 1e-9 && val > 1e-7 && (a.1 - b.1 - val).abs() < 1e-8
    });
    let (outer, inner) = pairs.next()?;
    let at = |n: usize| cindex.get(&format!("c{}", n + 1)).copied();
    let (a, b) = (at(inner)?, at(outer)?);
    let sized = |c: usize| cons.iter().any(|k| ["diameter", "radius"].contains(&k["type"].as_str().unwrap_or("")) && k["c"] == json!(c));
    (pairs.next().is_none() && !(sized(a) && sized(b)))
        .then(|| obj(json!({"type": "circle_circle_distance", "a": a, "b": b, "circles": "nested"})))
}

/// Relations number a sketch's lines as its line records do. Where most numbered lines agree with
/// their records, and every level and upright relation holds by the records, the records say
/// which line the other numbers mean.
pub(super) fn number_lines_by_record(sk: &mut Sketch) {
    let same = |a: (u32, u32), b: (u32, u32)| a == b || a == (b.1, b.0);
    let line_of = |h: u32| {
        let &(a, b, ..) = sk.record_lines.get(h as usize)?.as_ref()?;
        sk.lines.iter().position(|&l| same(l, (a, b)))
    };
    let (mut agree, mut differ) = (0, 0);
    for ((kind, h), token) in &sk.curve_of {
        if kind != "line" || !token.starts_with('l') { continue; }
        if let Some(n) = line_of(*h as u32) {
            if *token == format!("l{}", n + 1) { agree += 1 } else { differ += 1 }
        }
    }
    if agree < 3 || differ == 0 || agree < 3 * differ { return; }
    let holds = sk.relations.iter().filter(|r| matches!(r.kind, 4 | 5)).flat_map(|r| r.groups.iter().map(move |g| (r.kind, g)))
        .all(|(kind, g)| g.iter().filter(|h| h.cls == "line").all(|h| line_of(h.id).is_none_or(|n| {
            let (a, b) = (sk.points[&sk.lines[n].0], sk.points[&sk.lines[n].1]);
            if kind == 4 { (a.1 - b.1).abs() < 1e-8 } else { (a.0 - b.0).abs() < 1e-8 }
        })));
    if !holds { return; }
    let named: Vec<(u16, usize)> = sk.relations.iter().flat_map(|r| r.groups.iter().flatten())
        .filter(|h| h.cls == "line").filter_map(|h| Some((h.id as u16, line_of(h.id)?))).collect();
    for (h, n) in named {
        sk.curve_of.insert(("line".into(), h), format!("l{}", n + 1));
    }
}

/// Lines facing each other at the offset's distance whose ends step in or out by it too: an
/// outline offset with mitred corners, one side of which may be construction. At least three such
/// sides, no line in two of them; otherwise nothing.
pub(super) fn mitred_pairs(sk: &Sketch, val: f64) -> Vec<(usize, usize)> {
    const T: f64 = 1e-7;
    let p = &sk.points;
    let mut pairs = Vec::new();
    let mut used = HashSet::new();
    for i in 0..sk.lines.len() {
        let (a, b) = (p[&sk.lines[i].0], p[&sk.lines[i].1]);
        let l = (b.0 - a.0).hypot(b.1 - a.1);
        if l <= T { continue; }
        let u = ((b.0 - a.0) / l, (b.1 - a.1) / l);
        let along = |z: (f64, f64)| (z.0 - a.0) * u.0 + (z.1 - a.1) * u.1;
        let across = |z: (f64, f64)| (z.1 - a.1) * u.0 - (z.0 - a.0) * u.1;
        for j in i + 1..sk.lines.len() {
            let (c, d) = (p[&sk.lines[j].0], p[&sk.lines[j].1]);
            if (across(c).abs() - val).abs() > T || (across(d) - across(c)).abs() > T { continue; }
            let (s, e) = (along(c).min(along(d)), along(c).max(along(d)));
            if (s.abs() - val).abs() > T || ((e - l).abs() - val).abs() > T || (s > 0.0) == (e > l) { continue; }
            if !used.insert(i) || !used.insert(j) { return vec![]; }
            pairs.push((i, j));
        }
    }
    if pairs.len() < 3 { return vec![]; }
    pairs
}

/// An offset of nothing: lines lying on what they were taken from. Each line the offset relations
/// name keeps both ends at the dimension's distance from where they are.
pub(super) fn zero_offset(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, pname: &str, pts: &mut Vec<Value>, cons: &mut Vec<Value>,
) -> bool {
    let lines: Vec<(usize, usize)> = sk.relations.iter().filter(|r| r.kind == 16).flat_map(|r| &r.groups).filter_map(|g| {
        let [_, to] = &g[..] else { return None };
        let cid = sk.curve_of.get(&curve_key("line", to.id))?;
        let n = cid.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)?;
        Some((n, *cindex.get(cid)?))
    }).collect();
    let mut any = false;
    // an arc taken from the body's edge, with no line: nothing can be moved by it, so it is a
    // reference dimension from the arc's ends
    if lines.is_empty() {
        if let [(a, b, _)] = sk.arcs[..] {
            for (end, pid) in [a, b].into_iter().enumerate() {
                let Some(&i) = index.get(&pid) else { continue };
                let at = pts[i]["pos"].clone();
                pts.push(json!({"fixed": true, "id": format!("{pname}_arc_{end}"), "pos": at}));
                cons.push(json!({"type": "distance", "p": i, "q": pts.len() - 1, "param": pname, "value": 0.0, "driven": true,
                                 "id": format!("k{}", cons.len() + 1)}));
                any = true;
            }
        }
    }
    for (n, line) in lines {
        let (a, b) = sk.lines[n];
        for (end, pid) in [a, b].into_iter().enumerate() {
            let Some(at) = index.get(&pid).map(|&i| pts[i]["pos"].clone()) else { continue };
            pts.push(json!({"fixed": true, "id": format!("{pname}_{n}_{end}"), "pos": at}));
            cons.push(json!({"type": "point_line_distance", "p": pts.len() - 1, "l": line, "param": pname, "value": 0.0,
                             "id": format!("k{}", cons.len() + 1)}));
            any = true;
        }
    }
    any
}

/// An offset (`sgSkOffsetDim`) as SolidCraft constraints: parallel + point-line distance for
/// lines, concentric for arcs, tangent where an offset arc meets an offset line. Nothing if any
/// offset curve has no partner.
pub(super) fn offset_constraints(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, val: f64, pname: &str, done: &mut HashSet<String>,
) -> (Vec<Map<String, Value>>, Vec<String>, Vec<String>) {
    if !val.is_finite() || val <= 1e-7 {
        return (vec![], vec![], vec![]);
    }
    let p = &sk.points;
    let mut named: HashSet<Option<String>> = HashSet::new();
    for r in &sk.relations {
        for grp in &r.groups {
            for h in grp {
                if h.cls != "point" {
                    named.insert(sk.curve_of.get(&curve_key(&h.cls, h.id)).cloned());
                }
            }
        }
    }
    for d in &sk.dims {
        for h in &d.handles {
            if h.cls == "sgLineHandle" || h.cls == "sgArcHandle" {
                named.insert(sk.curve_of.get(&curve_key(if h.cls == "sgLineHandle" { "line" } else { "arc" }, h.id)).cloned());
            }
        }
    }
    let lines: IndexMap<String, (u32, u32)> =
        sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).map(|(n, l)| (format!("l{}", n + 1), *l)).collect();
    let mut arcs: IndexMap<String, ((f64, f64), f64)> =
        sk.arcs.iter().enumerate().map(|(n, a)| (format!("a{}", n + 1), (p[&a.2], dist(p[&a.0], p[&a.2])))).collect();
    for (n, (c, r)) in sk.circles.iter().enumerate() {
        arcs.insert(format!("c{}", n + 1), (p[c], *r));
    }
    let all: Vec<String> = lines.keys().chain(arcs.keys()).cloned().collect();
    let unnamed: BTreeSet<String> =
        all.iter().filter(|k| !named.contains(&Some((*k).clone())) && !done.contains(*k) && cindex.contains_key(*k)).cloned().collect();
    if unnamed.is_empty() {
        return (vec![], vec![], vec![]);
    }
    // the whole loop an unnamed curve is on is the offset
    let mut free: Vec<String> = Vec::new();
    for (ids, _poly) in loops(sk) {
        if ids.iter().any(|i| unnamed.contains(i)) {
            free.extend(ids.iter().filter(|k| !done.contains(*k) && cindex.contains_key(*k)).cloned());
        }
    }
    for k in &unnamed {
        if !free.contains(k) {
            free.push(k.clone());
        }
    }
    let named: HashSet<String> = all.iter().filter(|k| !free.contains(k)).cloned().collect();
    const T: f64 = 1e-7;
    let dist_pl = |q: (f64, f64), ln: (u32, u32)| -> f64 {
        let ((ax, ay), (bx, by)) = (p[&ln.0], p[&ln.1]);
        let l = (bx - ax).hypot(by - ay);
        if l != 0.0 { ((q.0 - ax) * (by - ay) - (q.1 - ay) * (bx - ax)).abs() / l } else { -1.0 }
    };
    let mut out: Vec<Map<String, Value>> = Vec::new();
    let mut sources: Vec<String> = Vec::new();
    for k in &free {
        if let Some(&(a, b)) = lines.get(k) {
            let u = (p[&b].0 - p[&a].0, p[&b].1 - p[&a].1);
            let lu = u.0.hypot(u.1);
            let matches = lines
                .iter()
                .filter(|(k2, &(c, d))| {
                    let v = (p[&d].0 - p[&c].0, p[&d].1 - p[&c].1);
                    let lv = v.0.hypot(v.1);
                    named.contains(*k2) && lu > T && lv > T && (u.0*v.1-u.1*v.0).abs() <= 1e-9*lu*lv
                        && (dist_pl(p[&a], (c, d)) - val).abs() < T && (dist_pl(p[&b], (c, d)) - val).abs() < T
                }).map(|(k2, _)| k2.clone()).collect::<Vec<_>>();
            if matches.len() != 1 { return (vec![], vec![], vec![]); }
            let partner = matches[0].clone();
            out.push(obj(json!({"type": "parallel", "a": cindex[k], "b": cindex[&partner]})));
            out.push(obj(json!({"type": "point_line_distance", "p": index[&a], "l": cindex[&partner], "param": pname, "value": round(val * 1000.0, 9)})));
            sources.push(partner);
        } else {
            let (c, r) = arcs[k];
            let matches = arcs
                .iter()
                .filter(|(k2, (c2, r2))| named.contains(*k2) && dist(c, *c2) < T && ((r - r2).abs() - val).abs() < T)
                .map(|(k2, _)| k2.clone()).collect::<Vec<_>>();
            if matches.len() != 1 { return (vec![], vec![], vec![]); }
            let partner = matches[0].clone();
            out.push(obj(json!({"type": "concentric", "a": cindex[k], "b": cindex[&partner]})));
            // between two circles the gap is the offset's own value (between lines it is the
            // point-line distance above; concentric alone holds no value)
            if k.starts_with('c') && partner.starts_with('c') && !out.iter().any(|o| o.contains_key("param")) {
                let (inner, outer) = if r < arcs[&partner].1 { (k, &partner) } else { (&partner, k) };
                out.push(obj(json!({"type": "circle_circle_distance", "a": cindex[inner], "b": cindex[outer], "circles": "nested",
                    "param": pname, "value": round(val * 1000.0, 9)})));
            }
            sources.push(partner);
            if let Some(n) = k.strip_prefix('a') {
                let n: usize = n.parse::<usize>().unwrap() - 1;
                let (s0, e0, ctr) = sk.arcs[n];
                for (kl, &(la, lb)) in &lines {
                    if !free.contains(kl) {
                        continue;
                    }
                    for end in [s0, e0] {
                        if (end == la || end == lb) && (dist_pl(p[&ctr], (la, lb)) - r).abs() < T {
                            out.push(obj(json!({"type": "tangent", "a": cindex[k], "b": cindex[kl]})));
                        }
                    }
                }
            }
        }
    }
    done.extend(free.iter().cloned());
    (out, free, sources)
}

/// The line through a point, lying across the way an offset's entry points.
pub(super) fn line_across(sk: &Sketch, q: (f64, f64), entry: &[(f64, f64); 2]) -> Option<usize> {
    const T: f64 = 1e-6;
    let p = &sk.points;
    let across = (entry[1].0 - entry[0].0, entry[1].1 - entry[0].1);
    let size = across.0.hypot(across.1);
    (0..sk.lines.len()).filter(|i| !sk.construction.contains(i)).find(|&i| {
        let (a, b) = (p[&sk.lines[i].0], p[&sk.lines[i].1]);
        let (u, l) = ((b.0 - a.0, b.1 - a.1), (b.0 - a.0).hypot(b.1 - a.1));
        l > T && ((q.0 - a.0) * u.1 - (q.1 - a.1) * u.0).abs() / l < T && (u.0 * across.0 + u.1 * across.1).abs() / l / size < T
            && ((q.0 - a.0) * u.0 + (q.1 - a.1) * u.1) / l > -T && ((q.0 - b.0) * u.0 + (q.1 - b.1) * u.1) / l < T
    })
}

/// An offset of edges the sketch does not keep (the face's own): the outline it made is as wide as
/// those edges are, less (or more) the offset on each side. So the line its entry names is held at
/// that width from the outline's opposite side, which pins neither. For an upright or level line.
/// Returns the constraint and the parameter it needs.
pub(super) fn outside_offset(sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, d: &crate::features::Dim,
                  pname: &str) -> (Vec<Map<String, Value>>, Vec<Value>) {
    const T: f64 = 1e-6;
    let empty = || (vec![], vec![]);
    let Some(entry) = sk.offset_entries.iter().find(|x| x.0 == 0 && (x.1.abs() - d.value).abs() < 1e-9) else { return empty() };
    if !d.handles.is_empty() || line_across(sk, entry.2[1], &entry.2).is_some() {
        return empty();
    }
    let Some(seed) = line_across(sk, entry.2[0], &entry.2) else { return empty() };
    let [from, to] = entry.2;
    // the way from the edges to the outline, and how far the outline's other side lies against it
    let toward = (from.0 - to.0, from.1 - to.1);
    let size = toward.0.hypot(toward.1);
    let across = |z: (f64, f64)| ((z.0 - from.0) * toward.0 + (z.1 - from.1) * toward.1) / size;
    let p = &sk.points;
    let key = format!("l{}", seed + 1);
    let Some((ring, _)) = loops(sk).into_iter().find(|(ids, _)| ids.contains(&key)) else { return empty() };
    let far = ring.iter().filter_map(|id| id.strip_prefix('l')?.parse::<usize>().ok())
        .filter_map(|n| {
            let (a, b) = (across(p[&sk.lines[n - 1].0]), across(p[&sk.lines[n - 1].1]));
            ((a - b).abs() < T && a > T).then_some((n - 1, a))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1));
    let Some((other, wide)) = far else { return empty() };
    let (Some(&a), Some(&pt)) = (cindex.get(&key), index.get(&sk.lines[other].0))
        else { return empty() };
    let name = format!("{pname}_across");
    let (mm, offset) = (wide * 1000.0, d.value * 1000.0);
    // edges outside the outline: it narrows as the offset grows
    let expr = format!("{} - 2 * {pname}", repr(round(mm + 2.0 * offset, 9)));
    (vec![obj(json!({"type": "point_line_distance", "p": pt, "l": a, "param": name, "value": round(mm, 9)}))],
     vec![json!({"name": name, "expr": expr, "model": false, "unit": "mm"})])
}

/// An offset the file places itself (`Sketch::offset_entries`): the line through its second point
/// held parallel to the one through its first, at the dimension's distance. The entries follow the
/// order of the offset dimensions of their distance; where there is one dimension more, the first
/// one's offset has no entry.
pub(super) fn recorded_offset(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, d: &crate::features::Dim, pname: &str,
) -> (Vec<Map<String, Value>>, Vec<String>, Vec<String>) {
    let empty = || (vec![], vec![], vec![]);
    if !d.handles.is_empty() {
        return empty();
    }
    let entries: Vec<_> = sk.offset_entries.iter().filter(|x| x.0 > 0 && (x.1.abs() - d.value).abs() < 1e-9).collect();
    let dims: Vec<&str> = sk.dims.iter()
        .filter(|x| x.cls == "sgSkOffsetDim" && x.handles.is_empty() && (x.value - d.value).abs() < 1e-9)
        .map(|x| x.name.as_str()).collect();
    let skip = match dims.len().checked_sub(entries.len()) {
        Some(n @ (0 | 1)) if !entries.is_empty() => n,
        _ => return empty(),
    };
    let Some(entry) = dims.iter().position(|n| *n == d.name).and_then(|k| k.checked_sub(skip)).map(|k| entries[k]) else { return empty() };
    let [from, to] = entry.2;
    let (Some(source), Some(line)) = (line_across(sk, from, &entry.2), line_across(sk, to, &entry.2)) else { return empty() };
    let (key, of) = (format!("l{}", line + 1), format!("l{}", source + 1));
    let (Some(&a), Some(&b), Some(&pt)) = (cindex.get(&key), cindex.get(&of), index.get(&sk.lines[line].0)) else { return empty() };
    let out = vec![
        obj(json!({"type": "parallel", "a": a, "b": b})),
        obj(json!({"type": "point_line_distance", "p": pt, "l": b, "param": pname, "value": round(d.value * 1000.0, 9)})),
    ];
    (out, vec![key], vec![of])
}

/// An offset to both sides keeps one dimension for each side, equal, naming nothing: lines with a
/// twin of their own length at that distance on each side. The file does not say which dimension
/// is which side; the first takes the side towards +x (or +y).
pub(super) fn two_sided_offset(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, d: &crate::features::Dim, pname: &str,
) -> (Vec<Map<String, Value>>, Vec<String>, Vec<String>) {
    const T: f64 = 1e-7;
    let empty = || (vec![], vec![], vec![]);
    // (a sketch may hold several such offsets, told apart by their distance)
    let offsets: Vec<&crate::features::Dim> = sk.dims.iter()
        .filter(|x| x.cls == "sgSkOffsetDim" && (x.value - d.value).abs() <= T).collect();
    let [first, second] = offsets[..] else { return empty() };
    if !first.handles.is_empty() || !second.handles.is_empty() || first.value <= T {
        return empty();
    }
    let p = &sk.points;
    // each line's way (towards +x, or +y), its place across it and its stretch along it
    let placed: Vec<Option<((f64, f64), f64, f64, f64)>> = sk.lines.iter().map(|&(a, b)| {
        let (a, b) = (p[&a], p[&b]);
        let l = (b.0 - a.0).hypot(b.1 - a.1);
        if l <= T { return None; }
        let mut u = ((b.0 - a.0) / l, (b.1 - a.1) / l);
        if u.1 < -T || (u.1.abs() <= T && u.0 < 0.0) { u = (-u.0, -u.1); }
        let along = |z: (f64, f64)| z.0 * u.0 + z.1 * u.1;
        // across: positive towards +x for an upright line, towards +y for a level one
        let mut n = (-u.1, u.0);
        if n.0 < -T || (n.0.abs() <= T && n.1 < 0.0) { n = (-n.0, -n.1); }
        Some((u, a.0 * n.0 + a.1 * n.1, along(a).min(along(b)), along(a).max(along(b))))
    }).collect();
    let twin = |base: usize, side: f64| -> Option<usize> {
        let (u, c, s, e) = placed[base]?;
        let at = |guide: bool| {
            let mut found = (0..placed.len()).filter(|&j| sk.construction.contains(&j) == guide && placed[j].is_some_and(|(v, c2, s2, e2)| {
                (u.0 * v.1 - u.1 * v.0).abs() <= T && (c2 - c - side).abs() <= T && (s2 - s).abs() <= T && (e2 - e).abs() <= T
            }));
            (found.next(), found.next())
        };
        // a slot's sides may themselves be guides, its outline drawn along parts of them
        match at(false) {
            (None, _) => match at(true) { (found, None) => found, _ => None },
            (found, None) => found,
            _ => None,
        }
    };
    let mut triples: Vec<(usize, usize, usize)> = Vec::new();
    for base in 0..sk.lines.len() {
        let (Some(plus), Some(minus)) = (twin(base, first.value), twin(base, -first.value)) else { continue };
        if triples.iter().all(|x| x.1 != plus && x.2 != minus) {
            triples.push((base, plus, minus));
        }
    }
    // (one line with a side on each hand is an offset only where it is a centre line)
    if triples.is_empty() || (triples.len() < 2 && !sk.construction.contains(&triples[0].0)) {
        return empty();
    }
    let (mut out, mut lp, mut sources) = empty();
    for (base, plus, minus) in triples {
        let line = if d.name == first.name { plus } else { minus };
        let (key, from) = (format!("l{}", line + 1), format!("l{}", base + 1));
        let (Some(&a), Some(&b), Some(&pt)) = (cindex.get(&key), cindex.get(&from), index.get(&sk.lines[line].0)) else { return empty() };
        out.push(obj(json!({"type": "parallel", "a": a, "b": b})));
        out.push(obj(json!({"type": "point_line_distance", "p": pt, "l": b, "param": pname, "value": round(first.value * 1000.0, 9)})));
        // and its ends stay level with the line's own
        let Some((u, ..)) = placed[line] else { return empty() };
        let level = match (u.0.abs() <= T, u.1.abs() <= T) {
            (true, _) => Some("horizontal_points"),
            (_, true) => Some("vertical_points"),
            _ => None,
        };
        let along = |id: u32| p[&id].0 * u.0 + p[&id].1 * u.1;
        for end in level.iter().flat_map(|_| [sk.lines[line].0, sk.lines[line].1]) {
            let mate = [sk.lines[base].0, sk.lines[base].1].into_iter().find(|m| (along(*m) - along(end)).abs() <= T);
            if let (Some(&x), Some(&y)) = (mate.and_then(|m| index.get(&m)), index.get(&end)) {
                out.push(obj(json!({"type": level, "p": x, "q": y})));
            }
        }
        lp.push(key);
        sources.push(from);
    }
    (out, lp, sources)
}

/// A dimensioned open path offset with two straight end caps.
/// Require a unique geometric correspondence and a dimensioned source path.
pub(super) fn capped_offset_constraints(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, val: f64,
    pname: &str, done: &mut HashSet<String>,
) -> (Vec<Map<String, Value>>, Vec<String>, Vec<String>) {
    const T: f64 = 1e-7;
    let empty = || (vec![], vec![], vec![]);
    if !val.is_finite() || val <= T || !done.is_empty() || !sk.circles.is_empty() || !sk.splines.is_empty()
        || sk.dims.iter().filter(|d| d.cls == "sgSkOffsetDim").count() != 1 {
        return empty();
    }
    let p = &sk.points;
    let lines: BTreeMap<String, (u32, u32)> = sk.lines.iter().enumerate()
        .filter(|(i, _)| !sk.construction.contains(i)).map(|(i, l)| (format!("l{}", i + 1), *l)).collect();
    let arcs: BTreeMap<String, (u32, u32, u32)> = sk.arcs.iter().enumerate()
        .filter(|(i, _)| !sk.construction_arcs.contains(i)).map(|(i, a)| (format!("a{}", i + 1), *a)).collect();
    let keys: BTreeSet<String> = lines.keys().chain(arcs.keys()).cloned().collect();
    if !(4..=64).contains(&keys.len()) || keys.iter().any(|k| !cindex.contains_key(k)) {
        return empty();
    }
    let rings = loops(sk);
    if rings.len() != 1 || rings[0].0.len() != keys.len()
        || rings[0].0.iter().cloned().collect::<BTreeSet<_>>() != keys {
        return empty();
    }
    let line_match = |l1: (u32, u32), l2: (u32, u32)| {
        let (a, b, c, d) = (p[&l1.0], p[&l1.1], p[&l2.0], p[&l2.1]);
        let (u, v) = ((b.0-a.0, b.1-a.1), (d.0-c.0, d.1-c.1));
        let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
        if lu.min(lv) <= T || (u.0*v.1-u.1*v.0).abs() > T*lu*lv {
            return false;
        }
        if [c, d].iter().any(|z| (((z.0-a.0)*u.1-(z.1-a.1)*u.0).abs()/lu-val).abs() > T) {
            return false;
        }
        let ts = [c, d].map(|z| ((z.0-a.0)*u.0+(z.1-a.1)*u.1)/lu);
        lu.min(ts[0].max(ts[1])) - 0.0_f64.max(ts[0].min(ts[1])) > T
    };
    let mut matches: BTreeMap<String, Vec<String>> = keys.iter().map(|k| (k.clone(), vec![])).collect();
    for (k, &ln) in &lines {
        for (k2, &ln2) in &lines {
            if k < k2 && line_match(ln, ln2) && line_match(ln2, ln) {
                matches.get_mut(k).unwrap().push(k2.clone());
                matches.get_mut(k2).unwrap().push(k.clone());
            }
        }
    }
    for (k, &(a, _, c)) in &arcs {
        for (k2, &(a2, _, c2)) in &arcs {
            if k < k2 && dist(p[&c], p[&c2]) < T
                && ((dist(p[&a], p[&c])-dist(p[&a2], p[&c2])).abs()-val).abs() < T {
                matches.get_mut(k).unwrap().push(k2.clone());
                matches.get_mut(k2).unwrap().push(k.clone());
            }
        }
    }
    if matches.values().any(|v| v.len() > 1) { return empty(); }
    let caps: BTreeSet<_> = matches.iter().filter(|(_, v)| v.is_empty()).map(|(k, _)| k.clone()).collect();
    if caps.len() != 2 || caps.iter().any(|k| !lines.contains_key(k)
        || (dist(p[&lines[k].0], p[&lines[k].1])-val).abs() > T) {
        return empty();
    }
    let point_key = |id: u32| {
        let (x, y) = p[&id];
        ((x*1e9).round() as i64, (y*1e9).round() as i64)
    };
    let ends: BTreeMap<_, _> = keys.iter().map(|k| {
        let (a, b) = if let Some(&(a, b)) = lines.get(k) { (a, b) } else { (arcs[k].0, arcs[k].1) };
        (k.clone(), [point_key(a), point_key(b)])
    }).collect();
    let adjacent = |a: &str, b: &str| ends[a].iter().any(|p| ends[b].contains(p));
    let mut pending: BTreeSet<_> = keys.difference(&caps).cloned().collect();
    let mut components: Vec<BTreeSet<String>> = Vec::new();
    while let Some(first) = pending.first().cloned() {
        let mut todo = vec![first];
        let mut comp = BTreeSet::new();
        while let Some(k) = todo.pop() {
            if !comp.insert(k.clone()) { continue; }
            todo.extend(pending.iter().filter(|n| !comp.contains(*n) && adjacent(&k, n)).cloned());
        }
        pending = pending.difference(&comp).cloned().collect();
        components.push(comp);
    }
    if components.len() != 2 || components[0].len() != components[1].len()
        || components[0].iter().any(|k| !components[1].contains(&matches[k][0])) {
        return empty();
    }
    if caps.iter().any(|cap| components.iter().any(|comp| !comp.iter().any(|k| adjacent(cap, k)))) {
        return empty();
    }
    for k in &components[0] {
        for k2 in components[0].iter().filter(|k2| *k2 != k) {
            if adjacent(k, k2) != adjacent(&matches[k][0], &matches[k2][0]) { return empty(); }
        }
    }
    let mut dim_curves = HashSet::new();
    for d in &sk.dims {
        if d.cls == "sgSkOffsetDim" { continue; }
        for h in &d.handles {
            if h.cls == "sgLineHandle" || h.cls == "sgArcHandle" {
                let kind = if h.cls == "sgLineHandle" { "line" } else { "arc" };
                if let Some(k) = sk.curve_of.get(&curve_key(kind, h.id)) { dim_curves.insert(k.clone()); }
            }
        }
    }
    let scores = components.iter().map(|c| c.iter().filter(|k| dim_curves.contains(*k)).count()).collect::<Vec<_>>();
    if scores[0].min(scores[1]) != 0 || scores[0].max(scores[1]) == 0 || caps.iter().any(|k| dim_curves.contains(k)) {
        return empty();
    }
    let target = &components[if scores[0] > scores[1] { 1 } else { 0 }];
    let mut out: Vec<Map<String, Value>> = Vec::new();
    let mut sources = Vec::new();
    let mut tangent_arcs = HashSet::new();
    for k in target {
        let partner = &matches[k][0];
        sources.push(partner.clone());
        if let Some(&(a, _)) = lines.get(k) {
            out.push(obj(json!({"type": "parallel", "a": cindex[k], "b": cindex[partner]})));
            out.push(obj(json!({"type": "point_line_distance", "p": index[&a], "l": cindex[partner], "param": pname, "value": round(val*1000.0, 9)})));
        } else {
            out.push(obj(json!({"type": "concentric", "a": cindex[k], "b": cindex[partner]})));
            let (a, _, ctr) = arcs[k];
            let radius = dist(p[&a], p[&ctr]);
            for k2 in target.iter().filter(|k2| lines.contains_key(*k2)) {
                if adjacent(k, k2) {
                    let (a2, b2) = lines[k2];
                    let (u, v) = (p[&a2], p[&b2]);
                    let length = dist(u, v);
                    let distance = if length > 0.0 { ((p[&ctr].0-u.0)*(v.1-u.1)-(p[&ctr].1-u.1)*(v.0-u.0)).abs()/length } else { -1.0 };
                    if (distance-radius).abs() < T {
                        out.push(obj(json!({"type": "tangent", "a": cindex[k], "b": cindex[k2]})));
                        tangent_arcs.insert(k.clone());
                    }
                }
            }
        }
    }
    // Each arc needs a tangent offset line to carry the offset distance.
    if !target.iter().any(|k| lines.contains_key(k))
        || target.iter().any(|k| arcs.contains_key(k) && !tangent_arcs.contains(k)) {
        return empty();
    }
    done.extend(target.iter().cloned());
    (out, target.iter().cloned().collect(), sources)
}
