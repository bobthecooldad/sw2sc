use super::*;

/// Write recorded sweep path curves, including a sole full circle.
/// The plane square to a sweep's path where it starts (an end no other curve shares, else the
/// first curve's start): origin (mm) and axes.
pub(super) fn path_start_frame(sk: &Sketch) -> Option<([f64; 3], [f64; 3], [f64; 3])> {
    // (each curve's two ends, with the direction it leaves that end in, in the sketch plane)
    let mut ends: Vec<((f64, f64), (f64, f64))> = Vec::new();
    for id in sweep_path_curves(sk) {
        let n = id.get(1..)?.parse::<usize>().ok()?.checked_sub(1)?;
        if id.starts_with('l') {
            let (a, c) = *sk.lines.get(n)?;
            let (p, q) = (*sk.points.get(&a)?, *sk.points.get(&c)?);
            ends.push((p, (q.0 - p.0, q.1 - p.1)));
            ends.push((q, (p.0 - q.0, p.1 - q.1)));
        } else if id.starts_with('a') {
            let (a, c, ctr) = *sk.arcs.get(n)?;
            let o = *sk.points.get(&ctr)?;
            for k in [a, c] {
                let p = *sk.points.get(&k)?;
                ends.push((p, (o.1 - p.1, p.0 - o.0)));
            }
        }
    }
    let shared = |p: (f64, f64)| ends.iter().filter(|e| (e.0 .0 - p.0).hypot(e.0 .1 - p.1) < 1e-7).count() > 1;
    let &(p, d) = ends.iter().find(|e| !shared(e.0)).or_else(|| ends.first())?;
    let ([x, y, normal], o) = sk.plane()?;
    let len = d.0.hypot(d.1);
    if len < 1e-12 {
        return None;
    }
    let along = [0, 1, 2].map(|k| (d.0 * x[k] + d.1 * y[k]) / len);
    let across = [along[1] * normal[2] - along[2] * normal[1], along[2] * normal[0] - along[0] * normal[2], along[0] * normal[1] - along[1] * normal[0]];
    let origin = [0, 1, 2].map(|k| round(1000.0 * (o[k] + p.0 * x[k] + p.1 * y[k]), 9));
    Some((origin, across, normal))
}

/// Whether a loft through three or more sections has guide curves that each run straight from
/// one section to the next: its walls are then ruled, one piece between each two sections.
pub(crate) fn ruled_loft(f: &Feature, sk_of: &HashMap<String, Sketch>) -> bool {
    f.sections.len() > 2 && !f.guides.is_empty() && f.guides.iter().all(|s| {
        sk_of.get(s).is_some_and(|sk| {
            let chains = guide_curves(sk);
            !sk.spatial_lines.is_empty() && !chains.is_empty() && chains.iter().all(|c| c.len() == f.sections.len() - 1)
        })
    })
}

/// The guide curves drawn in a sketch, each one's curves in order: a 3D sketch's lines end to
/// end (several guides are usually drawn in one), a 2D sketch's curves as one guide.
pub(super) fn guide_curves(sk: &Sketch) -> Vec<Vec<String>> {
    if sk.spatial_lines.is_empty() {
        let curves = sweep_path_curves(sk);
        return if curves.is_empty() { vec![] } else { vec![curves] };
    }
    let same = |a: &[f64; 3], b: &[f64; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-7);
    let lines = &sk.spatial_lines;
    let ends_at = |p: &[f64; 3]| lines.iter().filter(|l| same(&l.1, p) || same(&l.2, p)).count();
    let mut left: Vec<usize> = (0..lines.len()).collect();
    let mut out = Vec::new();
    // each chain from a free end (a closed one, which is no guide, is left out)
    while let Some(at) = left.iter().position(|&i| ends_at(&lines[i].1) == 1 || ends_at(&lines[i].2) == 1) {
        let mut i = left.remove(at);
        let mut end = if ends_at(&lines[i].1) == 1 { lines[i].2 } else { lines[i].1 };
        let mut chain = vec![format!("w{}", lines[i].0 as u32 + 1)];
        while let Some(n) = left.iter().position(|&j| same(&lines[j].1, &end) || same(&lines[j].2, &end)) {
            i = left.remove(n);
            end = if same(&lines[i].1, &end) { lines[i].2 } else { lines[i].1 };
            chain.push(format!("w{}", lines[i].0 as u32 + 1));
        }
        out.push(chain);
    }
    out
}

