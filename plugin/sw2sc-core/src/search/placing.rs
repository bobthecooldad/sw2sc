use super::*;

/// How a plane `half_turned_planes` adds is described (after how the plane it turns was read).
pub(super) const TURNED: &str = ", turned half round its normal";

/// A sketch every plane of which puts some of its points outside the part's box, where the same
/// planes turned half round their normals put them all inside: the face's axes the file gives can
/// run the other way from the sketch's (a cut on the side of a tube, drawn along it from the end
/// the tube starts at, landed beside it). Those turned planes are tried after the others. The
/// same is asked of the points the sketch's profile is drawn through alone: points of other
/// parts' edges brought into it may lie far off the part (a tab's sketch on a flange of a part
/// drawn in an assembly).
pub(super) fn half_turned_planes(feats: &mut [Feature], lo: [f64; 3], hi: [f64; 3]) {
    let tol = REL * (0..3).map(|i| hi[i] - lo[i]).fold(f64::NEG_INFINITY, f64::max).max(1.0) + 1e-6;
    let outside = |pts: &[(f64, f64)], ([x, y, _], t): &crate::features::Frame| {
        pts.iter().filter(|(u, v)| (0..3).any(|i| {
            let w = (t[i] + u * x[i] + v * y[i]) * 1000.0;
            w < lo[i] - tol || w > hi[i] + tol
        })).count()
    };
    for f in feats.iter_mut().filter(|f| f.kind == "sketch") {
        let Some(sk) = f.sketch.as_mut() else { continue };
        if sk.planes.is_empty() || sk.points.is_empty() {
            continue;
        }
        let all: Vec<(f64, f64)> = sk.points.values().copied().collect();
        let mut on: BTreeSet<u32> = BTreeSet::new();
        for (n, (a, b)) in sk.lines.iter().enumerate() {
            if !sk.construction.contains(&n) {
                on.extend([*a, *b]);
            }
        }
        for (n, (c, a, b)) in sk.arcs.iter().enumerate() {
            if !sk.arc_construction.contains(&n) {
                on.extend([*c, *a, *b]);
            }
        }
        on.extend(sk.circles.iter().map(|(c, _)| *c));
        let drawn: Vec<(f64, f64)> = on.iter().filter_map(|k| sk.points.get(k).copied()).collect();
        // (each set of points asked only where no plane read keeps them all inside)
        let sets: Vec<&[(f64, f64)]> = [all.as_slice(), drawn.as_slice()]
            .into_iter()
            .filter(|pts| !pts.is_empty() && !sk.planes.iter().any(|(p, _)| outside(pts, p) == 0))
            .collect();
        if sets.is_empty() {
            continue;
        }
        let neg = |v: [f64; 3]| [-v[0], -v[1], -v[2]];
        let turned: Vec<_> = sk
            .planes
            .iter()
            .map(|(([x, y, n], t), how)| (([neg(*x), neg(*y), *n], *t), format!("{how}{TURNED}")))
            .filter(|(p, _)| sets.iter().any(|pts| outside(pts, p) == 0))
            .collect();
        sk.planes.extend(turned);
    }
}

