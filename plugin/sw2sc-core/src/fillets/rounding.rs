use super::*;

/// Start, end and middle (mm) of an edge of the part's own solid.
pub type PartEdge = ([f64; 3], [f64; 3], [f64; 3]);

/// Whether an edge with this middle is an edge of the finished part. A whole circle may start
/// anywhere on it, so its middle is any point as far from its centre; and a straight edge may have
/// been shortened since, so its middle is any point of a straight edge.
pub(super) fn still_there(edges: &[PartEdge]) -> impl Fn(&Value) -> bool {
    const TOL: f64 = 1e-3;
    let cell = |p: &[f64; 3]| p.map(|x| (x / TOL).floor() as i64);
    let dist = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();
    let mut cells: HashMap<[i64; 3], Vec<[f64; 3]>> = HashMap::new();
    let mut circles: Vec<([f64; 3], f64)> = Vec::new();
    let mut lines: Vec<([f64; 3], [f64; 3], f64)> = Vec::new();
    for (start, end, m) in edges {
        let length = dist(start, end);
        if length > 1e-6 && dist(&[0, 1, 2].map(|k| (start[k] + end[k]) / 2.0), m) < 1e-6 {
            lines.push((*start, *end, length));
        }
        cells.entry(cell(m)).or_default().push(*m);
        if dist(start, end) < 1e-6 && dist(start, m) > 1e-6 {
            circles.push(([0, 1, 2].map(|k| (start[k] + m[k]) / 2.0), dist(start, m) / 2.0));
        }
    }
    move |mid| {
        let p = [0, 1, 2].map(|k| mid[k].as_f64().unwrap_or(f64::NAN));
        let c = cell(&p);
        (0..27).any(|n| {
            let key = [c[0] + n % 3 - 1, c[1] + n / 3 % 3 - 1, c[2] + n / 9 - 1];
            cells.get(&key).is_some_and(|v| v.iter().any(|m| dist(m, &p) <= TOL))
        }) || circles.iter().any(|(centre, r)| (dist(centre, &p) - r).abs() <= TOL)
            || lines.iter().any(|(a, b, length)| dist(a, &p) + dist(b, &p) - length <= 1e-7)
    }
}

/// Edge sets the part no longer has, first: an edge the fillet or chamfer took away isn't an edge
/// of the finished part, so a set with edges that are still there is likely another place the names
/// fit too. This only orders the sets. `edges`: of the part's own solid.
pub fn rounded_first(solutions: &mut [Solution], edges: &[PartEdge]) {
    if solutions.len() < 2 || edges.is_empty() {
        return;
    }
    let there = still_there(edges);
    // (a reading can name an edge several times)
    let once = |s: &Solution| s.0.iter().map(|e| &e.1).collect::<HashSet<_>>().len();
    let left = |s: &Solution| {
        let mut seen = HashSet::new();
        s.0.iter().filter(|e| seen.insert(e.1.clone()) && there(&e.0)).count()
    };
    let most = solutions.iter().map(once).max().unwrap_or(0);
    solutions.sort_by_cached_key(|s| most - once(s) + left(s)); // stable
}

/// Keep the original search allowance and give a grouped reading a bounded fallback.
pub fn choice_limit(fillet: &Feature) -> usize {
    crate::verify::MAX_FILLET_CHOICES * if fillet.edge_alternatives.is_empty() { 1 } else { 2 }
}

/// Whether a straight edge overlaps a positive length of a planar pad side.
/// Merged faces can span multiple pads, with the midpoint outside the source pad.
pub(super) fn sweep_overlap(a: [f64; 3], b: [f64; 3], origin: [f64; 3], line: [f64; 3],
                 normal: [f64; 3], side_normal: [f64; 3], lo: f64, hi: f64) -> bool {
    let sub = |a: [f64; 3], b: [f64; 3]| [0, 1, 2].map(|i| a[i] - b[i]);
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| a[i]*b[i]).sum::<f64>();
    let len2 = dot(line, line);
    let length = dot(sub(a, b), sub(a, b)).sqrt();
    if len2 <= 1e-18 || length <= 1e-9 { return false; }
    let (da, db) = (sub(a, origin), sub(b, origin));
    if dot(da, side_normal).abs() > 1e-5 || dot(db, side_normal).abs() > 1e-5 { return false; }
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (x, y, low, high) in [
        (dot(da, line)/len2, dot(db, line)/len2, 0.0, 1.0),
        (dot(da, normal), dot(db, normal), lo, hi),
    ] {
        let delta = y - x;
        if delta.abs() <= 1e-12 {
            if x < low - 1e-7 || x > high + 1e-7 { return false; }
        } else {
            let (u, v) = ((low-x)/delta, (high-x)/delta);
            t0 = t0.max(u.min(v));
            t1 = t1.min(u.max(v));
        }
    }
    (t1 - t0) * length > 1e-5
}

pub(super) fn straight_edge(record: &Value) -> Option<([f64; 3], [f64; 3])> {
    let vec3 = |v: &Value| -> Option<[f64; 3]> {
        let p = [v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?];
        (v.as_array()?.len() == 3 && p.iter().all(|x| x.is_finite())).then_some(p)
    };
    let (a, b, m, length) = (vec3(&record["start"])?, vec3(&record["end"])?,
                               vec3(&record["mid"])?, record["length"].as_f64()?);
    let dist = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| (a[i]-b[i]).powi(2)).sum::<f64>().sqrt();
    if !length.is_finite() || (length - dist(a, b)).abs() > 1e-5 || dist(m, [0, 1, 2].map(|i| (a[i]+b[i])/2.0)) > 1e-5 {
        return None;
    }
    Some((a, b))
}