pub(super) fn sweep_path_curves(sk: &Sketch) -> Vec<String> {
    // (the sketch's own chain is the path where it reads: a sketch can hold other curves besides)
    if !sk.chain_curves.is_empty() {
        return sk.chain_curves.clone();
    }
    let mut curves: Vec<String> = (0..sk.lines.len()).filter(|n| !sk.construction.contains(n)).map(|n| format!("l{}", n + 1)).collect();
    curves.extend((0..sk.arcs.len()).filter(|n| !construction_arc(sk, *n)).map(|n| format!("a{}", n + 1)));
    curves.extend((0..sk.splines.len()).filter(|n| !sk.construction_splines.contains(n)).map(|n| format!("s{}", n + 1)));
    curves.extend(sk.spatial_lines.iter().map(|(id, _, _)| format!("w{}", *id as u32 + 1)));
    let circles: Vec<_> = sk.circles.iter().enumerate().filter(|(n, _)| !sk.construction_circles.contains(n)).collect();
    if curves.is_empty() && circles.len() == 1 {
        let (n, &(centre, radius)) = circles[0];
        if sk.points.contains_key(&centre) && radius.is_finite() && radius > 0.0 {
            curves.push(format!("c{}", n + 1));
        }
    }
    curves
}

/// Disconnected curve components from a 2D path sketch, each in connected order. Branches and
/// incomplete components are omitted because SolidCraft accepts one unambiguous chain per path.
pub fn connected_curve_chains(sk: &Sketch) -> Vec<Vec<String>> {
    #[derive(Clone)]
    struct Curve { id: String, ends: [u32; 2] }
    let mut curves = Vec::new();
    for (i, &(a, b)) in sk.lines.iter().enumerate() {
        if !sk.construction.contains(&i) { curves.push(Curve { id: format!("l{}", i + 1), ends: [a, b] }); }
    }
    for (i, &(a, b, _)) in sk.arcs.iter().enumerate() {
        if !sk.construction_arcs.contains(&i) && !sk.arc_construction.contains(&i) { curves.push(Curve { id: format!("a{}", i + 1), ends: [a, b] }); }
    }
    for (i, points) in sk.splines.iter().enumerate() {
        if !sk.construction_splines.contains(&i) && points.len() >= 2 { curves.push(Curve { id: format!("s{}", i + 1), ends: [points[0], *points.last().unwrap()] }); }
    }
    if curves.is_empty() { return Vec::new(); }

    // SolidWorks may store coincident endpoints as different point records. Cluster them at a
    // tenth of a micron so both those and shared handles form the same graph vertex.
    let mut nodes: Vec<(u32, (f64, f64))> = Vec::new();
    let mut ends = Vec::with_capacity(curves.len());
    let mut valid_curves = Vec::new();
    for curve in curves {
        let Some(a) = sk.points.get(&curve.ends[0]).copied() else { continue };
        let Some(b) = sk.points.get(&curve.ends[1]).copied() else { continue };
        if ![a.0, a.1, b.0, b.1].iter().all(|v| v.is_finite()) { continue; }
        let node = |p: (f64, f64), nodes: &mut Vec<(u32, (f64, f64))>, point: u32| {
            if let Some(i) = nodes.iter().position(|(_, q)| (q.0 - p.0).hypot(q.1 - p.1) <= 1e-7) {
                nodes[i].0 = nodes[i].0.min(point);
                i
            } else {
                nodes.push((point, p));
                nodes.len() - 1
            }
        };
        ends.push([node(a, &mut nodes, curve.ends[0]), node(b, &mut nodes, curve.ends[1])]);
        valid_curves.push(curve);
    }
    if ends.is_empty() { return Vec::new(); }
    let curves = valid_curves;
    let mut adjacency = vec![Vec::<usize>::new(); nodes.len()];
    for (i, edge) in ends.iter().enumerate() { adjacency[edge[0]].push(i); adjacency[edge[1]].push(i); }

    let mut components = Vec::new();
    let mut seen = vec![false; curves.len()];
    for seed in 0..curves.len() {
        if seen[seed] { continue; }
        let mut stack = vec![seed];
        let mut edge_ids = Vec::new();
        while let Some(e) = stack.pop() {
            if seen[e] { continue; }
            seen[e] = true;
            edge_ids.push(e);
            for n in ends[e] { for &next in &adjacency[n] { if !seen[next] { stack.push(next); } } }
        }
        let in_component = |e: usize| edge_ids.contains(&e);
        let component_nodes: Vec<usize> = edge_ids.iter().flat_map(|&e| ends[e]).collect();
        if component_nodes.iter().any(|&n| adjacency[n].iter().filter(|&&e| in_component(e)).count() > 2) { continue; }
        let open: Vec<usize> = component_nodes.iter().copied().filter(|&n| adjacency[n].iter().filter(|&&e| in_component(e)).count() == 1).collect();
        if !open.is_empty() && open.len() != 2 { continue; }
        let start = if open.len() == 2 {
            *open.iter().min_by_key(|&&n| nodes[n].0).unwrap()
        } else {
            ends[*edge_ids.iter().min().unwrap()][0]
        };
        let mut ordered = Vec::new();
        let mut used = Vec::new();
        let mut at = start;
        while ordered.len() < edge_ids.len() {
            let Some(edge) = adjacency[at].iter().copied().filter(|e| in_component(*e) && !used.contains(e)).min() else { break };
            used.push(edge);
            ordered.push(curves[edge].id.clone());
            at = if ends[edge][0] == at { ends[edge][1] } else { ends[edge][0] };
        }
        if ordered.len() == edge_ids.len() { components.push((nodes[start].0, ordered)); }
    }
    components.sort_by_key(|(point, _)| *point);
    components.into_iter().map(|(_, curves)| curves).collect()
}

