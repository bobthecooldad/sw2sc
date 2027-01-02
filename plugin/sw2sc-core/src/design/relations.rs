use super::*;

#[derive(Clone, Copy)]
pub(super) enum Ent {
    Point(usize, (f64, f64)),
    Line(usize, ((f64, f64), (f64, f64))),
    Arc(usize, ((f64, f64), f64)),
}

impl Ent {
    pub(super) fn idx(&self) -> usize {
        match self {
            Ent::Point(i, _) | Ent::Line(i, _) | Ent::Arc(i, _) => *i,
        }
    }
}

/// The sketch's relations as SolidCraft constraints (types decoded: 4 horizontal, 5 vertical,
/// 6 tangent, 7 parallel, 8 perpendicular, 9 coincident / on curve, 12 midpoint, 13 at two lines'
/// intersection, 14 / 57 equal, 27 collinear, 28 concentric, 11 symmetric, 25 / 26 level or
/// plumb), written only when they hold in the sketch as read.
pub(super) fn relation_constraints_mode(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &[Value], point_mode: &str, tol: f64, cdelta: i64, stable: bool, stable_map: Option<&HashMap<(String, u16), bool>>) -> Vec<Map<String, Value>> {
    let p = sk.points.clone();
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let cindex: HashMap<String, usize> = curves.iter().enumerate().map(|(n, c)| (c["id"].as_str().unwrap().to_string(), n)).collect();
    #[allow(non_snake_case)]
    let T: f64 = tol;
    let mut out: Vec<Map<String, Value>> = Vec::new();
    sk.relations_skipped = 0;
    let ent = |kind: &str, hid: u32, mode: &str| -> Option<Ent> {
        if kind == "point" {
            let pid = match mode {
                // (h + 1, shifted where the sketch's ids start later)
                "offset" => hid.checked_add(1 + sk.handle_shift),
                "direct" => Some(hid),
                "position" => order.get(hid as usize).copied(),
                "rawpos" => sk.raw_point_ids.get(hid as usize).copied().flatten(),
                _ => hid.checked_sub(1).and_then(|h| order.get(h as usize).copied()),
            }?;
            if !p.contains_key(&pid) || !index.contains_key(&pid) {
                return None;
            }
            return Some(Ent::Point(index[&pid], p[&pid]));
        }
        let use_rec = stable_map.map_or(stable, |m| m.get(&(kind.to_string(), hid as u16)).copied().unwrap_or(stable));
        let key = if use_rec {
            sk.srec_of.get(&(kind.to_string(), hid as u16))?
        } else {
            let shifted = u32::try_from(hid as i64 + cdelta).ok()?;
            sk.curve_of.get(&curve_key(kind, shifted))?
        };
        let ci = *cindex.get(key)?;
        let n: usize = key[1..].parse::<usize>().ok()? - 1;
        match &key[..1] {
            "l" => {
                let (a, b) = sk.lines[n];
                Some(Ent::Line(ci, (p[&a], p[&b])))
            }
            "a" => {
                let (a, _b, c) = sk.arcs[n];
                Some(Ent::Arc(ci, (p[&c], dist(p[&a], p[&c]))))
            }
            _ => {
                let (c, r) = sk.circles[n];
                Some(Ent::Arc(ci, (p[&c], r)))
            }
        }
    };
    let dv = |l: ((f64, f64), (f64, f64))| (l.1 .0 - l.0 .0, l.1 .1 - l.0 .1);
    let on_line = |q: (f64, f64), l: ((f64, f64), (f64, f64))| {
        let d = dv(l);
        let n = d.0.hypot(d.1);
        n > T && ((q.0 - l.0 .0) * d.1 - (q.1 - l.0 .1) * d.0).abs() <= T * n
    };
    let cross_dot = |l1, l2| {
        let (u, v) = (dv(l1), dv(l2));
        let n = u.0.hypot(u.1) * v.0.hypot(v.1);
        if n != 0.0 { ((u.0 * v.1 - u.1 * v.0).abs() / n, (u.0 * v.0 + u.1 * v.1).abs() / n) } else { (1.0, 1.0) }
    };
    let mut skipped = 0;
    for rel in sk.relations.clone() {
        let t = rel.kind;
        for grp in &rel.groups {
            let es: Vec<Option<Ent>> = grp.iter().map(|h| ent(&h.cls, h.id, point_mode)).collect();
            if es.is_empty() || es.iter().any(Option::is_none) {
                skipped += 1;
                continue;
            }
            let es: Vec<Ent> = es.into_iter().map(Option::unwrap).collect();
            let ls: Vec<(usize, ((f64, f64), (f64, f64)))> = es.iter().filter_map(|e| if let Ent::Line(i, l) = e { Some((*i, *l)) } else { None }).collect();
            let as_: Vec<(usize, ((f64, f64), f64))> = es.iter().filter_map(|e| if let Ent::Arc(i, a) = e { Some((*i, *a)) } else { None }).collect();
            let ps: Vec<(usize, (f64, f64))> = es.iter().filter_map(|e| if let Ent::Point(i, q) = e { Some((*i, *q)) } else { None }).collect();
            let mut con: Option<Vec<Value>> = None;
            // horizontal / vertical on one or more lines: the file can store the relation with
            // several lines in one group (measured on the Idea parts); each named line takes its
            // own constraint, and every one must hold as read
            if (t == 4 || t == 5) && !ls.is_empty() && es.len() == ls.len() {
                let axis = if t == 4 { 1 } else { 0 };
                if ls.iter().all(|(_, l)| { let v = dv(*l); [v.0, v.1][axis].abs() < T }) {
                    let ty = if t == 4 { "horizontal" } else { "vertical" };
                    con = Some(ls.iter().map(|(i, _)| json!({"type": ty, "l": i})).collect());
                }
            } else if t == 6 && es.len() == 2 && ps.is_empty() {
                if as_.len() == 1 && ls.len() == 1 {
                    let ((c, r), l) = (as_[0].1, ls[0].1);
                    let d = dv(l);
                    let n = d.0.hypot(d.1);
                    if n != 0.0 && (((c.0 - l.0 .0) * d.1 - (c.1 - l.0 .1) * d.0).abs() / n - r).abs() < T {
                        con = Some(vec![json!({"type": "tangent", "a": es[0].idx(), "b": es[1].idx()})]);
                    }
                } else if as_.len() == 2 {
                    let dd = dist(as_[0].1 .0, as_[1].1 .0);
                    if (dd - (as_[0].1 .1 + as_[1].1 .1)).abs() < T || (dd - (as_[0].1 .1 - as_[1].1 .1).abs()).abs() < T {
                        con = Some(vec![json!({"type": "tangent", "a": es[0].idx(), "b": es[1].idx()})]);
                    }
                }
            } else if (t == 7 || t == 8 || t == 27) && ls.len() == 2 && es.len() == 2 {
                let (c_, d_) = cross_dot(ls[0].1, ls[1].1);
                if t == 7 && c_ < T {
                    con = Some(vec![json!({"type": "parallel", "a": ls[0].0, "b": ls[1].0})]);
                } else if t == 8 && d_ < T {
                    con = Some(vec![json!({"type": "perpendicular", "a": ls[0].0, "b": ls[1].0})]);
                } else if t == 27 && c_ < T && on_line(ls[1].1 .0, ls[0].1) {
                    con = Some(vec![json!({"type": "collinear", "a": ls[0].0, "b": ls[1].0})]);
                }
            } else if (t == 14 || t == 56 || t == 57) && es.len() == 2 && ps.is_empty() {
                if ls.len() == 2 {
                    let (a, b) = (dv(ls[0].1), dv(ls[1].1));
                    if (a.0.hypot(a.1) - b.0.hypot(b.1)).abs() < T {
                        con = Some(vec![json!({"type": "equal", "a": ls[0].0, "b": ls[1].0})]);
                    }
                } else if as_.len() == 2 && (as_[0].1 .1 - as_[1].1 .1).abs() < T {
                    con = Some(vec![json!({"type": "equal", "a": as_[0].0, "b": as_[1].0})]);
                }
            } else if t == 28 && as_.len() == 2 && es.len() == 2 && dist(as_[0].1 .0, as_[1].1 .0) < T {
                let mut held = vec![json!({"type": "concentric", "a": as_[0].0, "b": as_[1].0})];
                // coradial: the radius is shared too
                if (as_[0].1 .1 - as_[1].1 .1).abs() < T { held.push(json!({"type": "equal", "a": as_[0].0, "b": as_[1].0})); }
                con = Some(held);
            } else if (t == 9 || t == 12) && es.len() == 2 {
                if ps.len() == 2 && dist(ps[0].1, ps[1].1) < T && ps[0].0 != ps[1].0 {
                    con = Some(vec![json!({"type": "coincident", "p": ps[0].0, "q": ps[1].0})]);
                } else if ps.len() == 1 && ls.len() == 1 && on_line(ps[0].1, ls[0].1) {
                    let l = ls[0].1;
                    let m = ((l.0 .0 + l.1 .0) / 2.0, (l.0 .1 + l.1 .1) / 2.0);
                    con = Some(vec![if t == 12 && dist(ps[0].1, m) < T {
                        json!({"type": "midpoint", "p": ps[0].0, "l": ls[0].0})
                    } else {
                        json!({"type": "point_on_curve", "p": ps[0].0, "c": ls[0].0})
                    }]);
                } else if ps.len() == 1 && as_.len() == 1 && (dist(ps[0].1, as_[0].1 .0) - as_[0].1 .1).abs() < T {
                    con = Some(vec![json!({"type": "point_on_curve", "p": ps[0].0, "c": as_[0].0})]);
                }
            } else if t == 13 && ps.len() == 1 && ls.len() + as_.len() == 2 && es.len() == 3
                && ls.iter().all(|l| on_line(ps[0].1, l.1))
                && as_.iter().all(|a| ((ps[0].1 .0 - a.1 .0 .0).hypot(ps[0].1 .1 - a.1 .0 .1) - a.1 .1).abs() < T)
            {
                // a point at two curves' intersection: on both lines and/or arcs
                con = Some(ls.iter().map(|l| json!({"type": "point_on_curve", "p": ps[0].0, "c": l.0, "meet": true}))
                    .chain(as_.iter().map(|a| json!({"type": "point_on_curve", "p": ps[0].0, "c": a.0, "meet": true})))
                    .collect());
            } else if t == 11 && ps.len() == 2 && ls.len() == 1 {
                let (a, b) = (ps[0].1, ps[1].1);
                let m = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                let ab = (b.0 - a.0, b.1 - a.1);
                let d = dv(ls[0].1);
                if on_line(m, ls[0].1) && (ab.0 * d.0 + ab.1 * d.1).abs() < T * ab.0.hypot(ab.1).max(T) * d.0.hypot(d.1) {
                    con = Some(vec![json!({"type": "symmetric", "p": ps[0].0, "q": ps[1].0, "l": ls[0].0})]);
                }
            } else if t == 11 && as_.len() == 2 && ls.len() == 1 && es.len() == 3 {
                // arcs symmetric about a line: their centres mirror in it and their radii are
                // equal. The centres are written as the sketch points they are.
                let ((c1, r1), (c2, r2)) = (as_[0].1, as_[1].1);
                let m = ((c1.0 + c2.0) / 2.0, (c1.1 + c2.1) / 2.0);
                let ab = (c2.0 - c1.0, c2.1 - c1.1);
                let d = dv(ls[0].1);
                let p1 = p.iter().find(|(k, v)| **v == c1 && index.contains_key(*k)).map(|(k, _)| *k);
                let p2 = p.iter().find(|(k, v)| **v == c2 && index.contains_key(*k)).map(|(k, _)| *k);
                if let (Some(p1), Some(p2)) = (p1, p2) {
                    if (r1 - r2).abs() < T
                        && on_line(m, ls[0].1)
                        && (ab.0 * d.0 + ab.1 * d.1).abs() < T * ab.0.hypot(ab.1).max(T) * d.0.hypot(d.1)
                    {
                        con = Some(vec![json!({"type": "symmetric", "p": index[&p1], "q": index[&p2], "l": ls[0].0}),
                                        json!({"type": "equal", "a": as_[0].0, "b": as_[1].0})]);
                    }
                }
            } else if (t == 25 || t == 26) && ps.len() == 2 && es.len() == 2 {
                if (ps[0].1 .1 - ps[1].1 .1).abs() < T {
                    con = Some(vec![json!({"type": "horizontal_points", "p": ps[0].0, "q": ps[1].0})]);
                } else if (ps[0].1 .0 - ps[1].1 .0).abs() < T {
                    con = Some(vec![json!({"type": "vertical_points", "p": ps[0].0, "q": ps[1].0})]);
                }
            }
            match con {
                None => skipped += 1,
                Some(cs) => out.extend(cs.into_iter().map(obj)),
            }
        }
    }
    sk.relations_skipped = skipped;
    // one constraint once (a relation can be stored twice)
    let mut seen: HashSet<String> = HashSet::new();
    out.into_iter()
        .filter(|c| {
            let mut items: Vec<(&String, &Value)> = c.iter().collect();
            items.sort_by(|a, b| a.0.cmp(b.0));
            seen.insert(serde_json::to_string(&items).unwrap())
        })
        .collect()
}

