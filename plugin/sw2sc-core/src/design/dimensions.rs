use super::*;

pub(super) fn curve_key(kind: &str, h: u32) -> (String, u16) {
    (kind.to_string(), h as u16)
}

pub(super) fn dimension_point_options(handles: &[Handle], p: &IndexMap<u32, (f64, f64)>, order: &[u32], shift: u32, mode: &str) -> Vec<Vec<u32>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for h in handles {
        if h.cls != "sgPointHandle" || !seen.insert((h.cls.clone(), h.id)) {
            continue;
        }
        let mut options = Vec::new();
        if mode == "offset" {
            if let Some(pid) = h.id.checked_add(1 + shift).filter(|pid| p.contains_key(pid)) {
                options.push(pid);
            }
        } else if mode == "direct" {
            if h.id == 0 || p.contains_key(&h.id) {
                options.push(h.id);
            }
        } else if mode == "position1" && h.id == 0 {
            options.push(0);
        } else {
            let index = if mode == "position1" { h.id.checked_sub(1).map(|v| v as usize) } else { Some(h.id as usize) };
            if let Some(pid) = index.and_then(|index| order.get(index)).filter(|pid| **pid == 0 || p.contains_key(*pid)) {
                options.push(*pid);
            }
        }
        out.push(options);
    }
    out
}

pub(super) fn point_distance(cls: &str, val: f64, a: u32, b: u32, p: &IndexMap<u32, (f64, f64)>, pidx: impl Fn(u32) -> Option<usize>) -> Option<Map<String, Value>> {
    let ((ax, ay), (bx, by)) = (p[&a], p[&b]);
    let (pi, qi) = (pidx(a)?, pidx(b)?);
    if cls == "sgPntPntHorDist" {
        if ((bx - ax).abs() - val).abs() < 1e-9 {
            let (a, b) = if bx >= ax { (pi, qi) } else { (qi, pi) };
            return Some(obj(json!({"type": "distance_x", "p": a, "q": b})));
        }
        return None;
    }
    if cls == "sgPntPntVertDist" {
        if ((by - ay).abs() - val).abs() < 1e-9 {
            let (a, b) = if by >= ay { (pi, qi) } else { (qi, pi) };
            return Some(obj(json!({"type": "distance_y", "p": a, "q": b})));
        }
        return None;
    }
    if ((bx - ax).hypot(by - ay) - val).abs() < 1e-9 {
        return Some(obj(json!({"type": "distance", "p": pi, "q": qi})));
    }
    None
}

/// A line-to-line distance to an unrecorded axis, fixed by a midpoint relation.
pub(super) fn recorded_axis_distance(sk: &Sketch, d: &crate::features::Dim, index: &IndexMap<u32, usize>) -> Option<Map<String, Value>> {
    if d.cls != "sgLLDist" || d.handles.len() != 2 || d.handles.iter().any(|h| h.cls != "sgLineHandle" || h.id > u16::MAX as u32)
        || !d.value.is_finite() || d.value <= 1e-9 {
        return None;
    }
    let hs = [d.handles[0].id, d.handles[1].id];
    let missing: Vec<_> = hs.iter().copied().filter(|h| !sk.curve_of.contains_key(&curve_key("line", *h))).collect();
    if missing.len() != 1 || sk.srec_geom.contains_key(&curve_key("line", missing[0])) { return None; }
    let other = *hs.iter().find(|h| **h != missing[0])?;
    let cid = sk.curve_of.get(&curve_key("line", other))?;
    let n = cid.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)?;
    let &(a, b) = sk.lines.get(n)?;
    let &(x, y, None) = sk.srec_geom.get(&curve_key("line", other))? else { return None };
    if !((a == x && b == y) || (a == y && b == x)) { return None; }
    let (&pa, &pb) = (sk.points.get(&a)?, sk.points.get(&b)?);
    let axes: Vec<_> = [0usize, 1].into_iter().filter(|&axis| {
        let (p, q) = if axis == 0 { ((pa.0, pb.0), (pa.1, pb.1)) } else { ((pa.1, pb.1), (pa.0, pb.0)) };
        (p.0 - p.1).abs() < 1e-12 && (q.0 - q.1).abs() > 1e-9
    }).collect();
    if axes.len() != 1 { return None; }
    let axis = axes[0];
    let coord = |p: (f64, f64)| if axis == 0 { p.0 } else { p.1 };
    if (coord(pa).abs() - d.value).abs() >= 1e-9 { return None; }
    let mut witnesses = HashSet::new();
    for rel in sk.relations.iter().filter(|r| r.kind == 12) {
        for group in &rel.groups {
            if group.len() == 2 && group.iter().any(|h| h.cls == "line" && h.id == missing[0]) {
                for h in group.iter().filter(|h| h.cls == "point") { witnesses.insert(h.id); }
            }
        }
    }
    if witnesses.len() != 1 { return None; }
    let h = *witnesses.iter().next()?;
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let mut options = HashSet::from([h]);
    if let Some(q) = h.checked_add(1).and_then(|q| q.checked_add(sk.handle_shift)) { options.insert(q); }
    if h == 0 { options.insert(0); }
    if let Some(&q) = order.get(h as usize) { options.insert(q); }
    if h > 0 { if let Some(&q) = order.get(h as usize - 1) { options.insert(q); } }
    if let Some(Some(q)) = sk.raw_point_ids.get(h as usize) { options.insert(*q); }
    let coords: Vec<_> = options.iter().filter_map(|q| sk.points.get(q).copied().or_else(|| (*q == 0).then_some((0.0, 0.0)))).map(coord).collect();
    if coords.is_empty() || coords.iter().any(|x| !x.is_finite() || x.abs() >= 1e-12) { return None; }
    let pi = *index.get(&a)?;
    let (first, second) = if coord(pa) >= 0.0 { (0, pi) } else { (pi, 0) };
    Some(obj(json!({"type": if axis == 0 { "distance_x" } else { "distance_y" }, "p": first, "q": second})))
}

