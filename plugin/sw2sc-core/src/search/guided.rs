use super::*;

/// Try the candidates the file leaves open (sketch planes, revolve axes and sides, extrude
/// directions); the first design whose rebuild matches, or None.
pub(super) fn search(ctx: &mut Ctx, guided: bool) -> Option<Value> {
    let extr: Vec<String> = ctx.feats.iter().filter(|f| f.kind == "boss" || f.kind == "cut").map(|f| f.name.clone()).collect();
    let revs: Vec<String> = ctx.feats.iter().filter(|f| f.kind == "revolve" || f.kind == "revcut").map(|f| f.name.clone()).collect();
    let sk_list: Vec<(String, usize, Vec<usize>)> = ctx
        .feats
        .iter()
        .filter(|f| f.kind == "sketch")
        .map(|f| {
            let s = f.sketch.as_ref().unwrap();
            // (a sketched bend's sketch takes its plane as the bend is made: the one whose line
            // lies on the sheet)
            let folded = ctx.feats.iter().any(|x| x.kind == "sheetfold" && x.profile.as_deref() == Some(f.name.as_str()));
            (f.name.clone(), if folded { s.planes.len().min(1) } else { s.planes.len() }, s.alt_centres.keys().copied().collect())
        })
        .collect();
    let rev_opts: Vec<Vec<(usize, i64)>> = revs
        .iter()
        .map(|r| {
            let f = ctx.by_fname(r).unwrap();
            let sk = ctx.by_fname(f.profile.as_deref().unwrap_or("")).and_then(|s| s.sketch.as_ref());
            let n = sk.map_or(0, |s| design::revolve_axis_options(s).len()).min(8);
            (0..n).flat_map(|a| [(a, 1), (a, -1)]).collect()
        })
        .collect();
    // arcs whose centre the file leaves open: none turned first, then each sketch's alone, then all
    let alts: Vec<&(String, usize, Vec<usize>)> = sk_list.iter().filter(|s| !s.2.is_empty()).collect();
    let mut arc_opts: Vec<Vec<(String, Vec<usize>)>> = vec![vec![]];
    for s in &alts {
        arc_opts.push(vec![(format!("arcs:{}", s.0), s.2.clone())]);
        if s.2.len() > 1 {
            for n in &s.2 {
                arc_opts.push(vec![(format!("arcs:{}", s.0), vec![*n])]);
            }
        }
    }
    if alts.len() > 1 {
        arc_opts.push(alts.iter().map(|s| (format!("arcs:{}", s.0), s.2.clone())).collect());
    }
    // every part is built in sequence (see the Python): plain extrude-and-cut parts used to try
    // direction sets only, and missed a boss read as a cut, starts from a face, stray loops
    let seq = true;
    let options = ["positive", "negative", "symmetric"];
    let mut tries = 0usize;
    let mut done: HashSet<String> = HashSet::new();
    let mut stuck: Vec<Stuck> = Vec::new();
    // each sketch's planes, those that put its points inside the part's box first (a sketch on a
    // face of the part lies on the part; a cut's outline may reach past it, so it only orders)
    let rbox = ctx.rf.as_ref().and_then(|r| r.lo.zip(r.hi));
    if ctx.feats.iter().any(|f| f.kind == "sheettab" || f.sketch.as_ref().is_some_and(|s| s.planes.len() > 1 && !s.lines.is_empty())) {
        load_ref_edges(ctx);
    }
    let next_sketches: HashSet<String> = ctx.feats.iter()
        .filter(|f| matches!(f.kind.as_str(), "boss" | "cut") && f.end_type == Some(2))
        .filter_map(|f| f.profile.clone()).collect();
    if ctx.ref_planes.is_none() && ctx.feats.iter().any(|f| next_sketches.contains(&f.name)
        && f.sketch.as_ref().is_some_and(|s| s.planes.len() > 1)) {
        let reference = ctx.reference.clone();
        ctx.ref_planes = Some(flat_planes(ctx.ev, &reference));
    }
    // the part's own round faces, where an extruded sketch has circles or arcs on more than one plane
    if ctx.ref_faces.is_none() && ctx.feats.iter().any(|f| f.sketch.as_ref().is_some_and(|s| s.planes.len() > 1 && !(s.circles.is_empty() && s.arcs.is_empty()))) {
        let reference = ctx.reference.clone();
        ctx.ref_faces = Some(fillets::body_faces(&reference, ctx.ev));
    }
    let plane_orders: Vec<Vec<usize>> = sk_list
        .iter()
        .map(|(name, n, _)| {
            let sk = ctx.by_fname(name).and_then(|f| f.sketch.as_ref()).unwrap();
            // (the points the file keeps for relations only, no curve through them, aren't counted:
            // one may lie far off the part)
            let pts = drawn_points(sk);
            // (how many points lie outside, then how far in all, to the next mm: a cut's outline
            // that reaches past the part on every plane is nearest it on its own)
            let outside = |k: usize| -> (usize, i64) {
                let Some(rf) = ctx.rf.as_ref() else { return (0, 0) };
                let (Some(lo), Some(hi)) = (rf.lo, rf.hi) else { return (0, 0) };
                // (two sketches of one name: the one found may have fewer planes)
                let Some(&(([x, y, _], t), _)) = sk.planes.get(k) else { return (usize::MAX, 0) };
                let tol = REL * (0..3).map(|i| hi[i] - lo[i]).fold(f64::NEG_INFINITY, f64::max).max(1.0) + 1e-6;
                let mut count = 0;
                let mut far = 0.0;
                for (u, v) in &pts {
                    let w = [0, 1, 2].map(|i| (t[i] + u * x[i] + v * y[i]) * 1000.0);
                    let past: f64 = (0..3).map(|i| (lo[i] - tol - w[i]).max(0.0) + (w[i] - hi[i] - tol).max(0.0)).sum();
                    if past > 0.0 {
                        count += 1;
                        far += past;
                    }
                }
                (count, far.round() as i64)
            };
            // a hole placed on a 3D sketch's points is drilled square to the plane the search gives
            // that sketch: the plane whose normal leaves its points on the part's outside along it
            // (the face the hole wizard put them on) first, to the next 0.1 mm
            let hole_sketch = ctx.feats.iter().any(|f| f.kind == "hole" && f.profile.as_deref() == Some(name.as_str()));
            let off_face = |k: usize| -> i64 {
                if !hole_sketch {
                    return 0;
                }
                let Some(rf) = ctx.rf.as_ref() else { return 0 };
                let (Some(lo), Some(hi)) = (rf.lo, rf.hi) else { return 0 };
                let Some(&(([x, y, _], t), _)) = sk.planes.get(k) else { return 0 };
                let nrm = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
                // the box's extent along the normal
                let (mut a, mut b) = (0.0, 0.0);
                for i in 0..3 {
                    let (p, q) = (lo[i] * nrm[i], hi[i] * nrm[i]);
                    a += p.min(q);
                    b += p.max(q);
                }
                let mut far = 0.0;
                for (u, v) in sk.points.values() {
                    let s: f64 = (0..3).map(|i| (t[i] + u * x[i] + v * y[i]) * 1000.0 * nrm[i]).sum();
                    far += (s - a).abs().min((b - s).abs());
                }
                (far * 10.0).round() as i64
            };
            // a sheet's plate in a part with sketched bends: the flat sheet reaches past the folded
            // part's box on every plane, but its faces are where the bends' sketches lie (on one
            // of their planes): those planes first
            let thick = ctx.feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm).unwrap_or(0.0) / 1000.0;
            let plate = ctx.feats.iter().any(|x| x.kind == "sheetbase" && x.profile.as_deref() == Some(name.as_str()));
            let folds: Vec<([f64; 3], f64)> = if plate {
                ctx.feats
                    .iter()
                    .filter(|x| x.kind == "sheetfold")
                    .filter_map(|x| ctx.by_fname(x.profile.as_deref().unwrap_or("")).and_then(|s| s.sketch.as_ref()))
                    .flat_map(|s| {
                        // (only the planes that put the bend's line inside the part: it lies on it)
                        let line: Vec<(f64, f64)> = (0..s.lines.len()).find(|n| !s.construction.contains(n)).map_or(vec![], |n| vec![s.points[&s.lines[n].0], s.points[&s.lines[n].1]]);
                        s.planes
                            .iter()
                            .filter(move |(([x, y, _], t), _)| {
                                let Some((lo, hi)) = rbox else { return true };
                                let tol = REL * (0..3).map(|i| hi[i] - lo[i]).fold(f64::NEG_INFINITY, f64::max).max(1.0) + 1e-6;
                                line.iter().all(|(u, v)| (0..3).all(|i| {
                                    let w = (t[i] + u * x[i] + v * y[i]) * 1000.0;
                                    w > lo[i] - tol && w < hi[i] + tol
                                }))
                            })
                            .map(|(([_, _, nn], t), _)| (*nn, nn[0] * t[0] + nn[1] * t[1] + nn[2] * t[2]))
                            .collect::<Vec<_>>()
                    })
                    .collect()
            } else {
                vec![]
            };
            let on_fold = |k: usize| -> usize {
                let Some(&(([_, _, nn], t), _)) = sk.planes.get(k) else { return 1 };
                let d = nn[0] * t[0] + nn[1] * t[1] + nn[2] * t[2];
                let hit = folds.iter().any(|(m, e)| {
                    let dot = nn[0] * m[0] + nn[1] * m[1] + nn[2] * m[2];
                    dot.abs() > 1.0 - 1e-9 && [0.0, thick, -thick].iter().any(|s| (dot.signum() * e - d - s).abs() < 1e-7)
                });
                usize::from(!folds.is_empty() && !hit)
            };
            // a tab's outline lies inside the part turned half round too: the plane that puts more
            // of it along the part's own edges first
            let tab = ctx.feats.iter().any(|x| x.kind == "sheettab" && x.profile.as_deref() == Some(name.as_str()));
            let off_edges = |k: usize| -> i64 {
                match (sk.planes.get(k), &ctx.ref_edges) {
                    (Some((p, _)), Some(e)) if tab => -(along_edges(sk, p, e).round() as i64),
                    _ => 0,
                }
            };
            let mut ks: Vec<usize> = (0..*n).collect();
            // (planes turned half round, see `half_turned_planes`, after all the file gives where
            // one of those keeps most of the sketch's points on the part: a cut's outline may
            // reach past the part on the right one; first where every one puts most beside it)
            let is_turned = |k: usize| sk.planes.get(k).is_some_and(|(_, how)| how.ends_with(TURNED));
            let beside = (0..*n).filter(|k| !is_turned(*k)).map(|k| outside(k).0).min().is_some_and(|c| 2 * c > pts.len());
            // (and the face the sketch is on turned, where that face as read puts all its points
            // beside the part and turned at most a quarter of them (a construction point may
            // reach past it): the face's axes run the other way, whatever another plane read for
            // it does)
            let face = |k: usize| sk.planes.get(k).is_some_and(|(_, how)| how.contains("face the sketch is on"));
            let face_turned = |k: usize| {
                let Some((_, how)) = sk.planes.get(k) else { return false };
                let base = how.trim_end_matches(TURNED);
                face(k) && 4 * outside(k).0 <= pts.len() && (0..*n).any(|j| !is_turned(j) && sk.planes.get(j).is_some_and(|(_, h)| h == base) && outside(j).0 == pts.len())
            };
            let turned = |k: usize| is_turned(k) && !beside && !face_turned(k);
            let aligned = |k: usize| match (sk.planes.get(k), &ctx.ref_edges) {
                (Some((p, _)), Some(e)) if !tab && !hole_sketch => edge_alignment_rank(sk, p, e),
                _ => 0,
            };
            // (a cut's outline may well reach past the part, so where enough of its lines lie
            // along the part's own edges, those say more than its points beside it)
            let users: Vec<&Feature> = ctx.feats.iter().filter(|f| f.kind != "sketch" && f.profile.as_deref() == Some(name.as_str())).collect();
            let cut_only = !users.is_empty() && users.iter().all(|f| f.kind == "cut" && f.alt_kind.is_none());
            let on_edges = |k: usize| -> i64 {
                let rank = aligned(k);
                if cut_only && -rank as f64 >= along_whole(sk) { rank } else { 0 }
            };
            // (before that, a cut's points on the part's own corners: most of them there is surer
            // than lines along edges, which a part's mirrored side often has too)
            let on_corners = |k: usize| -> i64 {
                match (sk.planes.get(k), &ctx.ref_edges) {
                    (Some((p, _)), Some(e)) if cut_only => {
                        let hits = corner_hits(&pts, p, e);
                        if hits >= 4 && 2 * hits >= pts.len() && along_edges(sk, &sk.planes[k].0, e) > 0.0 { -(hits as i64) } else { 0 }
                    }
                    _ => 0,
                }
            };
            let center_rank = |k: usize| !sk.planes.get(k).is_some_and(|(frame, _)| first_extrude_plane_matches(ctx.feats, name, frame));
            // (a sketch on an offset plane lies where no face need be)
            let unsupported = |k: usize| next_sketches.contains(name) && !sk.planes[k].1.ends_with("(on the offset plane)") && ctx.ref_planes.as_ref().is_some_and(|planes|
                !planes.is_empty() && !plane_has_reference_support(&sk.planes[k].0, planes));
            // circles and arcs drawn where the part has a round face of that size about their axis
            let extruded = users.iter().any(|f| matches!(f.kind.as_str(), "boss" | "cut"));
            let off_rounds = |k: usize| -> i64 {
                match (sk.planes.get(k), &ctx.ref_faces) {
                    (Some((p, _)), Some(faces)) if extruded => -(on_rounds(sk, p, faces) as i64),
                    _ => 0,
                }
            };
            // the ends of an extrusion's own depth say which plane it starts from
            let unrecorded = |k: usize| extrudeends::depth_misfit(ctx.feats, name, &sk.planes[k].0);
            // (the sketch's own transform before what was worked out from its plane)
            let worked_out = |k: usize| sk.planes.get(k).is_none_or(|(_, how)| how != SKETCH_TRANSFORM);
            ks.sort_by_cached_key(|k| ((unrecorded(*k), unsupported(*k)), worked_out(*k), turned(*k), on_fold(*k), center_rank(*k), end_face_plane_rank(ctx.feats, name, &sk.planes[*k].1), (off_rounds(*k), on_corners(*k), on_edges(*k)), outside(*k), off_edges(*k), off_face(*k), aligned(*k),
                if guided { plane_source_rank(&sk.planes[*k].1) } else { 0 })); // stable
            ks
        })
        .collect();
    let mut plane_sets = PlaneSets::new(&plane_orders, guided);
    let rev_sizes: Vec<usize> = rev_opts.iter().map(|o| o.len()).collect();

    // built in sequence, each extrude's direction is chosen as it is built: one set is enough
    let dir_sets: Vec<Vec<usize>> = if seq { vec![vec![0; extr.len()]] } else { Product::new(vec![3; extr.len()]).collect() };
    while let Some(pc) = plane_sets.next() {
        let pc = &pc;
        // the last sketch whose frame has to change for any of the arc and revolve choices to get
        // further than these did; None where one got through
        let mut all_stuck = Some(None::<usize>);
        for ac in &arc_opts {
            let mut revolve_sets = Product::new(rev_sizes.clone());
            while let Some(rc) = revolve_sets.next() {
                let rc = &rc;
                for dc in &dir_sets {
                    if ctx.late() {
                        return None;
                    }
                    let key = format!("{pc:?}|{ac:?}|{rc:?}");
                    if seq && done.contains(&key) {
                        continue; // directions are chosen in sequence: once per plane/arc/revolve choice
                    }
                    if let Some(s) = stuck.iter().find(|s| s.holds(pc, ac, rc)) {
                        all_stuck = all_stuck.map(|k| k.max(s.last_frame()));
                        revolve_sets.skip_past(s.revolves.last().map(|x| x.0));
                        continue;
                    }
                    tries += 1;
                    if tries > MAX_TRIES {
                        return None;
                    }
                    let mut choices: Choices = HashMap::new();
                    for (k, v) in ac {
                        choices.insert(k.clone(), json!(v));
                    }
                    for (f, c) in extr.iter().zip(dc) {
                        choices.insert(f.clone(), json!([options[*c], null]));
                    }
                    for ((f, i), opts) in revs.iter().zip(rc).zip(&rev_opts) {
                        let (a, s) = opts[*i];
                        choices.insert(f.clone(), json!([a, s]));
                    }
                    ctx.planes = sk_list.iter().zip(pc).map(|(s, i)| (s.0.clone(), *i)).collect();
                    let mut found: Option<Value> = None;
                    let mut count = tries;
                    let mut sink = |c: &mut Ctx, d: Value| -> bool {
                        if c.judge(&d) {
                            found = Some(c.instead.take().unwrap_or(d));
                            return true;
                        }
                        count += 1;
                        count > MAX_TRIES
                    };
                    if seq {
                        done.insert(key);
                        ctx.reach = None;
                        sequential(ctx, &choices, &mut sink);
                        let reached = ctx.reach.take();
                        match reached.filter(|&at| at < ctx.feats.len()) {
                            Some(at) if !ctx.late() => {
                                // (its own profile's frame and its own axis with those before it)
                                let before: HashSet<&str> = ctx.feats[..=at].iter().map(|x| x.name.as_str()).collect();
                                let s = Stuck {
                                    arcs: alts.iter().filter(|s| before.contains(s.0.as_str())).map(|s| {
                                        let key = format!("arcs:{}", s.0);
                                        let turned = arcs_of(ac, &key).cloned();
                                        (key, turned)
                                    }).collect(),
                                    frames: sk_list.iter().enumerate().filter(|(_, s)| before.contains(s.0.as_str())).map(|(j, _)| (j, pc[j])).collect(),
                                    revolves: revs.iter().enumerate().filter(|(_, r)| before.contains(r.as_str())).map(|(j, _)| (j, rc[j])).collect(),
                                };
                                all_stuck = all_stuck.map(|k| k.max(s.last_frame()));
                                revolve_sets.skip_past(s.revolves.last().map(|x| x.0));
                                stuck.push(s);
                            }
                            _ => all_stuck = None,
                        }
                    } else {
                        with_fillets(ctx, &choices, &Picks::new(), &mut sink);
                    }
                    tries = count;
                    if found.is_some() {
                        return found;
                    }
                    if tries > MAX_TRIES {
                        return None;
                    }
                }
            }
        }
        if let Some(k) = all_stuck {
            plane_sets.skip_past(k);
        }
    }
    None
}