/// A sweep cut of one round profile along a path that lies in the profile's own plane, which
/// SolidCraft's sweep refuses ("the profile lies along the path"). The fix: sweep a synthetic
/// profile on a plane SQUARE to the path at its start instead — the native sweep then computes
/// the mitre exactly. Returns (origin mm, x_dir, y_dir, [cx, cy] mm, radius mm, ordered path
/// curve ids) for that perpendicular profile and the full path, or None when it isn't this case.
/// Both planes come from the sketches' chosen planes, so they follow the rebuild's plane choices.
/// Python `_sweep_perp_profile`.
#[allow(clippy::type_complexity)]
pub(super) fn sweep_perp_profile(prof: &Sketch, path: &Sketch) -> Option<([f64; 3], [f64; 3], [f64; 3], [f64; 2], f64, Vec<String>)> {
    if prof.circles.len() != 1 || (0..prof.lines.len()).any(|n| !prof.construction.contains(&n)) || !prof.arcs.is_empty() || !prof.splines.is_empty() {
        return None;
    }
    let ([px, py, pn], pt) = prof.plane()?;
    let ([qx, qy, _qn], qt) = path.plane()?;
    if !path.arcs.is_empty() || !path.splines.is_empty() {
        return None;
    }
    let lines: Vec<(usize, (f64, f64), (f64, f64))> =
        (0..path.lines.len()).filter(|n| !path.construction.contains(n)).map(|n| (n, path.points[&path.lines[n].0], path.points[&path.lines[n].1])).collect();
    if lines.is_empty() {
        return None;
    }
    let dot = |a: [f64; 3], c: [f64; 3]| a[0] * c[0] + a[1] * c[1] + a[2] * c[2];
    let sub = |a: [f64; 3], c: [f64; 3]| [a[0] - c[0], a[1] - c[1], a[2] - c[2]];
    let cross = |a: [f64; 3], c: [f64; 3]| [a[1] * c[2] - a[2] * c[1], a[2] * c[0] - a[0] * c[2], a[0] * c[1] - a[1] * c[0]];
    let d3 = |a: [f64; 3], c: [f64; 3]| dot(sub(a, c), sub(a, c)).sqrt();
    let pworld = |p: (f64, f64)| [0, 1, 2].map(|k| qt[k] + p.0 * qx[k] + p.1 * qy[k]);
    let segs3d: Vec<(usize, [f64; 3], [f64; 3])> = lines.iter().map(|&(n, a, b)| (n, pworld(a), pworld(b))).collect();
    for (_, a, b) in &segs3d {
        let d = sub(*b, *a);
        let l = dot(d, d).sqrt();
        if l < 1e-12 || dot(d, pn).abs() > 1e-6 * l {
            return None;
        }
    }
    let mut chain = vec![segs3d[0]];
    let mut rest: Vec<(usize, [f64; 3], [f64; 3])> = segs3d[1..].to_vec();
    while !rest.is_empty() {
        let end = chain.last().unwrap().2;
        let pos = rest.iter().position(|s| d3(s.1, end) < 1e-9 || d3(s.2, end) < 1e-9)?;
        let mut nxt = rest.remove(pos);
        if d3(nxt.2, end) < 1e-9 {
            nxt = (nxt.0, nxt.2, nxt.1);
        }
        chain.push(nxt);
    }
    let (ctr, radius) = prof.circles[0];
    let c3d = [0, 1, 2].map(|k| pt[k] + prof.points[&ctr].0 * px[k] + prof.points[&ctr].1 * py[k]);
    if d3(chain.last().unwrap().2, c3d) < d3(chain[0].1, c3d) {
        chain = chain.into_iter().rev().map(|(n, a, b)| (n, b, a)).collect();
    }
    let start = chain[0].1;
    let d = sub(chain[0].2, start);
    let l = dot(d, d).sqrt();
    let dirv = [d[0] / l, d[1] / l, d[2] / l];
    let refv = if dirv[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let xd = cross(dirv, refv);
    let xn = dot(xd, xd).sqrt();
    let x_dir = [xd[0] / xn, xd[1] / xn, xd[2] / xn];
    let y_dir = cross(dirv, x_dir);
    let off = sub(c3d, start);
    let cx = dot(off, x_dir) * 1000.0;
    let cy = dot(off, y_dir) * 1000.0;
    let path_ids: Vec<String> = chain.iter().map(|(n, _a, _b)| format!("l{}", n + 1)).collect();
    Some((start.map(|c| c * 1000.0), x_dir.map(|c| round(c, 12)), y_dir.map(|c| round(c, 12)), [round(cx, 9), round(cy, 9)], round(radius * 1000.0, 9), path_ids))
}

/// `profile_loops` with the loops using a curve in `skip` left out before the nesting is worked out.
pub fn profile_loops_skip(sk: &Sketch, skip: &[String]) -> Vec<Vec<String>> {
    profile_loops_from(loops(sk), skip)
}

pub fn profile_loops_outer_skip(sk: &Sketch, skip: &[String]) -> Vec<Vec<String>> {
    profile_loops_from(outer_line_loops(sk).unwrap_or_else(|| loops(sk)), skip)
}

pub(super) fn profile_loops_from(lps: Vec<(Vec<String>, Poly)>, skip: &[String]) -> Vec<Vec<String>> {
    let lps: Vec<(Vec<String>, Poly)> = lps.into_iter().filter(|(ids, _)| !ids.iter().any(|c| skip.contains(c))).collect();
    let mut out = Vec::new();
    for (i, (ids, poly)) in lps.iter().enumerate() {
        let mut probe = poly[0];
        let n = poly.len();
        'edges: for j in 0..n {
            let ((x1, y1), (x2, y2)) = (poly[j], poly[(j + 1) % n]);
            let l = (x2 - x1).hypot(y2 - y1);
            if l < 1e-9 {
                continue;
            }
            let (mx, my, nx, ny) = ((x1 + x2) / 2.0, (y1 + y2) / 2.0, -(y2 - y1) / l, (x2 - x1) / l);
            for sgn in [1.0, -1.0] {
                let q = (mx + sgn * nx * 1e-6, my + sgn * ny * 1e-6);
                if inside(q, poly) {
                    probe = q;
                    break 'edges;
                }
            }
        }
        let depth = lps.iter().enumerate().filter(|(j, (_, p2))| *j != i && inside(probe, p2)).count();
        if depth % 2 == 0 {
            out.push(ids.clone());
        }
    }
    out
}