/// Point distances to a missing axis, corroborated by direction, incidence and
/// multiple dimensions under one complete raw-point numbering.
pub(super) fn recorded_point_axis_distance(sk: &Sketch, d: &crate::features::Dim, index: &IndexMap<u32, usize>) -> Option<Map<String, Value>> {
    if d.cls != "sgPntLineDist" || !sk.origin_external || d.handles.len() != 2 ||
        !d.value.is_finite() || d.value <= 1e-9 { return None; }
    let points: Vec<_> = d.handles.iter().filter(|h| h.cls == "sgPointHandle").map(|h| h.id).collect();
    let lines: Vec<_> = d.handles.iter().filter(|h| h.cls == "sgLineHandle").map(|h| h.id).collect();
    if points.len() != 1 || lines.len() != 1 || lines[0] > u16::MAX as u32 { return None; }
    let h = lines[0];
    if sk.curve_of.contains_key(&curve_key("line", h)) || sk.srec_geom.contains_key(&curve_key("line", h)) { return None; }
    let mut axes = HashSet::new();
    let mut anchors = HashSet::new();
    for rel in &sk.relations {
        for group in &rel.groups {
            if !group.iter().any(|x| x.cls == "line" && x.id == h) { continue; }
            if (rel.kind == 4 || rel.kind == 5) && group.len() == 1 {
                axes.insert(if rel.kind == 4 { 1usize } else { 0usize });
            } else if rel.kind == 9 && group.len() == 2 && group.iter().filter(|x| x.cls == "point").count() == 1 {
                anchors.insert(group.iter().find(|x| x.cls == "point")?.id);
            } else { return None; }
        }
    }
    if axes.len() != 1 || anchors.len() != 1 { return None; }
    let axis = *axes.iter().next()?;
    let anchor = *anchors.iter().next()?;
    let mut dims = Vec::new();
    for dim in &sk.dims {
        if !dim.handles.iter().any(|x| x.cls == "sgLineHandle" && x.id == h) { continue; }
        let ps: Vec<_> = dim.handles.iter().filter(|x| x.cls == "sgPointHandle").map(|x| x.id).collect();
        if dim.cls != "sgPntLineDist" || dim.handles.len() != 2 || ps.len() != 1 ||
            !dim.value.is_finite() || dim.value <= 1e-9 { return None; }
        dims.push((dim.value, ps[0]));
    }
    let min = dims.iter().map(|(v, _)| *v).fold(f64::INFINITY, f64::min);
    let max = dims.iter().map(|(v, _)| *v).fold(f64::NEG_INFINITY, f64::max);
    if dims.len() < 2 || max - min <= 1e-9 { return None; }
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let resolve = |q: u32, mode: usize| -> Option<u32> {
        match mode {
            0 => Some(q),
            1 => q.checked_add(1)?.checked_add(sk.handle_shift),
            2 => order.get(q as usize).copied(),
            3 => if q == 0 { Some(0) } else { order.get(q as usize - 1).copied() },
            _ => sk.raw_point_ids.get(q as usize).copied().flatten(),
        }
    };
    let coord = |q: u32| -> Option<f64> {
        let (x, y) = sk.points.get(&q).copied().or_else(|| (q == 0).then_some((0.0, 0.0)))?;
        if !x.is_finite() || !y.is_finite() { return None; }
        Some(if axis == 0 { x } else { y })
    };
    let mut matches = HashMap::<Vec<u32>, bool>::new();
    for mode in 0..5 {
        let qs: Option<Vec<_>> = std::iter::once(anchor).chain(dims.iter().map(|(_, p)| *p)).map(|q| resolve(q, mode)).collect();
        let Some(qs) = qs else { continue };
        let coords: Option<Vec<_>> = qs.iter().map(|q| coord(*q)).collect();
        let Some(coords) = coords else { continue };
        if qs[1..].iter().copied().collect::<HashSet<_>>().len() < 2 || coords[0].abs() > 1e-12 ||
            coords[1..].iter().zip(&dims).any(|(c, (v, _))| (c.abs() - v).abs() > 1e-9) { continue; }
        matches.entry(qs).and_modify(|raw| *raw |= mode == 4).or_insert(mode == 4);
    }
    if matches.len() != 1 { return None; }
    let (qs, raw) = matches.into_iter().next()?;
    if !raw { return None; }
    let selected: Vec<_> = dims.iter().enumerate().filter(|(_, (v, p))| *p == points[0] && (*v - d.value).abs() < 1e-12).map(|(i, _)| i).collect();
    if selected.len() != 1 { return None; }
    let q = qs[selected[0] + 1];
    let i = *index.get(&q)?;
    if i == 0 { return None; }
    let (first, second) = if coord(q)? >= 0.0 { (0, i) } else { (i, 0) };
    Some(obj(json!({"type": if axis == 0 { "distance_x" } else { "distance_y" }, "p": first, "q": second})))
}