/// The curves of the sketch's loops that reach past the part's box, the sketch on `plane`.
pub(super) fn outside_loops(sk: &crate::features::Sketch, plane: &crate::features::Frame, rf: Option<&Eval>) -> Vec<String> {
    let Some(rf) = rf else { return vec![] };
    let (Some(rlo), Some(rhi)) = (rf.lo, rf.hi) else { return vec![] };
    let ([ax, ay, _n], t) = *plane;
    let tol = REL * (0..3).map(|k| rhi[k] - rlo[k]).fold(f64::NEG_INFINITY, f64::max).max(1.0) + 1e-6;
    let mut out_ids: Vec<String> = Vec::new();
    for (ids, poly) in design::loops(sk) {
        for &(u, v) in &poly {
            let w = [0, 1, 2].map(|k| (t[k] + u * ax[k] + v * ay[k]) * 1000.0);
            if (0..3).any(|k| w[k] < rlo[k] - tol || w[k] > rhi[k] + tol) {
                out_ids.extend(ids.iter().cloned());
                break;
            }
        }
    }
    out_ids.sort();
    out_ids.dedup();
    out_ids
}

/// Alternative disk profiles for a sketch of concentric circles. The default
/// nesting uses the outer disk. A feature may instead select an inner disk,
/// with the other circles excluded from that feature's profile.
pub(super) fn nested_circle_drops(sk: &Sketch) -> Vec<Vec<String>> {
    if sk.lines.iter().enumerate().any(|(i, _)| !sk.construction.contains(&i))
        || sk.arcs.iter().enumerate().any(|(i, _)| !sk.arc_construction.contains(&i) && !sk.construction_arcs.contains(&i))
        || !sk.ellipses.is_empty() || !sk.conics.is_empty() || !sk.splines.is_empty() {
        return vec![];
    }
    let mut circles = Vec::new();
    for (i, &(id, r)) in sk.circles.iter().enumerate() {
        if sk.construction_circles.contains(&i) { continue; }
        let Some(&p) = sk.points.get(&id) else { return vec![] };
        circles.push((i, p, r));
    }
    if !(2..=4).contains(&circles.len())
        || circles.iter().any(|(_, p, r)| !r.is_finite() || *r <= 0.0 || (p.0 - circles[0].1.0).hypot(p.1 - circles[0].1.1) > 1e-9
            || !p.0.is_finite() || !p.1.is_finite()) {
        return vec![];
    }
    let mut by_radius = circles.clone();
    by_radius.sort_by(|a, b| a.2.total_cmp(&b.2));
    if by_radius.windows(2).any(|w| w[1].2 - w[0].2 <= 1e-9) {
        return vec![];
    }
    // With three or more rings the default includes alternating regions, so
    // the outer disk alone is also a distinct candidate.
    let count = if by_radius.len() == 2 { 1 } else { by_radius.len() };
    by_radius.iter().take(count).map(|(keep, _, _)| {
        circles.iter().filter(|(i, _, _)| i != keep).map(|(i, _, _)| format!("c{}", i + 1)).collect()
    }).collect()
}