/// Rank curve numbering shifts using the sketch's unresolved operands, as in the Python writer.
pub(super) fn curve_shifts(sk: &Sketch) -> Vec<i64> {
    let mut unresolved = Vec::new();
    for rel in &sk.relations {
        for h in rel.groups.iter().flatten() {
            if h.cls == "line" || h.cls == "arc" {
                unresolved.push((h.cls.clone(), h.id));
            }
        }
    }
    for h in sk.dims.iter().flat_map(|d| &d.handles) {
        let kind = match h.cls.as_str() {
            "sgLineHandle" => "line",
            "sgArcHandle" => "arc",
            _ => continue,
        };
        unresolved.push((kind.to_string(), h.id));
    }
    unresolved.retain(|(kind, id)| {
        let key = (kind.clone(), *id as u16);
        !sk.srec_of.contains_key(&key) && !sk.curve_of.contains_key(&key)
    });
    let mut ranked = Vec::new();
    for distance in 1..=8i64 {
        for shift in [distance, -distance] {
            let count = unresolved.iter().filter(|(kind, id)| {
                let shifted = *id as i64 + shift;
                (0..=u16::MAX as i64).contains(&shifted)
                    && sk.curve_of.contains_key(&(kind.clone(), shifted as u16))
            }).count();
            if count > 0 {
                ranked.push((shift, count));
            }
        }
    }
    ranked.sort_by_key(|(shift, count)| (std::cmp::Reverse(*count), shift.abs()));
    let mut shifts = vec![0, 1, -1];
    shifts.extend(ranked.into_iter().take(6).map(|(shift, _)| shift).filter(|s| !matches!(s, 1 | -1)));
    shifts
}