#[cfg(test)]
mod point_axis_dimension_tests {
    use super::*;
    use crate::features::{Dim, Relation};

    fn handle(kind: &str, id: u32) -> Handle {
        Handle { cls: kind.into(), id }
    }

    fn sketch(axis: usize) -> Sketch {
        let mut sk = Sketch::new("synthetic", 0);
        for (i, (x, y)) in [(8.0, 9.0), (4.0, 0.002), (5.0, 0.0), (6.0, -0.003), (7.0, 0.004)].into_iter().enumerate() {
            sk.points.insert(i as u32 + 1, if axis == 1 { (x, y) } else { (y, x) });
        }
        sk.point_order = (1..=5).collect();
        sk.raw_point_ids = vec![Some(2), Some(4), Some(5), Some(3)];
        sk.origin_external = true;
        sk.relations = vec![
            Relation { kind: if axis == 1 { 4 } else { 5 }, groups: vec![vec![handle("line", 99)]] },
            Relation { kind: 9, groups: vec![vec![handle("line", 99), handle("point", 3)]] },
        ];
        sk.dims = [0.002, 0.003, 0.004].into_iter().enumerate().map(|(i, value)| Dim {
            name: format!("D{}", i + 1), cls: "sgPntLineDist".into(), value,
            handles: vec![handle("sgPointHandle", i as u32), handle("sgLineHandle", 99)],
        }).collect();
        sk
    }

    fn read(sk: &Sketch, n: usize) -> Option<Map<String, Value>> {
        let index = sk.points.keys().map(|&p| (p, p as usize)).collect::<IndexMap<_, _>>();
        recorded_point_axis_distance(sk, &sk.dims[n], &index)
    }

    #[test]
    fn corroborated_point_axis_distances() {
        for axis in [0, 1] {
            let sk = sketch(axis);
            let kind = if axis == 0 { "distance_x" } else { "distance_y" };
            for (n, p, q) in [(0, 0, 2), (1, 4, 0), (2, 0, 5)] {
                let c = read(&sk, n).unwrap();
                assert_eq!(c.get("type"), Some(&json!(kind)));
                assert_eq!(c.get("p"), Some(&json!(p)));
                assert_eq!(c.get("q"), Some(&json!(q)));
            }
        }
    }