/// The closed outlines of a written sketch's stored lettering, each with its corner points.
pub(super) fn text_loops(sketch: &Value) -> Vec<(Vec<String>, Poly)> {
    let at: HashMap<u64, (f64, f64)> = sketch["points"].as_array().into_iter().flatten().enumerate()
        .filter(|(_, p)| p["id"].as_str().is_some_and(|id| id.starts_with("text_p")))
        .filter_map(|(i, p)| Some((i as u64, (p["pos"][0].as_f64()?, p["pos"][1].as_f64()?)))).collect();
    // each outline is written as consecutive lines that end where it began
    let mut out = Vec::new();
    let (mut ids, mut poly, mut first) = (Vec::new(), Vec::new(), None);
    for curve in sketch["curves"].as_array().into_iter().flatten() {
        // a spline's control points stand in for it: near enough to tell outlines apart
        let pts: Vec<u64> = curve["pts"].as_array().map(|x| x.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_else(|| [&curve["a"], &curve["b"]].iter().filter_map(|x| x.as_u64()).collect());
        let (Some(&a), Some(&b), Some(id)) = (pts.first(), pts.last(), curve["id"].as_str()) else { continue };
        let Some(&p) = at.get(&a) else { continue };
        first.get_or_insert(a);
        ids.push(id.to_string());
        poly.push(p);
        poly.extend(pts[1..pts.len() - 1].iter().filter_map(|i| at.get(i).copied()));
        if Some(b) == first {
            out.push((std::mem::take(&mut ids), std::mem::take(&mut poly)));
            first = None;
        }
    }
    out
}

/// An extrude: `to` up to a face (a point on it), else through all or the feature's depth.
pub fn extrude_feature(f: &Feature, fid: i64, sketch_id: i64, direction: &str, operation: &str, lps: &[Vec<String>], to: Option<&Value>) -> Value {
    let direction = if f.mid_plane { "symmetric" } else { direction };
    let prof = if lps.is_empty() { json!({"type": "all"}) } else { json!({"type": "curves", "loops": lps}) };
    let mut extent = if let Some(to) = to {
        let distance = if f.end_type == Some(5) { f.depth_mm.map(|d| repr(round(d, 9))).unwrap_or_else(|| "0".into()) } else { "0".into() };
        json!({"convention": "total_distance", "direction": direction, "distance": distance, "to": to})
    } else if f.through_all {
        json!({"convention": "total_distance", "direction": direction, "distance": "0", "through_all": true})
    } else {
        json!({"convention": "total_distance", "direction": direction, "distance": repr(round(f.depth_mm.unwrap_or(0.0), 9))})
    };
    if to.is_none() && !f.through_all && matches!(direction, "positive" | "negative") {
        if let Some(depth2) = both_ways_depth2(f) {
            extent["distance2"] = json!(repr(round(depth2, 9)));
        }
    }
    let mut g = json!({"id": fid, "name": f.name, "type": "extrude", "sketch": sketch_id, "suppressed": false,
                       "operation": operation, "profiles": prof, "extent": extent});
    if operation == "new_body" {
        g["body_names"] = json!([f.name]);
    }
    g
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pending(
    name: &str,
    feats: &mut [Feature],
    planes: &HashMap<String, usize>,
    choices: &Choices,
    constraints: bool,
    selected: &HashMap<String, Vec<Vec<String>>>,
    face_of: &HashMap<String, ([f64; 3], [f64; 3])>,
    mut out: Vec<Value>,
    mut nid: i64,
    f: &str,
) -> Value {
    // the sketches after the pending feature too: a sketch makes no solid, so the design still
    // evaluates the same, and the sketches' dimensions are delivered rather than counted missing
    let have: std::collections::HashSet<String> = out.iter().filter_map(|g| g["name"].as_str().map(String::from)).collect();
    for fi in 0..feats.len() {
        if feats[fi].kind != "sketch" || feats[fi].sketch.is_none() || have.contains(&feats[fi].name) {
            continue;
        }
        let choice = planes.get(&feats[fi].name).copied().unwrap_or(0);
        let flips: Vec<usize> = choices.get(&format!("arcs:{}", feats[fi].name)).and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(|x| x.as_u64().map(|v| v as usize)).collect());
        let fm = &mut feats[fi];
        let skm = fm.sketch.as_mut().unwrap();
        skm.choice = choice;
        let mut sk = with_centres(skm, &flips);
        if let Some(loops) = selected.get(&fm.name) {
            sk = select_sketch_loops(&sk, loops);
        }
        if sk.planes.is_empty() {
            continue;
        }
        let body = out.iter().find_map(|g| g.get("body_names").and_then(|b| b.get(0)).and_then(Value::as_str).map(String::from));
        match (face_of.get(&fm.name), body) {
            (Some((p, n)), Some(body)) => {
                let g = face_sketch(&fm.name, nid, *p, *n, &body);
                sketch_feature(&mut sk, nid, constraints); // (its params as for any sketch)
                out.push(g);
            }
            _ => out.push(sketch_feature(&mut sk, nid, constraints)),
        }
        skm.params = sk.params.clone();
        skm.relations_written = skm.relations_written.max(sk.relations_written);
        skm.relations_skipped = sk.relations_skipped;
        nid += 1;
    }
    let mut d = design_tail(name, feats, out, nid);
    d["pending"] = json!(f);
    d
}


/// A single-body SolidCraft design from fully decoded features. `choices` gives each extrude's
/// [direction, operation] by name (default positive, new body first then join / cut); `upto`
/// stops after that feature. A feature whose choice the rebuild check makes in the design so far
/// (a fillet's edges, a mirror's plane …) and that isn't in `picks` ends the design there, with
/// `"pending": <its name>`.
/// A sketch on a flat face of the body, its outline projected from the face: an extrude of model
/// edges a SolidWorks sketch selects (see the Python). `p` a point on the face, `n` its normal, mm.
pub(super) fn face_sketch(name: &str, fid: i64, p: [f64; 3], n: [f64; 3], body: &str) -> Value {
    let a = if n[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let x = [a[1] * n[2] - a[2] * n[1], a[2] * n[0] - a[0] * n[2], a[0] * n[1] - a[1] * n[0]];
    let ln = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
    let x = [x[0] / ln, x[1] / ln, x[2] / ln];
    let y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]];
    json!({"id": fid, "name": name, "type": "sketch", "suppressed": false,
           "plane": {"type": "custom", "plane": {"origin": p, "x_dir": x, "y_dir": y}},
           "sketch": {"points": [{"id": "origin", "pos": [0.0, 0.0], "fixed": true}], "curves": [], "constraints": [],
                      "links": [{"id": "j1", "kind": "project", "source": {"type": "face", "body": body, "at": p}}],
                      "counters": {"j": 1, "l": 0, "p": 0}}})
}