/// A saved feature can select the interior contour of a nested sketch. Try each
/// distinct boundary alone when the file has no explicit contour selection.
pub(super) fn nested_loop_drops(sk: &Sketch) -> Vec<Vec<String>> {
    let loops = design::loops(sk);
    if !(2..=4).contains(&loops.len()) { return vec![]; }
    if !loops.iter().enumerate().any(|(i, (_, p))| loops.iter().enumerate().any(|(j, (_, q))|
        i != j
        // (most of it, not its first point alone: a circle inscribed in a square touches it there)
        && p.iter().filter(|&&v| design::inside(v, q)).count() * 2 > p.len())) { return vec![]; }
    let mut ids = HashSet::new();
    if loops.iter().flat_map(|(curves, _)| curves).any(|c| !ids.insert(c.clone())) { return vec![]; }
    loops.iter().enumerate().map(|(keep, _)| loops.iter().enumerate()
        .filter(|(i, _)| *i != keep).flat_map(|(_, (curves, _))| curves.iter().cloned()).collect()).collect()
}

/// The loop around all the others, to be left out: a sketch that repeats the part's own outline
/// round what it cuts (a plate's lettered pocket, leaving its rim).
pub(super) fn outer_loop_drop(sk: &Sketch) -> Option<Vec<String>> {
    let loops = design::loops(sk);
    if loops.len() < 3 { return None; }
    let holds = |q: &[(f64, f64)], p: &[(f64, f64)]| p.iter().filter(|&&v| design::inside(v, q)).count() * 2 > p.len();
    let outer = (0..loops.len()).find(|&i| (0..loops.len()).all(|j| i == j || holds(&loops[i].1, &loops[j].1)))?;
    Some(loops[outer].0.clone())
}