    #[test]
    fn conflicting_or_ambiguous_point_axis_distances_are_rejected() {
        for case in 0..10 {
            let mut sk = sketch(1);
            match case {
                0 => sk.origin_external = false,
                1 => { sk.relations.remove(0); }
                2 => { sk.relations.pop(); }
                3 => sk.relations.push(Relation { kind: 5, groups: vec![vec![handle("line", 99)]] }),
                4 => { sk.srec_geom.insert(("line".into(), 99), (1, 2, None)); }
                5 => sk.dims.truncate(1),
                6 => for d in &mut sk.dims { d.value = 0.002; },
                7 => sk.dims[0].value = 0.012,
                8 => { sk.points.insert(6, sk.points[&2]); sk.point_order = vec![6, 4, 5, 3]; }
                9 => sk.raw_point_ids[0] = None,
                _ => unreachable!(),
            }
            assert!(read(&sk, 0).is_none(), "case {case}");
        }
        let mut sk = sketch(1);
        sk.dims[0].cls = "sgLLDist".into();
        assert!(read(&sk, 0).is_none());
    }
}

#[cfg(test)]
mod recorded_axis_dimension_tests {
    use super::*;
    use crate::features::{Dim, Handle, Relation};

    fn sketch(axis: usize) -> (Sketch, Dim, IndexMap<u32, usize>) {
        let mut sk = Sketch::new("synthetic", 0);
        for (n, (x, y)) in [(1, (0.03, 0.01)), (2, (0.03, 0.04)), (3, (0.06, 0.02)),
            (4, (0.07, 0.02)), (5, (0.0, 0.01)), (6, (0.0, 0.04))] {
            sk.points.insert(n, if axis == 0 { (x, y) } else { (y, x) });
        }
        sk.point_order = (1..=6).collect();
        sk.raw_point_ids = (1..=6).map(Some).collect();
        sk.lines.push((1, 2));
        sk.curve_of.insert(("line".into(), 2), "l1".into());
        sk.srec_geom.insert(("line".into(), 2), (1, 2, None));
        sk.relations.push(Relation { kind: 12, groups: vec![vec![
            Handle { cls: "line".into(), id: 0 }, Handle { cls: "point".into(), id: 5 }]] });
        let d = Dim { name: "length".into(), cls: "sgLLDist".into(), value: 0.03,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 2 }, Handle { cls: "sgLineHandle".into(), id: 0 }] };
        let index = [(1, 1), (2, 2)].into_iter().collect();
        (sk, d, index)
    }

    #[test]
    fn midpoint_witness_drives_both_axes() {
        for (axis, kind) in [(0, "distance_x"), (1, "distance_y")] {
            let (sk, d, index) = sketch(axis);
            let con = recorded_axis_distance(&sk, &d, &index).unwrap();
            assert_eq!(con["type"], kind);
            assert_eq!(con["p"], 0);
            assert_eq!(con["q"], 1);
        }
    }

    #[test]
    fn conflicting_witnesses_or_geometry_are_rejected() {
        let (mut sk, mut d, index) = sketch(0);
        sk.points.insert(6, (0.01, 0.04));
        assert!(recorded_axis_distance(&sk, &d, &index).is_none());
        let (mut sk, _, _) = sketch(0);
        sk.srec_geom.insert(("line".into(), 2), (3, 4, None));
        assert!(recorded_axis_distance(&sk, &d, &index).is_none());
        let (sk, _, _) = sketch(0);
        d.value = 0.02;
        assert!(recorded_axis_distance(&sk, &d, &index).is_none());
    }
}

pub(super) fn are_arc_endpoints(sk: &Sketch, a: u32, b: u32) -> bool {
    let same = |p: u32, q: u32| match (sk.points.get(&p), sk.points.get(&q)) {
        (Some(&(x, y)), Some(&(u, v))) => (x - u).hypot(y - v) < 1e-12,
        _ => false,
    };
    // An endpoint distance alone cannot establish the arc branches the solver should use.
    let endpoint = |p| sk.arcs.iter().any(|&(u, v, _)| same(p, u) || same(p, v));
    endpoint(a) && endpoint(b)
}

