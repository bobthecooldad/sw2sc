use super::*;

/// Why regions are left out where the sketch lacks one of their curves.
pub(super) const NO_CURVE: &str = "a region has a curve the sketch does not";

/// The box round a region's curves, each taken whole.
pub(super) fn extent(sk: &Sketch, region: &Region) -> [f64; 4] {
    let mut out = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut add = |x: f64, y: f64, r: f64| {
        out = [out[0].min(x - r), out[1].min(y - r), out[2].max(x + r), out[3].max(y + r)];
    };
    for (id, _) in region.iter().filter(|(id, _)| !id.starts_with('?')) {
        let n = id[1..].parse::<usize>().unwrap_or(1) - 1;
        match id.as_bytes()[0] {
            b'c' => { let (m, r) = sk.circles[n]; let p = sk.points[&m]; add(p.0, p.1, r); }
            b'l' => for pid in [sk.lines[n].0, sk.lines[n].1] { let p = sk.points[&pid]; add(p.0, p.1, 0.0); },
            b's' => for (x, y) in crate::features::splines::outline(sk, n) { add(x, y, 0.0); },
            _ => {
                let (a, c) = design::arc_ends_at(sk, n);
                let (m, a, c) = (sk.points[&sk.arcs[n].2], sk.points[&a], sk.points[&c]);
                add(a.0, a.1, 0.0);
                add(c.0, c.1, 0.0);
                // where it goes furthest out between its ends
                let (r, first) = (dist(a, m), (a.1 - m.1).atan2(a.0 - m.0));
                let turn = |to: f64| (to - first).rem_euclid(std::f64::consts::TAU);
                let sweep = turn((c.1 - m.1).atan2(c.0 - m.0));
                for (k, (dx, dy)) in [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)].into_iter().enumerate() {
                    if turn(k as f64 * std::f64::consts::FRAC_PI_2) < sweep {
                        add(m.0 + r * dx, m.1 + r * dy, 0.0);
                    }
                }
            }
        }
    }
    out
}