pub(super) fn relation_operand_resolves(sk: &Sketch, h: &Handle, shifts: &[i64]) -> bool {
    if h.cls == "point" {
        let order_len = if sk.point_order.is_empty() { sk.points.len() } else { sk.point_order.len() };
        return h.id.checked_add(1).is_some_and(|id| sk.points.contains_key(&id))
            || sk.points.contains_key(&h.id)
            || (h.id as usize) < order_len
            || (h.id > 0 && (h.id as usize) <= order_len)
            || (h.id as usize) < sk.raw_point_ids.len();
    }
    shifts.iter().any(|shift| {
        let Ok(id) = u16::try_from(h.id as i64 + shift) else { return false };
        let key = (h.cls.clone(), id);
        sk.srec_of.contains_key(&key) || sk.curve_of.contains_key(&key)
    })
}

/// Read a group at one curve numbering shift. An empty result means that more than one
/// interpretation held at the same tolerance. None means no interpretation held.
pub(super) fn unique_relation_reading(sk: &Sketch, index: &IndexMap<u32, usize>, curves: &[Value],
                           kind: u32, group: &[Handle], shift: i64, modes: &[&str]) -> Option<Vec<Map<String, Value>>> {
    let mut trial = sk.clone();
    trial.relations = vec![crate::features::Relation { kind, groups: vec![group.to_vec()] }];
    for tol in [1e-9, 5e-5] {
        let mut matches: IndexMap<String, Vec<Map<String, Value>>> = IndexMap::new();
        for &mode in modes {
            let got = relation_constraints_mode(&mut trial, index, curves, mode, tol, shift, false, None);
            if !got.is_empty() {
                matches.entry(serde_json::to_string(&got).unwrap()).or_insert(got);
                if mode == modes[0] { break; }
            }
        }
        if matches.len() == 1 { return matches.into_iter().next().map(|(_, v)| v); }
        if !matches.is_empty() { return Some(Vec::new()); }
    }
    None
}