// A raw point-record position can recover an unresolved dimension when several
// independent dimensions corroborate that numbering without a conflict.
pub(super) fn prefer_raw_dimension_points(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, origin: &[u32]) -> bool {
    let mut pairs = HashSet::new();
    let mut first_value: Option<f64> = None;
    let mut different_value = false;
    for d in &sk.dims {
        if !["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"].contains(&d.cls.as_str())
            || d.handles.len() != 2 || d.handles.iter().any(|h| h.cls != "sgPointHandle") { continue; }
        let (h, j) = (d.handles[0].id, d.handles[1].id);
        let (Some(Some(a)), Some(Some(b))) = (sk.raw_point_ids.get(h as usize), sk.raw_point_ids.get(j as usize)) else { return false; };
        let (Some(&(x, y)), Some(&(u, v))) = (p.get(a), p.get(b)) else { return false; };
        if [*a, *b].iter().any(|id| origin.contains(id) && p[id].0.hypot(p[id].1) >= 1e-12) { return false; }
        let distance = match d.cls.as_str() { "sgPntPntDist" => (x-u).hypot(y-v), "sgPntPntHorDist" => (x-u).abs(), _ => (y-v).abs() };
        if !d.value.is_finite() || d.value <= 1e-9 || !distance.is_finite() || (distance-d.value).abs() >= 1e-9 { return false; }
        pairs.insert((h.min(j), h.max(j)));
        if let Some(first) = first_value { different_value |= (first-d.value).abs() >= 1e-9; } else { first_value = Some(d.value); }
    }
    if !different_value { return false; }
    if pairs.len() >= 3 { return true; }
    // Two independent distances can also establish the record numbering for
    // three circle centres in a right angle. Require the shared centre and
    // both independent directions to be present in the actual sketch.
    if pairs.len() != 2 { return false; }
    let mut it = pairs.iter();
    let (&(a, b), &(c, d)) = (it.next().unwrap(), it.next().unwrap());
    let (shared, left, right) = if a == c { (a, b, d) }
        else if a == d { (a, b, c) }
        else if b == c { (b, a, d) }
        else if b == d { (b, a, c) }
        else { return false; };
    let centre = |h: u32| sk.raw_point_ids.get(h as usize).copied().flatten()
        .filter(|id| sk.circles.iter().any(|(c, _)| c == id)).and_then(|id| p.get(&id).copied());
    let (Some(o), Some(a), Some(b)) = (centre(shared), centre(left), centre(right)) else { return false; };
    let (u, v) = ((a.0-o.0, a.1-o.1), (b.0-o.0, b.1-o.1));
    let scale = u.0.hypot(u.1) * v.0.hypot(v.1);
    scale.is_finite() && scale > 1e-18 && (u.0*v.0 + u.1*v.1).abs() < 1e-9 * scale
}

/// The sketch's lines a relation, or a dimension with other handles, names by their own number.
pub(super) fn named_lines(sk: &Sketch, but: &[Handle]) -> HashSet<String> {
    let same = |hs: &[Handle]| hs.len() == but.len() && hs.iter().zip(but).all(|(a, b)| a.cls == b.cls && a.id == b.id);
    let dims = sk.dims.iter().filter(|d| !same(&d.handles)).flat_map(|d| &d.handles).filter(|h| h.cls == "sgLineHandle");
    let relations = sk.relations.iter().flat_map(|r| r.groups.iter().flatten()).filter(|h| h.cls == "line");
    dims.chain(relations).filter_map(|h| sk.curve_of.get(&curve_key("line", h.id)).cloned()).collect()
}

/// A distance read by record positions: point ids, (first end, last end, on an edge, construction)
/// lines, and whether it is a diameter.
pub(super) type LineReading = (Vec<u32>, Vec<(u32, u32, bool, bool)>, bool);

/// Distances to or between lines, one of them on a model edge or not among the curves read, by the
/// lines' and points' positions in the sketch's own lists of records. The value must be exactly
/// what they measure, and more of the sketch's such distances must fit that way than not: older
/// files number their lines otherwise.
pub(super) fn record_line_dimensions(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>) -> HashMap<String, LineReading> {
    let (mut out, mut right, mut wrong) = (HashMap::new(), 0, 0);
    for d in &sk.dims {
        match record_line_reading(sk, p, d) {
            Some(Some((reading, needed))) => {
                right += 1;
                if needed { out.insert(d.name.clone(), reading); }
            }
            Some(None) => wrong += 1,
            None => {}
        }
    }
    if right > wrong { out } else { HashMap::new() }
}