/// (The sketch, the outline of each region), or why not. `source` is the sketch the record names
/// and `own` the one the extrude has, where a sketch used twice was read as two. The sketch comes
/// back with any curve the regions need that the handles did not give, and with none of them
/// construction: a region of the record is bounded by it. A region's inner outlines are left out:
/// SolidCraft takes what lies inside a region as its holes. `picked` are the outlines picked
/// whole besides, by their curves. An empty reason where they are all the sketch has.
pub(super) fn picked_regions(b: &[u8], source: &Sketch, start: usize, contours: &[Vec<Edge>], own: &Sketch, picked: &[Vec<u32>], bounds: &[[f64; 4]]) -> Result<(Sketch, Vec<Region>), String> {
    let mut sk = own.clone();
    let (points, by_number) = numbered(b, start, source.end);
    let sides = side_classes(b, contours);
    let contours: Vec<Vec<Edge>> = contours.iter().map(|edges| with_closing_edge(edges).unwrap_or_else(|| edges.clone())).collect();
    let mut curves: BTreeMap<u32, (char, usize, bool)> = BTreeMap::new();
    for edge in contours.iter().flatten() {
        if curves.contains_key(&edge.2) {
            continue;
        }
        let Some((record, got)) = by_number.get(&edge.2).and_then(|x| one_curve(&mut sk, x, &points)) else {
            // (an edge of the body the sketch lies on, or a curve drawn again since)
            curves.insert(edge.2, ('?', edge.2 as usize, true));
            continue;
        };
        curves.insert(edge.2, got);
        match got.0 {
            'l' => { sk.construction.remove(&got.1); }
            'c' => { sk.construction_circles.remove(&got.1); }
            's' => { sk.construction_splines.remove(&got.1); }
            _ => {
                sk.construction_arcs.remove(&got.1);
                sk.arc_construction.remove(&got.1);
                // the way round it is drawn
                let first = arc_start(&sk, got.1, &record, &points);
                sk.arc_starts.insert(got.1, first);
            }
        }
    }
    let mut out = Vec::new();
    for (k, edges) in contours.iter().enumerate() {
        let runs = rings(edges).ok_or("a region's edges do not close")?;
        let mut outlines: Vec<Region> = Vec::new();
        for run in runs {
            let mut outline: Region = Vec::new();
            for edge in run {
                let (kind, n, along) = curves[&edge.2];
                let left = sides.iter().find(|(c, _)| *c == edge.3).map(|(_, side)| (*side == "left") == along);
                // (of a curve the sketch does not have, the side of its record, whichever way that runs)
                let side = left.filter(|_| kind != 's').map(|left| match (kind, left) {
                    ('l' | '?', true) => "left",
                    ('l' | '?', false) => "right",
                    (_, true) => "inside",
                    (_, false) => "outside",
                });
                let item = (if kind == '?' { format!("?{n}") } else { format!("{kind}{}", n + 1) }, side);
                if outline.last().is_none_or(|x| *x != item && !(kind == '?' && x.0 == item.0)) {
                    outline.push(item);
                }
            }
            if outline.len() > 1 && (outline.first() == outline.last() || outline[0].0.starts_with('?') && outline[0].0 == outline[outline.len() - 1].0) {
                outline.pop();
            }
            outlines.push(outline);
        }
        let edges = |r: &Region| r.iter().filter(|(id, _)| id.starts_with('?')).count();
        // (the recorded box is that of the outer outline)
        let boxed: Vec<usize> = match (bounds.get(k), sk.planes.first()) {
            (Some(bound), Some((frame, _))) if outlines.len() > 1 => (0..outlines.len())
                .filter(|&n| edge_regions::has_box(&sk, &outlines[n], bound, frame) == Some(true)).collect(),
            _ => Vec::new(),
        };
        if let [n] = boxed[..] {
            outlines.swap(0, n);
        } else if let Some(n) = outlines.iter().position(|r| edges(r) == r.len()) {      // (all round it: an edge of the body)
            outlines.swap(0, n);
        } else if outlines.len() > 1 {
            let boxes: Vec<[f64; 4]> = outlines.iter().map(|r| extent(&sk, r)).collect();
            let outer: Vec<usize> = (0..boxes.len()).filter(|&n| boxes.iter().enumerate().all(|(m, y)| {
                let x = &boxes[n];
                m == n || (x[0] < y[0] && x[1] < y[1] && x[2] > y[2] && x[3] > y[3])
            })).collect();
            if outer.len() != 1 {
                return Err("a region's outer outline is not clear".into());
            }
            outlines.swap(0, outer[0]);
        }
        out.push(outlines.swap_remove(0));
    }
    let mut whole: Vec<Region> = Vec::new();
    let names = |r: &Region| r.iter().map(|(c, _)| c.clone()).collect::<BTreeSet<_>>();
    for named in picked {
        if !named.iter().any(|number| by_number.contains_key(number)) {
            continue;
        }
        let not_clear = || "a picked outline is not clear".to_string();
        let mut ids = BTreeSet::new();
        for number in named {
            let records = by_number.get(number).ok_or_else(not_clear)?;
            let (_, (kind, n, _)) = one_curve(&mut sk, records, &points).ok_or_else(not_clear)?;
            ids.insert(format!("{kind}{}", n + 1));
        }
        let mut loops: Vec<Vec<String>> = design::loops(&sk).into_iter().map(|(loop_ids, _)| loop_ids).filter(|x| {
            let x: BTreeSet<String> = x.iter().cloned().collect();
            ids.is_subset(&x) && (named.len() == 1 || ids == x)
        }).collect();
        if loops.len() != 1 {
            return Err(not_clear());
        }
        whole.push(loops.remove(0).into_iter().map(|c| { let side = c.starts_with('c').then_some("inside"); (c, side) }).collect());
    }
    if !whole.is_empty() && contours.is_empty() {
        let all: BTreeSet<BTreeSet<String>> = design::loops(&sk).into_iter().map(|(ids, _)| ids.into_iter().collect()).collect();
        if whole.iter().map(names).collect::<BTreeSet<_>>() == all {
            return Err(String::new());
        }
    }
    let boxes: Vec<[f64; 4]> = whole.iter().map(|r| extent(&sk, r)).collect();
    if boxes.iter().any(|x| boxes.iter().any(|y| x[0] < y[0] && x[1] < y[1] && x[2] > y[2] && x[3] > y[3])) {
        return Err("a picked outline may be a hole in another".into());
    }
    // a picked outline is filled: the loops inside it go with it (a region's record names its holes' outline
    // only by leaving them out, so those are not filled)
    let loops: Vec<Region> = design::loops(&sk).into_iter()
        .map(|(ids, _)| ids.into_iter().map(|c| { let side = c.starts_with('c').then_some("inside"); (c, side) }).collect()).collect();
    for x in &boxes {
        for inner in &loops {
            let y = extent(&sk, inner);
            if x[0] < y[0] && x[1] < y[1] && x[2] > y[2] && x[3] > y[3] {
                whole.push(inner.clone());
            }
        }
    }
    for region in whole {
        if out.iter().all(|r| names(r) != names(&region)) {
            out.push(region);
        }
    }
    if out.is_empty() {
        return Err("its picked outlines are gone".into());
    }
    Ok((sk, out))
}