/// Disks crossing separate straight-line contours. Such contours cannot be
/// classified as nested from a single test point.
pub(super) fn overlapping_circle_drops(sk: &Sketch) -> Vec<(usize, Vec<String>)> {
    if sk.circles.is_empty() || sk.lines.is_empty() || sk.circles.len() > 4 || sk.lines.len() > 128 {
        return vec![];
    }
    let loops = design::loops(sk);
    if !(2..=4).contains(&loops.len()) { return vec![]; }
    let mut out = Vec::new();
    for (i, (curves, _)) in loops.iter().enumerate() {
        if curves.len() != 1 { continue; }
        let Some(c) = curves[0].strip_prefix('c').and_then(|s| s.parse::<usize>().ok()).and_then(|n| n.checked_sub(1)) else { continue };
        let Some(&(pid, radius)) = sk.circles.get(c) else { continue };
        let Some(&(cx, cy)) = sk.points.get(&pid) else { continue };
        if !radius.is_finite() || radius <= 0.0 { continue; }
        let others: Vec<_> = loops.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, (cs, _))| cs).collect();
        let line_index = |s: &str| s.strip_prefix('l').and_then(|v| v.parse::<usize>().ok()).and_then(|n| n.checked_sub(1));
        if !others.iter().all(|cs| !cs.is_empty() && cs.iter().all(|s| line_index(s).is_some())) { continue; }
        let crosses = |s: &str| {
            let Some(&(a, b)) = line_index(s).and_then(|n| sk.lines.get(n)) else { return false };
            let (Some(&(ax, ay)), Some(&(bx, by))) = (sk.points.get(&a), sk.points.get(&b)) else { return false };
            let (dx, dy) = (bx - ax, by - ay);
            let len2 = dx * dx + dy * dy;
            if len2 == 0.0 { return false; }
            let t = (((cx - ax) * dx + (cy - ay) * dy) / len2).clamp(0.0, 1.0);
            let nearest = (ax + t * dx - cx).hypot(ay + t * dy - cy);
            let farthest = (ax - cx).hypot(ay - cy).max((bx - cx).hypot(by - cy));
            nearest < radius - 1e-9 && farthest > radius + 1e-9
        };
        if others.iter().any(|cs| cs.iter().any(|s| crosses(s))) {
            out.push((c, others.iter().flat_map(|cs| cs.iter().cloned()).collect()));
        }
    }
    out
}