/// One distance read so, and whether a line of it needs the reading; Some(None) where it measures
/// something else, None where it names anything not read. A diameter is twice the distance to a
/// construction line, the axis.
pub(super) fn record_line_reading(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, d: &crate::features::Dim) -> Option<Option<(LineReading, bool)>> {
    let mut hs: Vec<&Handle> = Vec::new();
    for h in &d.handles {
        if !hs.iter().any(|x| x.cls == h.cls && x.id == h.id) { hs.push(h); }
    }
    let of = |cls: &str| hs.iter().filter(|h| h.cls == cls).map(|h| h.id).collect::<Vec<_>>();
    let (named, points) = (of("sgLineHandle"), of("sgPointHandle"));
    let shape = match d.cls.as_str() { "sgLLDist" => (2, 0), "sgPntLineDist" => (1, 1), _ => return None };
    if (named.len(), points.len()) != shape || hs.len() != 2 || !d.value.is_finite() || d.value.abs() < 1e-9 {
        return None;
    }
    let mut lines = named.iter().map(|&h| sk.record_lines.get(h as usize).copied().flatten()).collect::<Option<Vec<_>>>()?;
    let points = points.iter().map(|&h| sk.raw_point_ids.get(h as usize).copied().flatten().filter(|q| p.contains_key(q)))
        .collect::<Option<Vec<_>>>()?;
    let needed = lines.iter().zip(&named).any(|(l, &h)| l.2 || !sk.curve_of.contains_key(&curve_key("line", h)));
    lines.sort_by_key(|l| (l.2, l.3));  // measured to the one on an edge, or else the axis
    let last = lines[lines.len() - 1];
    let ((ax, ay), (bx, by)) = (p[&last.0], p[&last.1]);
    let length = (bx - ax).hypot(by - ay);
    if length < 1e-9 || lines.len() == 2 && lines[0].2 {
        return None;                // nothing here the sketch could move
    }
    // a line is as far off only where both its ends are, on one side
    let from = if points.is_empty() { vec![lines[0].0, lines[0].1] } else { points.clone() };
    let off: Vec<f64> = from.iter().map(|q| ((p[q].0 - ax) * (by - ay) - (p[q].1 - ay) * (bx - ax)) / length).collect();
    if off.iter().any(|v| v * off[0] < 0.0) {
        return Some(None);
    }
    let fits = |times: f64| off.iter().all(|v| (times * v.abs() - d.value.abs()).abs() <= 1e-9);
    let diameter = !fits(1.0);
    let axis = last.3 && !last.2 && !(lines.len() == 2 && lines[0].3);
    if diameter && !(axis && fits(2.0)) {
        return Some(None);
    }
    Some(Some(((points, lines, diameter), needed)))
}

/// The place of a line read by its record; one on a model edge is drawn as construction.
pub(super) fn record_line(sk: &mut Sketch, (a, b, edge, _): (u32, u32, bool, bool), index: &IndexMap<u32, usize>, curves: &mut Vec<Value>) -> usize {
    let drawn = drawn_points(sk);
    let own = if edge { None } else { sk.lines.iter().position(|&l| l == (a, b) || l == (b, a)) };
    let cid = match own {
        Some(n) => format!("l{}", n + 1),
        None => recovered_line(sk, curves, (a, b), (index[&a], index[&b])),
    };
    if edge { sk.outside_points.extend([a, b].into_iter().filter(|q| !drawn.contains(q))); }
    curves.iter().position(|c| c["id"] == cid.as_str()).unwrap()
}

/// How an angle (rad) is the turn between two lines, each its two ends: (the second first, to the
/// reversed line). Line records may run in either direction; SolidCraft's angle can reverse the
/// order and can measure to the reversed line.
pub(super) fn angle_fit(one: [(f64, f64); 2], two: [(f64, f64); 2], val: f64) -> Option<(bool, bool)> {
    if dist(one[0], one[1]).min(dist(two[0], two[1])) <= 1e-9 { return None; }
    let way = |[a, b]: [(f64, f64); 2]| (b.1 - a.1).atan2(b.0 - a.0);
    let turn = way(two) - way(one);
    [(false, false), (true, false), (false, true), (true, true)].into_iter().find(|&(swap, flip)| {
        let delta = if swap { -turn } else { turn } - val - if flip { std::f64::consts::PI } else { 0.0 };
        delta.sin().atan2(delta.cos()).abs() < 1e-9
    })
}

/// An angle between two lines read by their records.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_turn(sk: &mut Sketch, name: &str, val: f64, lines: &[(u32, u32, bool, bool); 2], p: &IndexMap<u32, (f64, f64)>,
              index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, cons: &mut Vec<Value>, params: &mut Vec<Value>) -> bool {
    // two edges: nothing here the sketch could move
    if lines.iter().all(|l| l.2) || lines.iter().any(|l| !index.contains_key(&l.0) || !index.contains_key(&l.1)) { return false; }
    let at = lines.map(|line| record_line(sk, line, index, curves));
    let ends = at.map(|n| {
        let (a, b) = sk.lines[curves[n]["id"].as_str().unwrap()[1..].parse::<usize>().unwrap() - 1];
        [p[&a], p[&b]]
    });
    let Some((swap, flip)) = (at[0] != at[1]).then(|| angle_fit(ends[0], ends[1], val)).flatten() else { return false };
    let pname = param_name(&sk.name, name);
    cons.push(json!({"type": "angle", "a": at[swap as usize], "b": at[!swap as usize], "flip": flip,
                     "id": format!("k{}", cons.len() + 1), "param": pname, "value": val}));
    params.push(json!({"name": pname, "expr": format!("{} deg", repr(round(val.to_degrees(), 9))), "model": true, "unit": "deg"}));
    true
}