/// The name's ending of the round [`meeting_round`] takes out of a fillet.
pub const MEETING: &str = " (meeting)";

/// What the second radius of a meeting pair is times the first: SolidCraft rolls two rounds of one
/// radius off the face between them as one round, where SolidWorks leaves both, meeting in a crease.
pub(super) const MEETING_APART: &str = "1.000001";

/// A fillet `g` with the edges of `pairs` (each two edge names whose rounds run into each other)
/// taken into a round of their own, each edge at its own size: (what is left of it, that round).
/// SolidCraft builds rounds that meet in a crease only where no other kind of edge is picked
/// with them. None where nothing would be left or nothing taken.
pub(super) fn meeting_round(g: &Value, pairs: &[Value]) -> Option<(Value, Value)> {
    let names = g["edge_names"].as_array()?;
    let edges = g["edges"].as_array()?;
    let second: HashSet<&str> = pairs.iter().filter_map(|p| p[1].as_str()).collect();
    let taken: HashSet<&str> = pairs.iter().filter_map(|p| p[0].as_str()).chain(second.iter().copied()).collect();
    let (mut rest, mut meeting) = (g.clone(), g.clone());
    for (part, mine) in [(&mut rest, false), (&mut meeting, true)] {
        let at: Vec<usize> = (0..names.len().min(edges.len())).filter(|&i| names[i].as_str().is_some_and(|n| taken.contains(n)) == mine).collect();
        if at.is_empty() {
            return None;
        }
        part["edges"] = json!(at.iter().map(|&i| edges[i].clone()).collect::<Vec<_>>());
        part["edge_names"] = json!(at.iter().map(|&i| names[i].clone()).collect::<Vec<_>>());
        let size = |i: usize| g["edge_radii"].get(i).or(Some(&g["radius"])).and_then(Value::as_str).unwrap_or_default().to_string();
        if mine {
            let sizes: Vec<String> = at.iter().map(|&i| {
                if names[i].as_str().is_some_and(|n| second.contains(n)) { format!("({}) * {MEETING_APART}", size(i)) } else { size(i) }
            }).collect();
            part["radius"] = json!(size(at[0]));
            part["edge_radii"] = json!(sizes);
        } else if g.get("edge_radii").is_some() {
            part["edge_radii"] = json!(at.iter().map(|&i| size(i)).collect::<Vec<_>>());
        }
    }
    meeting["name"] = json!(format!("{}{MEETING}", g["name"].as_str().unwrap_or("")));
    Some((rest, meeting))
}