/// Curve numbering can drift within a sketch. Prefer shifts supported by other unresolved
/// groups, as in the Python reader. A tie favours the nearest shift, then the lower one.
pub(super) fn retry_relation_shifts(sk: &Sketch, index: &IndexMap<u32, usize>, curves: &[Value],
                         groups: &[(u32, Vec<Handle>)], modes: &[&str]) -> Vec<Option<(Vec<Map<String, Value>>, i64)>> {
    type ConstraintList = Vec<Map<String, Value>>;
    let mut readings: HashMap<(u32, Vec<Handle>), Vec<(i64, ConstraintList)>> = HashMap::new();
    let mut support: HashMap<i64, usize> = HashMap::new();
    for (kind, group) in groups {
        let key = (*kind, group.clone());
        if readings.contains_key(&key) { continue; }
        let mut found = Vec::new();
        for shift in (-10..=10).filter(|shift| *shift != 0) {
            if let Some(got) = unique_relation_reading(sk, index, curves, *kind, group, shift, modes) {
                *support.entry(shift).or_default() += 1;
                found.push((shift, got));
            }
        }
        readings.insert(key, found);
    }
    groups.iter().map(|(kind, group)| {
        readings.get(&(*kind, group.clone())).and_then(|found| {
            found.iter().min_by_key(|(shift, _)| (std::cmp::Reverse(support[shift]), shift.abs(), *shift))
                .and_then(|(shift, got)| if got.is_empty() { None } else { Some((got.clone(), *shift)) })
        })
    }).collect()
}