/// The sketch `sk`, a second reading of `source`, with what either has as construction: a sketch used
/// again has few of its curve records the second time. None where their curves differ.
pub(super) fn with_construction_of(sk: &Sketch, source: &Sketch) -> Option<Sketch> {
    let (mut a, mut b) = (sk.clone(), source.clone());
    // (the lines another feature's regions added to the first reading, on the same points)
    let added = source.lines.get(a.lines.len()..).unwrap_or_default();
    if added.iter().all(|l| a.points.contains_key(&l.0) && a.points.contains_key(&l.1)) {
        a.lines.extend_from_slice(added);
    }
    let arcs: BTreeSet<usize> = [&sk.construction_arcs, &sk.arc_construction, &source.construction_arcs, &source.arc_construction].into_iter().flatten().copied().collect();
    for s in [&mut a, &mut b] {
        s.construction = sk.construction.union(&source.construction).copied().collect();
        s.construction_circles = sk.construction_circles.union(&source.construction_circles).copied().collect();
        s.construction_arcs = arcs.clone();
        s.construction_splines = sk.construction_splines.union(&source.construction_splines).copied().collect();
    }
    same_curves(&a, &b).then_some(a)
}

/// Whether two readings of a sketch hold the same curves in the same places.
pub(super) fn same_curves(a: &Sketch, b: &Sketch) -> bool {
    let same = |x: u32, y: u32| matches!((a.points.get(&x), b.points.get(&y)), (Some(p), Some(q)) if dist(*p, *q) < 1e-8);
    let drawn = |s: &Sketch| -> BTreeSet<usize> { s.construction_arcs.union(&s.arc_construction).copied().collect() };
    a.lines.len() == b.lines.len() && a.arcs.len() == b.arcs.len() && a.circles.len() == b.circles.len()
        && a.lines.iter().zip(&b.lines).all(|(x, y)| same(x.0, y.0) && same(x.1, y.1))
        && a.arcs.iter().zip(&b.arcs).all(|(x, y)| same(x.0, y.0) && same(x.1, y.1) && same(x.2, y.2))
        && a.circles.iter().zip(&b.circles).all(|(x, y)| same(x.0, y.0) && (x.1 - y.1).abs() < 1e-8)
        && a.splines.len() == b.splines.len() && a.construction_splines == b.construction_splines
        && a.splines.iter().zip(&b.splines).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(*p, *q)))
        && a.construction == b.construction && a.construction_circles == b.construction_circles && drawn(a) == drawn(b)
}