/// Where a sketch on its plane `k` may be moved in that plane (mm along its x and y) for its
/// lines to lie on edges of the part's own solid: the moves that put a line on an edge of the
/// same length running the same way in the plane, those that put at least two lines on edges
/// first (at most three of them, none that leaves it where it is), each with how many lines it
/// puts on edges; and how many lie on edges where it is.
pub(super) fn tab_shifts(ctx: &mut Ctx, prof: &str, k: usize) -> (usize, Vec<([f64; 2], usize)>) {
    load_ref_edges(ctx);
    let Some(sk) = ctx.by_fname(prof).and_then(|x| x.sketch.as_ref()) else { return (0, vec![]) };
    let Some((([x, y, n], t), _)) = sk.planes.get(k) else { return (0, vec![]) };
    let at = |p: (f64, f64)| [0, 1, 2].map(|i| (t[i] + p.0 * x[i] + p.1 * y[i]) * 1000.0);
    let lines: Vec<([f64; 3], [f64; 3])> = sk
        .lines
        .iter()
        .enumerate()
        .filter(|(m, _)| !sk.construction.contains(m))
        .filter_map(|(_, (a, b))| Some((at(*sk.points.get(a)?), at(*sk.points.get(b)?))))
        .filter(|(a, b)| dist(a, b) > 1.0)
        .collect();
    let edges: Vec<([f64; 3], [f64; 3])> = ctx.ref_edges.iter().flatten().map(|(s, e, _)| (*s, *e)).collect();
    let level = dot(n, &at((0.0, 0.0)));
    let on_edge = |a: &[f64; 3], b: &[f64; 3]| edges.iter().any(|(s, e)| (dist(s, a) < 0.05 && dist(e, b) < 0.05) || (dist(s, b) < 0.05 && dist(e, a) < 0.05));
    let mut cands: Vec<([f64; 3], usize)> = Vec::new();
    for (a, b) in &lines {
        for (s, e) in edges.iter().filter(|(s, e)| (dot(n, s) - level).abs() < 0.05 && (dot(n, e) - level).abs() < 0.05) {
            for (s, e) in [(s, e), (e, s)] {
                let d: [f64; 3] = [0, 1, 2].map(|i| s[i] - a[i]);
                if dist(&[0, 1, 2].map(|i| b[i] + d[i]), e) > 0.05 || d.iter().map(|c| c * c).sum::<f64>().sqrt() < 0.05 {
                    continue;
                }
                if cands.iter().any(|(c, _)| dist(c, &d) < 0.05) {
                    continue;
                }
                let moved = |p: &[f64; 3]| [0, 1, 2].map(|i| p[i] + d[i]);
                let score = lines.iter().filter(|(a, b)| on_edge(&moved(a), &moved(b))).count();
                cands.push((d, score));

            }
        }
    }
    let here = lines.iter().filter(|(a, b)| on_edge(a, b)).count();
    cands.retain(|(_, s)| *s >= 2);
    cands.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    (here, cands.iter().take(3).map(|(d, s)| ([round(dot(x, d), 6), round(dot(y, d), 6)], *s)).collect())
}