/// Order crossing disks using curved edges on the reference solid. This only
/// changes the order of alternatives, and requires a unique supported disk.
pub(super) fn supported_circle_drop(
    sk: &Sketch, frame: &crate::features::Frame, edges: &[([f64; 3], [f64; 3], [f64; 3])],
    lengths: &[Option<f64>],
) -> Option<Vec<String>> {
    if edges.is_empty() { return None; }
    let ([x, y, normal], origin) = frame;
    if (dot(normal, normal) - 1.0).abs() > 1e-6 { return None; }
    let mut supported = Vec::new();
    for (c, drop) in overlapping_circle_drops(sk) {
        let (pid, radius) = sk.circles[c];
        let &(u, v) = sk.points.get(&pid)?;
        let center = [0, 1, 2].map(|j| (origin[j] + u * x[j] + v * y[j]) * 1000.0);
        let radius = radius * 1000.0;
        let matched = edges.iter().enumerate().any(|(i, (a, b, mid))| {
            if ![a, b, mid].iter().all(|p| p.iter().all(|v| v.is_finite())) { return false; }
            if dist(a, b) < 0.01 {
                // Closed rims have coincident endpoints. Require an antipodal
                // midpoint and a length agreeing with the circumference.
                let Some(length) = lengths.get(i).copied().flatten().filter(|v| v.is_finite()) else { return false; };
                if (length - 2.0 * std::f64::consts::PI * radius).abs() > 0.001_f64.max(radius * 1e-6) { return false; }
                let va = [0, 1, 2].map(|j| a[j] - center[j]);
                let vm = [0, 1, 2].map(|j| mid[j] - center[j]);
                let ha = dot(&va, normal);
                let hm = dot(&vm, normal);
                if (ha - hm).abs() >= 0.001
                    || dist(&[0, 1, 2].map(|j| va[j] + vm[j]), &[0, 1, 2].map(|j| 2.0 * ha * normal[j])) >= 0.001 {
                    return false;
                }
            } else if dist(mid, &[0, 1, 2].map(|j| (a[j] + b[j]) / 2.0)) < 0.001 { return false; }
            let mut axial = Vec::new();
            let mut radial = Vec::new();
            for p in [a, b, mid] {
                let w = [0, 1, 2].map(|j| p[j] - center[j]);
                let h = dot(&w, normal);
                axial.push(h);
                radial.push((dot(&w, &w) - h * h).max(0.0).sqrt());
            }
            let lo = axial.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = axial.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            hi - lo < 0.001 && radial.iter().all(|r| (r - radius).abs() < 0.001)
        });
        if matched { supported.push(drop); }
    }
    if supported.len() == 1 { supported.pop() } else { None }
}