/// Radius and diameter dimensions that name their circle or arc by its place among the records of
/// those: name -> (radius or diameter, curve id). Only where every one of the sketch fits so.
pub(super) fn record_rounds(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>) -> HashMap<String, (&'static str, String)> {
    let mut out = HashMap::new();
    for d in sk.dims.iter().filter(|d| d.cls == "sgCircleDim" && d.handles.len() == 1 && d.handles[0].cls == "sgArcHandle") {
        let Some((centre, q, edge)) = sk.record_circles.get(d.handles[0].id as usize).copied().flatten() else { return HashMap::new() };
        let r = dist(p[&centre], p[&q]);
        let Some((kind, _)) = [("radius", 1.0), ("diameter", 2.0)].into_iter().find(|(_, times)| (times * r - d.value.abs()).abs() < 1e-9)
            else { return HashMap::new() };
        if edge { continue; }   // nothing here the sketch could move
        let near = |c: u32, radius: f64| dist(p[&c], p[&centre]) < 1e-9 && (radius - r).abs() < 1e-9;
        let arc = sk.arcs.iter().position(|&(a, c, ctr)| (q == a || q == c) && near(ctr, dist(p[&ctr], p[&a])));
        let circle = sk.circles.iter().enumerate().find(|(n, (c, radius))| near(*c, *radius) && !sk.construction_circles.contains(n)).map(|(n, _)| n);
        // A construction arc can coincide with a drawn circle. Drive the drawn profile.
        let cid = if let Some(n) = circle.filter(|_| arc.is_none_or(|n| construction_arc(sk, n))) {
            Some(format!("c{}", n + 1))
        } else {
            arc.map(|n| format!("a{}", n + 1)).or_else(|| sk.circles.iter().position(|&(c, radius)| near(c, radius)).map(|n| format!("c{}", n + 1)))
        };
        if let Some(cid) = cid { out.insert(d.name.clone(), (kind, cid)); }
    }
    out
}

/// One distance to or between lines read by record positions, measured from sketch point `from`,
/// as constraints and parameters.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_record_line(sk: &mut Sketch, name: &str, mm: f64, (_, lines, diameter): &LineReading, from: Option<usize>,
                     index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, cons: &mut Vec<Value>, params: &mut Vec<Value>) -> bool {
    let Some(from) = from else { return false };
    let at: Vec<usize> = lines.iter().map(|line| record_line(sk, *line, index, curves)).collect();
    if at.len() == 2 {
        cons.push(json!({"type": "parallel", "a": at[0], "b": at[1], "id": format!("k{}", cons.len() + 1)}));
    }
    let pname = param_name(&sk.name, name);
    let radial = if *diameter { format!("{pname}_radial") } else { pname.clone() };
    cons.push(json!({"type": "point_line_distance", "p": from, "l": at[at.len() - 1], "id": format!("k{}", cons.len() + 1),
                     "param": radial, "value": round(if *diameter { mm / 2.0 } else { mm }, 9)}));
    params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
    if *diameter {
        params.push(json!({"name": radial, "expr": format!("{pname} / 2"), "model": true, "unit": "mm"}));
    }
    true
}