pub(super) const POINT_MODES: [&str; 5] = ["offset", "direct", "position", "position1", "rawpos"];

/// The numberings a relation's points are tried in, the sketch's own first. Its dimensions say
/// which that is, or else the relations: the one in which at least two more of them hold exactly
/// than in the usual one. A point on the line it ends holds whatever was meant, so it is no vote.
pub(super) fn relation_point_modes(sk: &Sketch, index: &IndexMap<u32, usize>, curves: &[Value]) -> [&'static str; 5] {
    let first = |lead: usize| {
        let mut modes = POINT_MODES;
        modes[..=lead].rotate_right(1);
        modes
    };
    if points_by_position(sk, &sk.points) { return first(4); }
    let mut votes = [0; 5];
    let mut trial = sk.clone();
    for rel in &sk.relations {
        for g in rel.groups.iter().filter(|g| g.iter().any(|h| h.cls == "point")) {
            trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![g.clone()] }];
            for (n, mode) in POINT_MODES.into_iter().enumerate() {
                let got = relation_constraints_mode(&mut trial, index, curves, mode, 1e-9, 0, false, None);
                votes[n] += got.iter().any(|c| c["type"] != "point_on_curve" || {
                    let curve = &curves[c["c"].as_u64().unwrap() as usize];
                    curve.get("a") != Some(&c["p"]) && curve.get("b") != Some(&c["p"])
                }) as usize;
            }
        }
    }
    let best = *votes.iter().max().unwrap();
    if best < votes[0] + 2 { return POINT_MODES; }
    first(votes.iter().position(|v| *v == best).unwrap())
}

/// Curves by (kind, handle), as `Sketch::curve_of` holds them.
pub(super) type CurveTable = IndexMap<(String, u16), String>;

/// The curves the relations name, a handle taken as the curve's place among the sketch's curve
/// records. A line only its record holds is drawn as construction.
pub(super) fn curves_by_place(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>) -> CurveTable {
    let named: std::collections::BTreeSet<(String, u32)> = sk.relations.iter().flat_map(|r| r.groups.iter().flatten())
        .filter(|h| h.cls != "point").map(|h| (h.cls.clone(), h.id)).collect();
    let mut out = CurveTable::new();
    for (kind, h) in named {
        let key = (kind, h as u16);
        if key.0 == "line" {
            let Some(line) = sk.record_lines.get(h as usize).copied().flatten() else { continue };
            if !index.contains_key(&line.0) || !index.contains_key(&line.1) { continue; }
            let at = record_line(sk, line, index, curves);
            out.insert(key, curves[at]["id"].as_str().unwrap().to_string());
        } else if key.0 == "arc" {
            let Some((centre, q, _)) = sk.record_circles.get(h as usize).copied().flatten() else { continue };
            if !index.contains_key(&centre) || !index.contains_key(&q) { continue; }
            let r = dist(sk.points[&centre], sk.points[&q]);
            let arc = sk.arcs.iter().position(|a| a.2 == centre && (a.0 == q || a.1 == q)).map(|n| format!("a{}", n + 1));
            let round = || sk.circles.iter().position(|c| c.0 == centre && (c.1 - r).abs() < 1e-9).map(|n| format!("c{}", n + 1));
            if let Some(cid) = arc.or_else(round) { out.insert(key, cid); }
        }
    }
    out
}

/// Whether reading the relations' points in this mode takes each by its place among the point records.
pub(super) fn points_by_place(sk: &Sketch, mode: &str) -> bool {
    let own = |h: &crate::features::Handle| sk.raw_point_ids.get(h.id as usize).copied().flatten() == Some(h.id + 1 + sk.handle_shift);
    matches!(mode, "position" | "rawpos")
        || mode == "offset" && sk.relations.iter().flat_map(|r| r.groups.iter().flatten()).filter(|h| h.cls == "point").all(own)
}