/// The radius (mm) of the full round that replaces the face between these two edges: half the
/// distance between them. Only where one radius does it: straight parallel edges whose outer faces
/// are flat and square to the face between, or circles on one axis.
pub fn full_round_radius(design: &Value, picked: &[(Value, String)], ev: &mut dyn Evaluator) -> Option<f64> {
    let [one, two] = picked else { return None };
    let (_, _, records) = body_edges_records(design, ev)?;
    let find = |(mid, name): &(Value, String)| records.iter().find(|e| e["name"].as_str() == Some(name) && dist(at(&e["mid"]), at(mid)) < 1e-6).cloned();
    let (one, two) = (find(one)?, find(two)?);
    let straight = [&one, &two].iter().all(|e| dist(at(&e["start"]), at(&e["end"])) > 1e-6);
    let planes = if straight { body_faces(design, ev) } else { vec![] };
    round_between(&one, &two, &planes)
}

pub(super) fn at(v: &Value) -> [f64; 3] {
    [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(f64::NAN))
}

pub(super) fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// `full_round_radius` from the two edges' records and the faces.
pub(super) fn round_between(one: &Value, two: &Value, faces: &[Value]) -> Option<f64> {
    let less = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let half = |gap: f64| Some((gap / 2.0 * 1e9).round() / 1e9);
    let both = [one, two];
    let ends = both.map(|e| less(at(&e["end"]), at(&e["start"])));
    let long = ends.map(|v| dot(v, v).sqrt());
    let length = [one["length"].as_f64()?, two["length"].as_f64()?];
    if long.iter().all(|n| *n > 1e-6) {
        if (0..2).any(|i| (long[i] - length[i]).abs() > 1e-6 * long[i].max(1.0)) {
            return None; // (an arc)
        }
        let u = ends[0].map(|c| c / long[0]);
        if (dot(u, ends[1]).abs() - long[1]).abs() > 1e-9 * long[1] {
            return None;
        }
        let w = less(at(&two["start"]), at(&one["start"]));
        let t = dot(w, u);
        let w = [w[0] - t * u[0], w[1] - t * u[1], w[2] - t * u[2]];
        let gap = dot(w, w).sqrt();
        let names = both.map(|e| split(e["name"].as_str().unwrap_or("")));
        let shared: HashSet<&String> = names[0].iter().filter(|n| names[1].contains(n)).collect();
        if gap < 1e-6 || shared.len() != 1 {
            return None;
        }
        for of in &names {
            let outer = of.iter().find(|n| !shared.contains(n))?;
            let n = faces.iter().rfind(|f| f["name"].as_str() == Some(outer)).filter(|f| f["plane_normal"].is_array()).map(|f| at(&f["plane_normal"]))?;
            if (dot(n, w).abs() - gap * dot(n, n).sqrt()).abs() > 1e-6 * gap {
                return None;
            }
        }
        return half(gap);
    }
    if long.iter().any(|n| *n > 1e-6) {
        return None;
    }
    let centres = both.map(|e| {
        let (a, b) = (at(&e["start"]), at(&e["mid"]));
        [0, 1, 2].map(|i| (a[i] + b[i]) / 2.0)
    });
    let spokes = [0, 1].map(|i| less(at(&both[i]["start"]), centres[i]));
    let radii = spokes.map(|s| dot(s, s).sqrt());
    if (0..2).any(|i| (2.0 * std::f64::consts::PI * radii[i] - length[i]).abs() > 1e-6 * length[i]) {
        return None; // (not a circle)
    }
    let w = less(centres[1], centres[0]);
    let gap = dot(w, w).sqrt();
    if gap < 1e-6 {
        let gap = (radii[0] - radii[1]).abs();
        return if gap > 1e-6 { half(gap) } else { None };
    }
    if (radii[0] - radii[1]).abs() > 1e-6 || (0..2).any(|i| dot(spokes[i], w).abs() > 1e-6 * gap * radii[i]) {
        return None;
    }
    half(gap)
}

/// Clip a straight edge to a convex cap, requiring positive overlap.
pub(super) fn cap_overlap(a: [f64; 3], b: [f64; 3], poly: &[[f64; 3]], n: [f64; 3], origin: [f64; 3]) -> bool {
    let sub = |a: [f64; 3], b: [f64; 3]| [0, 1, 2].map(|i| a[i] - b[i]);
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| a[i]*b[i]).sum::<f64>();
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]];
    if poly.len() < 3 || dot(sub(a, origin), n).abs() > 1e-5 || dot(sub(b, origin), n).abs() > 1e-5 { return false; }
    let turn = dot(cross(sub(poly[1], poly[0]), sub(poly[2], poly[1])), n);
    if turn.abs() <= 1e-8 { return false; }
    let sign = turn.signum();
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (i, p) in poly.iter().enumerate() {
        let edge = sub(poly[(i+1)%poly.len()], *p);
        let (x, y) = (sign * dot(cross(edge, sub(a, *p)), n), sign * dot(cross(edge, sub(b, *p)), n));
        let delta = y - x;
        if delta.abs() <= 1e-12 {
            if x < -1e-7 { return false; }
        } else if delta > 0.0 {
            t0 = t0.max(-x/delta);
        } else {
            t1 = t1.min(-x/delta);
        }
    }
    (t1 - t0) * dot(sub(a, b), sub(a, b)).sqrt() > 1e-5
}