/// The distance between two circles with one centre, as the gap between their edges. One on a model
/// edge is drawn as construction, held by the centre and the point its record names.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_gap(sk: &mut Sketch, name: &str, mm: f64, rings: &[(u32, u32, bool); 2], p: &IndexMap<u32, (f64, f64)>,
             index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, cons: &mut Vec<Value>, params: &mut Vec<Value>) -> bool {
    let drawn = drawn_points(sk);
    let apart = |a: u32, b: u32| (p[&a].0 - p[&b].0).hypot(p[&a].1 - p[&b].1);
    let mut at = Vec::new();
    for &(centre, q, edge) in rings {
        let r = apart(centre, q);
        let ring = sk.circles.iter().enumerate().position(|(n, &(c, radius))| apart(c, centre) < 1e-9 && (radius - r).abs() < 1e-9
            && (!edge || c == centre && sk.construction_circles.contains(&n)));
        let arc = if edge { None } else { sk.arcs.iter().position(|&(a, c, ctr)| ctr == centre && (q == a || q == c)) };
        let cid = match (ring, arc) {
            (Some(n), _) => format!("c{}", n + 1),
            (None, Some(n)) => format!("a{}", n + 1),
            (None, None) if !edge => return false,
            _ => {
                let n = sk.circles.len();
                sk.circles.push((centre, r));
                sk.construction_circles.insert(n);
                format!("c{}", n + 1)
            }
        };
        if curves.iter().all(|c| c["id"] != cid.as_str()) {
            curves.push(json!({"c": index[&centre], "construction": true, "id": cid, "r": r * 1000.0, "type": "circle"}));
        }
        at.push(curves.iter().position(|c| c["id"] == cid.as_str()).unwrap());
        if edge {
            sk.outside_points.extend([centre, q].into_iter().filter(|x| !drawn.contains(x)));
            let (on, by) = (json!(index[&q]), json!(at[at.len() - 1]));
            if !cons.iter().any(|c| c["type"] == "point_on_curve" && c["p"] == on && c["c"] == by) {
                cons.push(json!({"type": "point_on_curve", "p": on, "c": by, "id": format!("k{}", cons.len() + 1)}));
            }
        }
    }
    let pname = param_name(&sk.name, name);
    cons.push(json!({"type": "circle_circle_distance", "a": at[0], "b": at[1], "circles": "nested",
                     "id": format!("k{}", cons.len() + 1), "param": pname, "value": round(mm, 9)}));
    params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
    true
}

/// How rows of curves, each its points' ids, go round a full circle in `count` equal steps: (step,
/// centre, (copy, point of the first, point of the copy)); None where they do not.
#[allow(clippy::type_complexity)]
pub(super) fn full_turn(p: &IndexMap<u32, (f64, f64)>, rows: &[Vec<Vec<u32>>], count: usize) -> Option<(f64, (f64, f64), Vec<(usize, u32, u32)>)> {
    let (ax, ay) = p[&rows[0][0][0]];
    for q in &rows[0][1] {
        for step in [2.0 * std::f64::consts::PI / count as f64, -2.0 * std::f64::consts::PI / count as f64] {
            // the centre that turns the first curve's first point onto this one
            let ((bx, by), k) = (p[q], 1.0 / (step / 2.0).tan());
            let (cx, cy) = ((ax + bx - (by - ay) * k) / 2.0, (ay + by + (bx - ax) * k) / 2.0);
            let (mut pairs, mut all) = (Vec::new(), true);
            for row in rows {
                for (i, ids) in row.iter().enumerate().skip(1) {
                    let ((si, co), mut left) = ((i as f64 * step).sin_cos(), ids.clone());
                    for a in &row[0] {
                        let (x, y) = (p[a].0 - cx, p[a].1 - cy);
                        let at = (cx + co * x - si * y, cy + si * x + co * y);
                        match left.iter().position(|b| (p[b].0 - at.0).hypot(p[b].1 - at.1) < 1e-8) {
                            Some(n) => {
                                let pair = (i, *a, left.remove(n));
                                if !pairs.contains(&pair) { pairs.push(pair); }
                            }
                            None => all = false,
                        }
                    }
                }
            }
            if all { return Some((step, (cx, cy), pairs)); }
        }
    }
    None
}

/// As `full_turn`, for copies in a straight line at equal spacing: (step, (copy, point of the
/// first, point of the copy)). Each row's copies are in order of distance.
#[allow(clippy::type_complexity)]
pub(super) fn straight(p: &IndexMap<u32, (f64, f64)>, rows: &[Vec<Vec<u32>>]) -> Option<((f64, f64), Vec<(usize, u32, u32)>)> {
    let (ax, ay) = p[&rows[0][0][0]];
    'step: for q in &rows[0][1] {
        let (dx, dy) = (p[q].0 - ax, p[q].1 - ay);
        if dx.hypot(dy) < 1e-7 { continue; }
        let mut pairs = Vec::new();
        for row in rows {
            for (i, ids) in row.iter().enumerate().skip(1) {
                let mut left = ids.clone();
                for a in &row[0] {
                    let at = (p[a].0 + i as f64 * dx, p[a].1 + i as f64 * dy);
                    let Some(n) = left.iter().position(|b| (p[b].0 - at.0).hypot(p[b].1 - at.1) < 1e-8) else { continue 'step };
                    let pair = (i, *a, left.remove(n));
                    if !pairs.contains(&pair) { pairs.push(pair); }
                }
            }
        }
        return Some(((dx, dy), pairs));
    }
    None
}