/// `curves_by_place` where the sketch's relations number curves that way: at least two more of
/// those that name a curve hold exactly than with the usual numbers (`more` of them). `mode`: how they number points;
/// `usual`: how the usual curve numbers have them numbered.
pub(super) fn placed_curves(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, mode: &str, usual: &str, more: usize) -> Option<CurveTable> {
    let count = |sk: &Sketch, drawn: &[Value], table: CurveTable, mode: &str| {
        let mut trial = sk.clone();
        trial.curve_of = table;
        let mut n = 0;
        for rel in &sk.relations {
            for g in rel.groups.iter().filter(|g| g.iter().any(|h| h.cls != "point")) {
                trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![g.clone()] }];
                let got = relation_constraints_mode(&mut trial, index, drawn, mode, 1e-9, 0, false, None);
                n += got.iter().any(|c| c["type"] != "point_on_curve" || {
                    let curve = &drawn[c["c"].as_u64().unwrap() as usize];
                    curve.get("a") != Some(&c["p"]) && curve.get("b") != Some(&c["p"])
                }) as usize;
            }
        }
        n
    };
    let (mut trial, mut drawn) = (sk.clone(), curves.clone());
    let table = curves_by_place(&mut trial, index, &mut drawn);
    if table.is_empty() || count(&trial, &drawn, table, mode) < count(sk, curves, sk.curve_of.clone(), usual) + more { return None; }
    Some(curves_by_place(sk, index, curves))
}

/// A point on a circular model edge can name an edge record absent from the sketch's curves.
/// Keep its recorded centre and radius as construction geometry, with the recorded rim point
/// setting the radius. The point in the relation remains free to travel along that circle.
pub(super) fn recorded_edge_circle_point(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, grp: &[Handle]) -> Option<Vec<Map<String, Value>>> {
    let [a, b] = grp else { return None };
    let (point, arc) = if a.cls == "point" { (a, b) } else { (b, a) };
    if point.cls != "point" || arc.cls != "arc" || sk.curve_of.contains_key(&curve_key("arc", arc.id)) { return None; }
    let &(centre, rim, true) = sk.record_circles.get(arc.id as usize)?.as_ref()? else { return None };
    let pid = sk.raw_point_ids.get(point.id as usize).copied().flatten()?;
    if pid == centre || pid == rim { return None; }
    let (&ci, &ri, &pi) = (index.get(&centre)?, index.get(&rim)?, index.get(&pid)?);
    let (c, r, p) = (*sk.points.get(&centre)?, *sk.points.get(&rim)?, *sk.points.get(&pid)?);
    let radius = dist(c, r);
    if !radius.is_finite() || radius <= 1e-9 || (dist(c, p) - radius).abs() > 1e-9 { return None; }
    let drawn = drawn_points(sk);
    let existing = sk.circles.iter().enumerate().find(|(n, (ctr, rad))|
        sk.construction_circles.contains(n) && *ctr == centre && (*rad - radius).abs() < 1e-9).map(|(n, _)| n);
    let n = existing.unwrap_or_else(|| {
        let n = sk.circles.len();
        sk.circles.push((centre, radius));
        sk.construction_circles.insert(n);
        n
    });
    let cid = format!("c{}", n + 1);
    let at = if let Some(at) = curves.iter().position(|c| c["id"] == cid.as_str()) { at } else {
        curves.push(json!({"c": ci, "construction": true, "id": cid, "r": radius * 1000.0, "type": "circle"}));
        curves.len() - 1
    };
    sk.outside_points.extend([centre, rim].into_iter().filter(|q| !drawn.contains(q)));
    Some(vec![obj(json!({"type": "point_on_curve", "p": ri, "c": at})),
              obj(json!({"type": "point_on_curve", "p": pi, "c": at}))])
}