/// A chamfer `g` with the edges named in `turned` taken into one of their own, its sides the other
/// way round: (what is left of it, if anything, that chamfer). None where it has none of them.
pub(super) fn turned_chamfer(g: &Value, turned: &[Value]) -> Option<(Option<Value>, Value)> {
    let names = g["edge_names"].as_array()?;
    let edges = g["edges"].as_array()?;
    let second: HashSet<&str> = turned.iter().filter_map(Value::as_str).collect();
    let part = |theirs: bool| {
        let at: Vec<usize> = (0..names.len().min(edges.len())).filter(|&i| names[i].as_str().is_some_and(|n| second.contains(n)) == theirs).collect();
        (!at.is_empty()).then(|| {
            let mut part = g.clone();
            part["edges"] = json!(at.iter().map(|&i| edges[i].clone()).collect::<Vec<_>>());
            part["edge_names"] = json!(at.iter().map(|&i| names[i].clone()).collect::<Vec<_>>());
            part
        })
    };
    let (rest, mut other) = (part(false), part(true)?);
    other["flip"] = json!(true);
    if rest.is_some() {
        other["name"] = json!(format!("{} turned", g["name"].as_str().unwrap_or("")));
    }
    Some((rest, other))
}

/// mm: half the side of the square a flipped cut takes from (past any part).
pub const FLIP_SQUARE: f64 = 10000.0;

/// Whether every selected fillet edge has the same source face pair.
/// SolidCraft adds a split-number suffix to distinguish multiple edges with that pair, and that
/// generated suffix can change when an upstream sketch dimension moves a boundary. Keep the picked
/// points for positional selection instead of freezing the suffix.
pub(super) fn repeated_face_pair_edges(f: &Feature) -> bool {
    if f.kind != "fillet" || f.full_round || !f.variable_radii_mm.is_empty() || f.edges.len() < 2 {
        return false;
    }
    let ordered = |(a, b): &crate::features::Edge| if a <= b { (*a, *b) } else { (*b, *a) };
    let main = ordered(&f.edges[0]);
    f.edges.iter().all(|edge| ordered(edge) == main)
}