/// How much of a sketch's lines, the sketch on `plane`, lies along straight edges of the part's
/// own solid (mm in all): a line on the wrong plane seldom does.
pub(super) fn along_edges(sk: &crate::features::Sketch, plane: &crate::features::Frame, edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> f64 {
    let ([x, y, _n], t) = plane;
    let at = |p: &(f64, f64)| [0, 1, 2].map(|i| (t[i] + p.0 * x[i] + p.1 * y[i]) * 1000.0);
    let mut sum = 0.0;
    for (_, (a, b)) in sk.lines.iter().enumerate().filter(|(m, _)| !sk.construction.contains(m)) {
        let (Some(a), Some(b)) = (sk.points.get(a).map(at), sk.points.get(b).map(at)) else { continue };
        let len = dist(&a, &b);
        if len < 1.0 {
            continue;
        }
        let d = [0, 1, 2].map(|i| (b[i] - a[i]) / len);
        // (how far along the line a point lies, where it lies on it)
        let on = |p: &[f64; 3]| {
            let v = [0, 1, 2].map(|i| p[i] - a[i]);
            let s = dot(&v, &d);
            (dist(p, &[0, 1, 2].map(|i| a[i] + s * d[i])) < 0.05).then_some(s)
        };
        let mut most: f64 = 0.0;
        for (s, e, m) in edges {
            if dist(m, &[0, 1, 2].map(|i| (s[i] + e[i]) / 2.0)) > 0.05 {
                continue;
            }
            if let (Some(p), Some(q)) = (on(s), on(e)) {
                most = most.max(p.max(q).min(len) - p.min(q).max(0.0));
            }
        }
        sum += most;
    }
    sum
}

/// How many of a sketch's points, placed on a plane, are ends of the part's own edges (mm).
pub(super) fn corner_hits(pts: &[(f64, f64)], (axes, t): &([[f64; 3]; 3], [f64; 3]), edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> usize {
    pts.iter().filter(|(u, v)| {
        let w = [0, 1, 2].map(|i| (t[i] + u * axes[0][i] + v * axes[1][i]) * 1000.0);
        edges.iter().any(|(a, b, _)| [a, b].iter().any(|c| (0..3).all(|i| (c[i] - w[i]).abs() < 1e-3)))
    }).count()
}

/// Prefer frames that put more of the sketch's lines on edges of the reference solid.
/// The score is used only to order candidates. The complete solid still needs verification.
pub(super) fn edge_alignment_rank(sk: &crate::features::Sketch, plane: &crate::features::Frame, edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> i64 {
    -(10.0 * along_edges(sk, plane, edges)).round() as i64
}

/// Which way a cut through all goes first, by the part's own solid: where the sketch's lines lie
/// along its edges before the sketch's plane and behind it (the cut runs through a wall on each
/// side), both ways; on one side only, that way. The usual order where its edges say nothing, and
/// where a mirror copies the cut (its edges on the other side are the copy's).
pub(super) fn through_order(ctx: &mut Ctx, f: &Feature) -> [&'static str; 3] {
    let usual = ["positive", "negative", "symmetric"];
    if !f.through_all || f.kind != "cut" || ctx.feats.iter().any(|x| x.kind == "mirror" && (x.sources.is_empty() || x.sources.contains(&f.name))) {
        return usual;
    }
    let (levels, all) = levels_along(ctx, f);
    let cut_at = |along: f64| along > (0.2 * all).max(5.0);
    let (up, down) = (levels.iter().any(|l| l.0 > 0.05 && cut_at(l.1)), levels.iter().any(|l| l.0 < -0.05 && cut_at(l.1)));
    match (up, down) {
        (true, true) => ["symmetric", "positive", "negative"],
        (false, true) => ["negative", "positive", "symmetric"],
        _ => usual,
    }
}

/// Try a decoded equal-sided boss at its recorded span before exploring
/// one-sided alternatives. Other features retain the normal search order.
pub(super) fn extrude_order(f: &Feature, usual: [&'static str; 3]) -> [&'static str; 3] {
    if !f.mid_plane && both_ways_spans(f).is_some() {
        ["symmetric", "positive", "negative"]
    } else {
        usual
    }
}

pub(super) fn extrude_spans(f: &Feature, direction: &str, ends: &[(&str, f64)], spans: &HashMap<&str, f64>) -> Vec<Option<f64>> {
    let mut out = Vec::new();
    let recorded = (direction == "symmetric").then(|| both_ways_spans(f)).flatten().filter(|_| !f.mid_plane);
    if let Some(span) = recorded {
        out.push(Some(span));
    }
    out.extend(ends.iter().filter(|(dir, _)| *dir == direction).map(|(_, span)| Some(*span)));
    out.push(None);
    if let Some(span) = spans.get(direction).copied().filter(|v| *v > 1e-6) {
        if recorded != Some(span) {
            out.push(Some(span));
        }
    }
    out
}

/// The heights over a feature's sketch (mm along its normal) at which the part's own solid has
/// edges level with it, each with how much of the sketch's lines, moved there, lies along them
/// (mm); and how long those lines are in all.
pub(super) fn levels_along(ctx: &mut Ctx, f: &Feature) -> (Vec<(f64, f64)>, f64) {
    load_ref_edges(ctx);
    let Some(sk_f) = ctx.by_fname(f.profile.as_deref().unwrap_or("")) else { return (vec![], 0.0) };
    let Some(sk) = sk_f.sketch.as_ref().filter(|s| !s.planes.is_empty()) else { return (vec![], 0.0) };
    let (([x, y, n], t), _) = &sk.planes[ctx.planes.get(&sk_f.name).copied().unwrap_or(0).min(sk.planes.len() - 1)];
    let edges = ctx.ref_edges.as_deref().unwrap_or(&[]);
    let o = [0, 1, 2].map(|i| t[i] * 1000.0);
    let mut levels: Vec<f64> = Vec::new();
    for (a, b, _) in edges {
        let h = |p: &[f64; 3]| dot(&[0, 1, 2].map(|i| p[i] - o[i]), n);
        let (h0, h1) = (h(a), h(b));
        if (h0 - h1).abs() < 0.01 && !levels.iter().any(|l| (l - h0).abs() < 0.02) {
            levels.push(h0);
        }
    }
    let along = |h: f64| {
        let at = [0, 1, 2].map(|i| t[i] + h / 1000.0 * n[i]);
        along_edges(sk, &([*x, *y, *n], at), edges)
    };
    (levels.iter().map(|&h| (h, along(h))).collect(), along_whole(sk))
}

/// How long a sketch's lines are in all (mm), construction lines left out.
pub(super) fn along_whole(sk: &crate::features::Sketch) -> f64 {
    let at = |p: &u32| sk.points.get(p).map(|q| (q.0 * 1000.0, q.1 * 1000.0));
    sk.lines
        .iter()
        .enumerate()
        .filter(|(m, _)| !sk.construction.contains(m))
        .filter_map(|(_, (a, b))| Some((at(a)?, at(b)?)))
        .map(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1))
        .sum()
}

/// Read edge coordinates and lengths together so their indices remain aligned.
pub(super) fn reference_edge_data(records: &[Value]) -> (Vec<([f64; 3], [f64; 3], [f64; 3])>, Vec<Option<f64>>) {
    let point = |v: &Value| -> Option<[f64; 3]> {
        let a = v.as_array()?;
        if a.len() != 3 { return None; }
        let p = [a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?];
        p.iter().all(|x| x.is_finite()).then_some(p)
    };
    let mut edges = Vec::new();
    let mut lengths = Vec::new();
    for e in records {
        let (Some(a), Some(b), Some(m)) = (point(&e["start"]), point(&e["end"]), point(&e["mid"])) else { continue; };
        edges.push((a, b, m));
        lengths.push(e["length"].as_f64().filter(|v| v.is_finite()));
    }
    (edges, lengths)
}

/// Where each edge lies, however its curve was split: a closed one by its centre (it may start
/// anywhere on the curve), another by its middle; with its length.
pub(super) fn edge_places(edges: &[([f64; 3], [f64; 3], [f64; 3])], lengths: &[Option<f64>]) -> Vec<(bool, [f64; 3], f64)> {
    edges.iter().zip(lengths).map(|((start, end, mid), length)| {
        let closed = dist(start, end) < 1e-6;
        let at = if closed { [0, 1, 2].map(|k| (start[k] + mid[k]) / 2.0) } else { *mid };
        (closed, at, length.unwrap_or(0.0))
    }).collect()
}

/// How many of the edges are edges of the reference too (within 0.01 mm).
pub(super) fn edges_in_common(edges: &[(bool, [f64; 3], f64)], reference: &[(bool, [f64; 3], f64)]) -> usize {
    const TOL: f64 = 0.01;
    let cell = |at: &[f64; 3]| at.map(|c| (c / TOL).floor() as i64);
    let mut known: HashMap<(bool, [i64; 3]), Vec<&(bool, [f64; 3], f64)>> = HashMap::new();
    for e in reference {
        known.entry((e.0, cell(&e.1))).or_default().push(e);
    }
    edges.iter().filter(|(closed, at, length)| {
        let c = cell(at);
        (0..27).any(|n| {
            let near = [c[0] + n % 3 - 1, c[1] + n / 3 % 3 - 1, c[2] + n / 9 - 1];
            known.get(&(*closed, near)).into_iter().flatten().any(|q| dist(at, &q.1) <= TOL && (length - q.2).abs() <= TOL)
        })
    }).count()
}

/// The part's own solid's edges (start, end and middle, mm), read once.
pub(super) fn load_ref_edges(ctx: &mut Ctx) {
    if ctx.ref_edges.is_none() {
        let reference = ctx.reference.clone();
        let all = ctx.ev.edges(&reference).and_then(|v| v.as_array().cloned()).unwrap_or_default();
        let (edges, lengths) = reference_edge_data(&all);
        ctx.ref_edge_lengths = lengths;
        ctx.ref_edges = Some(edges);
    }
}

/// Where a hole's sketch on its plane `k` may be moved in that plane (mm along its x and y) for
/// its points to lie on the axes of holes of radius `r` (mm) square to that plane in the part's
/// own solid (read from the arcs of its edges): the moves that put the most points there, more
/// than where it is and at least two (one for a sketch of one point), at most three of them.
pub(super) fn hole_shifts(ctx: &mut Ctx, prof: &str, k: usize, r: f64) -> Vec<[f64; 2]> {
    load_ref_edges(ctx);
    let Some(sk) = ctx.by_fname(prof).and_then(|x| x.sketch.as_ref()) else { return vec![] };
    let Some((([x, y, n], t), _)) = sk.planes.get(k) else { return vec![] };
    let at = |p: (f64, f64)| [0, 1, 2].map(|i| (t[i] + p.0 * x[i] + p.1 * y[i]) * 1000.0);
    let mut pts: Vec<[f64; 3]> = Vec::new();
    for p in sk.points.values() {
        let w = at(*p);
        if !pts.iter().any(|q| dist(q, &w) < 0.05) {
            pts.push(w);
        }
    }
    let level = dot(n, &at((0.0, 0.0)));
    // the centres of the arcs of radius r whose circles are square to the plane, put on it
    let mut centres: Vec<[f64; 3]> = Vec::new();
    for (a, b, m) in ctx.ref_edges.iter().flatten() {
        let (u, w) = ([0, 1, 2].map(|i| m[i] - a[i]), [0, 1, 2].map(|i| b[i] - a[i]));
        let c = if dist(a, b) < 1e-6 {
            // a whole circle (it starts where it ends): its middle is across from its start
            if dot(&u, n).abs() > 1e-3 * dot(&u, &u).sqrt() {
                continue;
            }
            [0, 1, 2].map(|i| (a[i] + m[i]) / 2.0)
        } else {
            let nn = cross(&u, &w);
            let l2 = dot(&nn, &nn);
            if l2 < 1e-12 || dot(&nn, n).abs() < 0.999 * l2.sqrt() {
                continue;
            }
            let (uu, ww) = (dot(&u, &u), dot(&w, &w));
            let q = cross(&[0, 1, 2].map(|i| uu * w[i] - ww * u[i]), &nn);
            [0, 1, 2].map(|i| a[i] + q[i] / (2.0 * l2))
        };
        let off = dot(n, &c) - level;
        if (dist(&c, a) - r).abs() > 0.01 || off.abs() > 20.0 {
            continue;
        }
        let c = [0, 1, 2].map(|i| c[i] - off * n[i]);
        if !centres.iter().any(|q| dist(q, &c) < 0.05) {
            centres.push(c);
        }
    }
    let score = |d: &[f64; 3]| pts.iter().filter(|p| centres.iter().any(|c| dist(&[0, 1, 2].map(|i| p[i] + d[i]), c) < 0.05)).count();
    let here = score(&[0.0; 3]);
    let least = if pts.len() == 1 { 1 } else { 2 };
    let mut cands: Vec<([f64; 3], usize)> = Vec::new();
    for p in &pts {
        for c in &centres {
            let d = [0, 1, 2].map(|i| c[i] - p[i]);
            if dot(&d, &d) < 0.0025 || cands.iter().any(|(e, _)| dist(e, &d) < 0.05) {
                continue;
            }
            let s = score(&d);
            if s > here && s >= least {
                cands.push((d, s));
            }
        }
    }
    cands.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    cands.iter().take(3).map(|(d, _)| [round(dot(x, d), 6), round(dot(y, d), 6)]).collect()
}

pub(super) fn dist(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum::<f64>().sqrt()
}

/// The body a cut was refused on where SolidCraft refuses it as sheet metal only (across a
/// bend, leaving walls not square to the sheet, ending inside a bend): the message's body name,
/// in backquotes.
pub(super) fn refused_on_sheet(msg: &str) -> Option<String> {
    // (not other cuts SolidCraft refuses on sheet metal, such as one along a bore)
    let sheet_only = ["not supported yet at a slant, on a roll or across a bend", "leaves walls that are not square to the sheet", "leave walls that are not square to the sheet", "cut a fold of a wall of the cut on", "can't be kept in the sheet yet"];
    if !sheet_only.iter().any(|s| msg.contains(s)) {
        return None;
    }
    let rest = msg.strip_prefix('`')?;
    Some(rest[..rest.find("`:")?].to_string())
}

/// The feature SolidCraft refused most often as not supported yet, and its message.
pub(super) fn refused_most(ctx: &Ctx) -> Option<String> {
    ctx.feats
        .iter()
        .filter_map(|f| {
            let (errs, _) = ctx.fails.get(&f.name)?;
            let (m, n) = errs.iter().filter(|(m, _)| m.contains("not supported yet")).max_by_key(|(m, n)| (**n, std::cmp::Reverse((*m).clone())))?;
            Some((*n, format!("{} ({}): refused {n}× ({m})", f.name, f.kind)))
        })
        .max_by_key(|(n, _)| *n)
        .map(|(_, s)| s)
}

/// How many rounds and chamfers a tree may leave out.
pub(super) const MAX_LEFT_OUT: usize = 3;

/// The round or chamfer the search got no further than because SolidCraft refused it every way it
/// was tried, and its message (`left_out::refusal`; another edge set may be no edge to round).
pub(super) fn refused_round(ctx: &Ctx) -> Option<(String, String)> {
    let f = ctx.feats.get(ctx.deepest).filter(|f| ["fillet", "chamfer"].contains(&f.kind.as_str()) && !f.full_round)?;
    let (errs, built) = ctx.fails.get(&f.name)?;
    if *built > 0 || ctx.left_out.iter().any(|x| x.0 == f.name) {
        return None;
    }
    let (m, _) = errs.iter().filter(|(m, _)| crate::left_out::refusal(m)).max_by_key(|(m, n)| (**n, std::cmp::Reverse((*m).clone())))?;
    Some((f.name.clone(), m.clone()))
}

/// The furthest feature the search got to, where no build matched, and what became of it: the
/// error SolidCraft gave it most often, or (where it built) that no build of it could still
/// become the part.
pub(super) fn stuck_at(ctx: &Ctx) -> Option<String> {
    let f = ctx.feats.get(ctx.deepest)?;
    let (errs, built) = ctx.fails.get(&f.name).cloned().unwrap_or_default();
    let top = errs.iter().max_by_key(|(m, n)| (**n, std::cmp::Reverse((*m).clone()))).map(|(m, n)| (m.clone(), *n));
    let why = match top {
        Some((m, n)) if built == 0 => format!("never builds ({n}×: {m})"),
        Some((m, n)) => format!("builds {built}×, but never as the part (refused {n}×: {m})"),
        None if built > 0 => format!("builds {built}×, but never as the part (outside its box, or too much or too little material for what follows)"),
        None => "never tried".to_string(),
    };
    Some(format!("{} ({}): {}", f.name, f.kind, why))
}