/// Of the arcs whose way round the file doesn't settle, those the part's own edges show the other
/// way round: an edge level with the sketch runs on the arc's circle at some height, and only
/// beside the arc as drawn. An arc with edges both ways or none keeps its way.
pub(super) fn turned_arcs(sk: &Sketch, plane: &crate::features::Frame, short: &[usize], edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> Vec<usize> {
    let ([x, y, normal], t) = plane;
    let full = 2.0 * std::f64::consts::PI;
    short.iter().copied().filter(|&n| {
        let (from, to) = design::arc_ends_at(sk, n);
        let (Some(c), Some(a), Some(b)) = (sk.points.get(&sk.arcs[n].2), sk.points.get(&from), sk.points.get(&to)) else { return false };
        let (radius, start) = ((a.0 - c.0).hypot(a.1 - c.1) * 1000.0, (a.1 - c.1).atan2(a.0 - c.0));
        let sweep = ((b.1 - c.1).atan2(b.0 - c.0) - start).rem_euclid(full);
        if radius < 1e-3 {
            return false;
        }
        let slack = 0.02 / radius;
        let centre = [0, 1, 2].map(|i| (t[i] + c.0 * x[i] + c.1 * y[i]) * 1000.0);
        let (mut on, mut beside) = (0, 0);
        for (p, q, m) in edges {
            let at = [p, q, m].map(|w| {
                let d = [0, 1, 2].map(|i| w[i] - centre[i]);
                (dot(&d, x), dot(&d, y), dot(&d, normal))
            });
            if at.iter().any(|w| (w.0.hypot(w.1) - radius).abs() > 0.02 || (w.2 - at[0].2).abs() > 0.02) {
                continue;
            }
            for (u, v, _) in at {
                let turn = (v.atan2(u) - start).rem_euclid(full);
                on += usize::from(turn > slack && turn < sweep - slack);
                beside += usize::from(turn > sweep + slack && turn < full - slack);
            }
        }
        on == 0 && beside > 0
    }).collect()
}

/// How much of a sketch's outline, moved `height` mm along its normal, lies on the part's own
/// edges (mm; an arc or circle by the chords of the edges on it).
pub(super) fn outline_on_edges(sk: &Sketch, plane: &crate::features::Frame, height: f64, edges: &[([f64; 3], [f64; 3], [f64; 3])]) -> f64 {
    let ([x, y, normal], t) = *plane;
    let at = ([x, y, normal], [0, 1, 2].map(|i| t[i] + height / 1000.0 * normal[i]));
    let mut total = along_edges(sk, &at, edges);
    let arcs = sk.arcs.iter().enumerate().filter(|(n, _)| !sk.construction_arcs.contains(n) && !sk.arc_construction.contains(n)).filter_map(|(_, &(a, _, c))| {
        let (p, q) = (sk.points.get(&a)?, sk.points.get(&c)?);
        Some((*q, (p.0 - q.0).hypot(p.1 - q.1)))
    });
    let circles = sk.circles.iter().enumerate().filter(|(n, _)| !sk.construction_circles.contains(n)).filter_map(|(_, &(c, r))| Some((*sk.points.get(&c)?, r)));
    for (c, r) in arcs.chain(circles) {
        let centre = [0, 1, 2].map(|i| (at.1[i] + c.0 * x[i] + c.1 * y[i]) * 1000.0);
        for (p, q, m) in edges {
            let on = [p, q, m].iter().all(|w| {
                let d = [0, 1, 2].map(|i| w[i] - centre[i]);
                dot(&d, &normal).abs() < 0.02 && (dot(&d, &x).hypot(dot(&d, &y)) - r * 1000.0).abs() < 0.02
            });
            if on {
                total += dist(p, m) + dist(m, q);
            }
        }
    }
    total
}

/// How far (mm) the loops of a sketch reach past the part's box at most (0 inside it).
/// Try the recorded short arcs before the alternative long sweeps. The caller may further
/// demote a sweep that extends beyond the reference's box.
/// Of the arcs whose way round is open, those their records draw the long way.
pub(super) fn recorded_long(sk: &Sketch, short: &[usize]) -> Vec<usize> {
    short.iter().copied().filter(|&n| {
        let (from, to) = design::arc_ends_at(sk, n);
        sk.arc_senses.contains(&(to, from, sk.arcs[n].2))
    }).collect()
}

pub(super) fn arc_orders(short: &[usize]) -> Vec<Option<Vec<usize>>> {
    let mut out = vec![None];
    if !short.is_empty() {
        out.push(Some(short.to_vec()));
        if (2..=4).contains(&short.len()) {
            out.extend(short.iter().map(|n| Some(vec![*n])));
        }
    }
    out
}

pub(super) fn past_box(sk: &crate::features::Sketch, plane: &crate::features::Frame, rf: Option<&Eval>) -> f64 {
    let Some((rlo, rhi)) = rf.and_then(|rf| Some((rf.lo?, rf.hi?))) else { return 0.0 };
    let ([ax, ay, _n], t) = *plane;
    let mut most = 0.0_f64;
    for (_, poly) in design::loops(sk) {
        for &(u, v) in &poly {
            let w = [0, 1, 2].map(|k| (t[k] + u * ax[k] + v * ay[k]) * 1000.0);
            for k in 0..3 {
                most = most.max(rlo[k] - w[k]).max(w[k] - rhi[k]);
            }
        }
    }
    most
}

pub(super) fn flips_for(f: &Feature, tol: f64) -> Vec<bool> {
    if f.kind == "chamfer" && (f.chamfer_mm2.is_some() || f.chamfer_deg.is_some_and(|a| (a - 45.0).abs() > tol)) {
        vec![false, true]
    } else {
        vec![false]
    }
}

/// The ways a round or chamfer is written on the edges found, as (flipped, by its angle). A
/// chamfer SolidWorks gives as a distance and 45 degrees is the same as two equal distances
/// between flat faces at right angles, and not on a curved face: there the distance and angle are
/// tried too, from either face.
pub(super) fn ways_for(f: &Feature, tol: f64) -> Vec<(bool, bool)> {
    let mut ways: Vec<(bool, bool)> = flips_for(f, tol).into_iter().map(|flip| (flip, false)).collect();
    if f.kind == "chamfer" && f.chamfer_dim2 == ANGLE_RECORDED && f.chamfer_deg.is_some_and(|a| (a - 45.0).abs() <= 1e-9) {
        // (first: it is what SolidWorks was given)
        ways.splice(0..0, [(false, true), (true, true)]);
    }
    ways
}