pub(super) fn relation_constraints(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>) -> Vec<Map<String, Value>> {
    // (constraints, the shift their curve handles were read at, whether they name a curve)
    let mut found: Vec<(Vec<Map<String, Value>>, i64, bool)> = Vec::new();
    let mut skipped = 0;
    sk.relations_written = 0;
    let mut modes = relation_point_modes(sk, index, curves);
    let mut placed = if points_by_place(sk, modes[0]) { placed_curves(sk, index, curves, modes[0], modes[0], 2) } else { None };
    // curves numbered by place name their points by place too; changing both takes stronger evidence
    if placed.is_none() && !points_by_place(sk, modes[0]) {
        placed = placed_curves(sk, index, curves, "rawpos", modes[0], 4);
        if placed.is_some() { modes[0] = "rawpos"; }
    }
    if placed.is_none() {
        number_lines_by_record(sk);
    }
    // curve records a relation references, materialized as construction lines from the file's
    // own endpoints (after the dimensions are written, so they cannot disturb them); the
    // relation's own geometry check then decides whether its handle means such a record
    if placed.is_none() {
        let mut want: std::collections::BTreeSet<(String, u16)> = std::collections::BTreeSet::new();
        for rel in &sk.relations {
            for g in &rel.groups {
                for h in g {
                    if h.cls == "line" || h.cls == "arc" {
                        want.insert((h.cls.clone(), h.id as u16));
                    }
                }
            }
        }
        for key in want {
            if sk.srec_of.contains_key(&key) {
                continue;
            }
            let Some(&(pa, pc, pk)) = sk.srec_geom.get(&key) else { continue };
            let (Some(&ia), Some(&ic)) = (index.get(&pa), index.get(&pc)) else { continue };
            if let Some(pk) = pk {
                let (Some(&ik),) = (index.get(&pk),) else { continue };
                let (a2, c2) = arc_ends(sk, pa, pc, pk);
                let (Some(&ia2), Some(&ic2)) = (index.get(&a2), index.get(&c2)) else { continue };
                sk.arcs.push((pa, pc, pk));
                let n = sk.arcs.len() - 1;
                sk.construction_arcs.insert(n);
                let cid = format!("a{}", n + 1);
                curves.push(json!({"a": ia2, "b": ic2, "c": ik, "construction": true, "id": cid, "type": "arc"}));
                sk.srec_of.insert(key, cid);
            } else {
                let cid = recovered_line(sk, curves, (pa, pc), (ia, ic));
                sk.srec_of.insert(key, cid);
            }
        }
    }
    let shifts = curve_shifts(sk);
    let mut retry = Vec::new();
    for rel in sk.relations.clone() {
        // Horizontal and vertical groups can name several independent lines.
        // Resolve each line separately, as the Python writer does.
        let kind = rel.kind;
        let groups = rel.groups.into_iter().flat_map(|g| {
            if matches!(kind, 4 | 5) && g.len() > 1 && g.iter().all(|h| h.cls == "line") {
                g.into_iter().map(|h| vec![h]).collect::<Vec<_>>()
            } else {
                vec![g]
            }
        });
        for grp in groups {
            if kind == 9 {
                if let Some(cons) = recorded_edge_circle_point(sk, index, curves, &grp) {
                    found.push((cons, 0, true));
                    sk.relations_written += 1;
                    continue;
                }
            }
            let mut written: Option<Vec<Map<String, Value>>> = None;
            let mut shift = 0;
            let mut ambiguous = false;
            if let Some(table) = &placed {
                let mut trial = sk.clone();
                trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![grp.clone()] }];
                trial.curve_of = table.clone();
                written = [1e-9, 5e-5].into_iter()
                    .map(|tol| relation_constraints_mode(&mut trial, index, curves, modes[0], tol, 0, false, None))
                    .find(|cons| !cons.is_empty());
            }
            'tables: for stable in [false, true] {
                if placed.is_some() {
                    break;
                }
                // the point handles' curve ids first; the curve records' own ids only when
                // nothing validates (a relation's handle can use either numbering)
                if stable && sk.srec_of.is_empty() {
                    break;
                }
                for &cdelta in &shifts {
                    if stable && cdelta != 0 {
                        break;
                    }
                    // the curve handles' numbering can be shifted like the points'; the file's own
                    // numbering (0) is tried first and a shifted reading only when nothing validates
                    for tol in [1e-9, 5e-5] {
                        // exact first; the 0.05 mm pass only when no reading holds exactly (see the Python)
                        let mut matches: IndexMap<String, Vec<Map<String, Value>>> = IndexMap::new();
                        for mode in modes {
                            let mut trial = sk.clone();
                            trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![grp.clone()] }];
                            let cons = relation_constraints_mode(&mut trial, index, curves, mode, tol, cdelta, stable, None);
                            if !cons.is_empty() {
                                matches.entry(serde_json::to_string(&cons).unwrap()).or_insert(cons);
                                if mode == modes[0] {
                                    break;
                                }
                            }
                        }
                        if matches.len() == 1 {
                            written = Some(matches.into_iter().next().unwrap().1);
                            shift = cdelta;
                            break 'tables;
                        }
                        if !matches.is_empty() {
                            ambiguous = true;
                            break;   // ambiguous at this tolerance: more tolerance won't disambiguate
                        }
                    }
                    if written.is_some() || ambiguous {
                        break;       // written, or ambiguous: another reading must not override either
                    }
                }
                if written.is_some() || ambiguous {
                    break;
                }
            }
            // a relation can number one curve by the point handles and another by the curve
            // records (measured on the samples): every mixed assignment is tried, and only one
            // may validate across all of them
            if written.is_none() && !ambiguous && placed.is_none() {
                let cvs: Vec<(String, u16)> = grp.iter().filter(|h| h.cls == "line" || h.cls == "arc").map(|h| (h.cls.clone(), h.id as u16)).collect();
                if cvs.len() >= 2 {
                    let avail: Vec<Vec<bool>> = cvs.iter().map(|kh| {
                        [false, true].iter().copied().filter(|&u| {
                            if u { sk.srec_of.contains_key(kh) } else { sk.curve_of.contains_key(&(kh.0.clone(), kh.1)) }
                        }).collect()
                    }).collect();
                    if avail.iter().all(|a| !a.is_empty()) {
                        let n = cvs.len();
                        let mut mixed: IndexMap<String, Vec<Map<String, Value>>> = IndexMap::new();
                        for mask in 0..(1usize << n) {
                            let combo: Vec<bool> = (0..n).map(|b| (mask >> b) & 1 == 1).collect();
                            if combo.iter().all(|&u| u) || combo.iter().all(|&u| !u) {
                                continue;   // the uniform readings already ran
                            }
                            let smap: HashMap<(String, u16), bool> = cvs.iter().cloned().zip(combo.iter().copied()).collect();
                            for tol in [1e-9, 5e-5] {
                                let mut mm: IndexMap<String, Vec<Map<String, Value>>> = IndexMap::new();
                                for mode in modes.iter().copied() {
                                    let mut trial = sk.clone();
                                    trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![grp.clone()] }];
                                    let got = relation_constraints_mode(&mut trial, index, curves, mode, tol, 0, false, Some(&smap));
                                    if !got.is_empty() {
                                        mm.entry(serde_json::to_string(&got).unwrap()).or_insert(got);
                                        if mode == modes[0] {
                                            break;
                                        }
                                    }
                                }
                                if !mm.is_empty() {
                                    mixed.extend(mm);
                                    break;
                                }
                            }
                        }
                        if mixed.len() == 1 {
                            written = Some(mixed.into_iter().next().unwrap().1);
                        }
                    }
                }
            }
            if let Some(cons) = written {
                found.push((cons, shift, grp.iter().any(|h| h.cls != "point")));
                sk.relations_written += 1;
            } else if !ambiguous && placed.is_none() && matches!(kind, 4 | 5 | 6 | 7 | 8 | 9 | 11 | 12 | 13 | 14 | 25 | 26 | 27 | 28 | 56 | 57)
                && grp.iter().all(|h| relation_operand_resolves(sk, h, &shifts)) {
                retry.push((kind, grp));
            } else if let Some(c) = record_line_tangent(sk, curves, kind, &grp) {
                found.push((vec![c], 0, true));
                sk.relations_written += 1;
            } else {
                skipped += 1;
            }
        }
    }
    for (got, &(rel_kind, ref grp)) in retry_relation_shifts(sk, index, curves, &retry, &modes).into_iter().zip(&retry) {
        if let Some((cons, shift)) = got {
            found.push((cons, shift, grp.iter().any(|h| h.cls != "point")));
            sk.relations_written += 1;
        } else if let Some(c) = record_line_tangent(sk, curves, rel_kind, grp) {
            found.push((vec![c], 0, true));
            sk.relations_written += 1;
        } else {
            skipped += 1;
        }
    }
    // A handle whose curve was not read can still land on some curve one number along where the
    // relation happens to hold. Where nearly all of the sketch reads at the file's own numbers,
    // such a reading names the wrong curve.
    let mut support: HashMap<i64, usize> = HashMap::new();
    for (_, shift, _) in found.iter().filter(|f| f.2) { *support.entry(*shift).or_default() += 1; }
    let own = support.get(&0).copied().unwrap_or(0);
    let mut out = Vec::new();
    for (cons, shift, _) in found {
        // (a tangent to a construction circle moves no curve of the profile: it sizes a polygon's
        // inscribed circle, and holds whichever side is named)
        let sizes_guide = cons.iter().all(|c| c.get("type").is_some_and(|t| t == "tangent")
            && ["a", "b"].iter().any(|k| c.get(*k).and_then(Value::as_u64)
                .and_then(|i| curves.get(i as usize))
                .is_some_and(|curve| curve["type"] == "circle" && curve["construction"] == true)));
        if shift != 0 && !sizes_guide && own >= (4 * support.get(&shift).copied().unwrap_or(0)).max(5) {
            sk.relations_written -= 1;
            skipped += 1;
            continue;
        }
        out.extend(cons);
    }
    sk.relations_skipped = skipped;
    let mut seen: HashSet<String> = HashSet::new();
    out.into_iter()
        .filter(|c| {
            let mut items: Vec<(&String, &Value)> = c.iter().collect();
            items.sort_by(|a, b| a.0.cmp(b.0));
            seen.insert(serde_json::to_string(&items).unwrap())
        })
        .collect()
}
