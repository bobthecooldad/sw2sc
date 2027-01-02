use super::*;

/// One sketch pattern found in the records.
pub(super) struct Copies {
    /// Each curve with its copies, in order.
    pub(super) rows: Vec<Vec<String>>,
    pub(super) pairs: Vec<(usize, u32, u32)>,
    /// Step angle and the index and id of the centre point, or the straight step.
    pub(super) turn: Option<(f64, (usize, u32))>,
    pub(super) shift: (f64, f64),
    /// The dimension that sets the spacing: its constraint and its number.
    pub(super) spacing: Option<(usize, u32)>,
    pub(super) name: String,
}

/// Sketch patterns with their numbers of copies as parameters, circular full turns and straight
/// rows. The file links each curve of a pattern to each of its copies in turn (relation 57; a
/// circle's last copy also to the first). Written only where the rows of one number of copies make
/// as many patterns as there are parameters holding that number.
/// A dimension from a seed line to a point of a copy along a linear pattern's direction is not
/// the spacing but the spacing less (or plus) the seed's own size. Held as written it fights the
/// pattern's fixed step, so it gives the spacing instead: the constraint to replace and the
/// spacing's expression.
pub(super) fn gap_spacing(p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value], pat: &Copies,
               cons: &[Value]) -> Option<(usize, String)> {
    const T: f64 = 1e-6;
    if pat.turn.is_some() || pat.spacing.is_some() {
        return None;
    }
    let length = pat.shift.0.hypot(pat.shift.1) * 1000.0;
    let u = (pat.shift.0 * 1000.0 / length, pat.shift.1 * 1000.0 / length);
    let at: HashMap<u64, (f64, f64)> = index.iter()
        .filter_map(|(pid, i)| p.get(pid).map(|q| (*i as u64, (q.0 * 1000.0, q.1 * 1000.0)))).collect();
    let along = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0) * u.0 + (a.1 - b.1) * u.1;
    let seeds: Vec<u64> = pat.rows.iter().filter_map(|row| curves.iter().find(|c| c["id"] == row[0].as_str()))
        .flat_map(|c| [c["a"].as_u64(), c["b"].as_u64()]).flatten().collect();
    cons.iter().enumerate().find_map(|(k, c)| {
        if c["type"] != "point_line_distance" {
            return None;
        }
        let (param, value) = (c["param"].as_str()?, c["value"].as_f64()?);
        let line = curves.get(c["l"].as_u64()? as usize)?;
        if !pat.rows.iter().any(|row| line["id"] == row[0].as_str()) {
            return None;
        }
        let (a, b) = (*at.get(&line["a"].as_u64()?)?, *at.get(&line["b"].as_u64()?)?);
        if along(b, a).abs() > T {
            return None; // the line does not lie across the pattern's direction
        }
        let q = c["p"].as_u64()?;
        let &(i, seed, _) = pat.pairs.iter().find(|x| index.get(&x.2).is_some_and(|n| *n as u64 == q))?;
        let size = along(*at.get(&(*index.get(&seed)? as u64))?, a);
        let step = i as f64 * length;
        if (step + size - value).abs() > T || size.abs() <= T {
            return None;
        }
        // the seed's size by its own dimension where it has one
        let own = cons.iter().find_map(|d| {
            let (m, n) = (d["p"].as_u64()?, d["q"].as_u64()?);
            (d["type"] == "distance" && seeds.contains(&m) && seeds.contains(&n)
                && (d["value"].as_f64()? - size.abs()).abs() < T && (along(at[&m], at[&n]).abs() - size.abs()).abs() < T)
                .then(|| d["param"].as_str().map(String::from))?
        }).unwrap_or_else(|| repr(round(size.abs(), 9)));
        let sum = format!("{param} {} {own}", if size < 0.0 { "+" } else { "-" });
        Some((k, if i == 1 { sum } else { format!("({sum}) / {i}") }))
    })
}

pub(super) fn write_patterns(sk: &mut Sketch, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value],
                  cons: &mut Vec<Value>, params: &mut Vec<Value>) {
    let mut copies: IndexMap<Handle, Vec<Handle>> = IndexMap::new();
    for g in sk.relations.iter().filter(|r| r.kind == 57).flat_map(|r| &r.groups) {
        let [a, b] = &g[..] else { continue };
        if !copies.contains_key(a) && copies.values().all(|v| !v.contains(a)) { copies.insert(a.clone(), Vec::new()); }
        if let Some(v) = copies.get_mut(a).filter(|v| !v.contains(b)) { v.push(b.clone()); }
    }
    if write_grid(sk, p, index, curves, &copies, cons, params) { return; }
    let mut counts: IndexMap<u32, Vec<(u32, String)>> = IndexMap::new();
    for (name, &count) in &sk.counts {
        if sk.dims.iter().all(|d| d.name != *name) {
            counts.entry(count).or_default().push((number(name), name.clone()));
        }
    }
    let mut found: Vec<Copies> = Vec::new();
    for (count, mut names) in counts {
        names.sort();
        let mine = patterns_of(sk, p, index, curves, &copies, count as usize, names.len(), cons, &found);
        if mine.len() != names.len() { continue; }
        let mut mine = mine;
        // a spacing's dimension is numbered right after its count
        for pat in &mut mine {
            if let Some(at) = pat.spacing.and_then(|(_, m)| names.iter().position(|n| n.0 + 1 == m)) {
                pat.name = names.remove(at).1;
            }
        }
        for pat in mine.iter_mut().filter(|pat| pat.name.is_empty()) { pat.name = names.remove(0).1; }
        found.extend(mine);
    }
    let at = |cid: &str| curves.iter().position(|c| c["id"] == cid).unwrap() as u64;
    let gaps: Vec<Option<(usize, String)>> = found.iter().map(|pat| gap_spacing(p, index, curves, pat, cons)).collect();
    for (n, pat) in found.iter().enumerate() {
        let orbit: HashMap<u64, usize> = pat.rows.iter().enumerate().flat_map(|(r, row)| row.iter().map(move |c| (c, r)))
            .map(|(c, r)| (at(c), r)).collect();
        if let Some((k, _)) = pat.spacing {
            cons[k] = json!({"type": "pattern_spacing", "pattern": format!("pat{}", n + 1), "param": cons[k]["param"],
                             "value": round(pat.shift.0.hypot(pat.shift.1) * 1000.0, 9)});
        }
        if let Some((k, expr)) = &gaps[n] {
            // the dimension is a gap to a copy: the spacing is worked out from it
            let (name, value) = (format!("{}_Spacing{}", param_name(&sk.name, "D0").trim_end_matches("_D0"), n + 1),
                                 round(pat.shift.0.hypot(pat.shift.1) * 1000.0, 9));
            params.push(json!({"name": name, "expr": expr, "model": false, "unit": "mm"}));
            cons[*k] = json!({"type": "pattern_spacing", "pattern": format!("pat{}", n + 1), "param": name, "value": value});
        }
        for c in cons.iter_mut() {
            let of = |k: &str| c[k].as_u64().and_then(|i| orbit.get(&i));
            if c["type"] == "equal" && of("a").is_some() && of("a") == of("b") { *c = Value::Null; }
        }
    }
    if found.is_empty() { return; }
    cons.retain(|c| !c.is_null());
    for (k, c) in cons.iter_mut().enumerate() { c["id"] = json!(format!("k{}", k + 1)); }
    for pat in found {
        let n = pat.rows[0].len();
        let pname = param_name(&sk.name, &pat.name);
        let mut instances = Vec::new();
        for i in 1..n {
            let start = cons.len();
            for (_, a, b) in pat.pairs.iter().filter(|x| x.0 == i) {
                let (centre, angle, offset) = match pat.turn {
                    Some((step, middle)) => (json!(middle.0), i as f64 * step, [0.0, 0.0]),
                    None => (Value::Null, 0.0, [pat.shift.0, pat.shift.1].map(|v| round(i as f64 * v * 1000.0, 9))),
                };
                cons.push(json!({"type": "pattern_point", "p": index[a], "q": index[b], "center": centre,
                                 "angle": angle, "offset": offset, "directions": [null, null]}));
            }
            for row in pat.rows.iter().filter(|row| row[0].starts_with('c')) {
                cons.push(json!({"type": "pattern_radius", "a": at(&row[0]), "b": at(&row[i])}));
            }
            let ids: Vec<String> = (start + 1..=cons.len()).map(|k| format!("k{k}")).collect();
            for (c, id) in cons[start..].iter_mut().zip(&ids) { c["id"] = json!(id); }
            let own = |pid: &u32| if index[pid] == 0 { "origin".to_string() } else { format!("p{pid}") };
            instances.push(json!({"constraints": ids, "curves": pat.rows.iter().map(|row| &row[i]).collect::<Vec<_>>(), "index": [i, 0],
                                  "points": pat.pairs.iter().filter(|x| x.0 == i).map(|(_, a, b)| [own(a), own(b)]).collect::<Vec<_>>()}));
        }
        let mut out = json!({"id": format!("pat{}", sk.patterns.len() + 1), "entities": pat.rows.iter().map(|row| &row[0]).collect::<Vec<_>>(),
            "instances": instances});
        match pat.turn {
            Some((step, middle)) => {
                out["count_expression"] = json!(pname);
                out["kind"] = json!({"type": "circular", "center": if middle.0 == 0 { 0 } else { middle.1 }, "count": n,
                                     "angle": 360.0, "alignment": "right", "reversed": step < 0.0});
            }
            None => {
                let length = pat.shift.0.hypot(pat.shift.1);
                let spacing = round(length * 1000.0, 9);
                out["expressions"] = json!({"count": pname});
                out["kind"] = json!({"type": "rectangular", "dir": [round(pat.shift.0 / length, 12) + 0.0, round(pat.shift.1 / length, 12) + 0.0],
                    "dir2": null, "direction": null, "direction2": null, "count": n, "spacing": spacing, "count2": 1,
                    "spacing2": spacing, "alignment": "right", "alignment2": "right", "reversed": false, "reversed2": false});
            }
        }
        sk.patterns.push(out);
        params.push(json!({"name": pname, "expr": n.to_string(), "model": true, "unit": ""}));
    }
}

/// A pattern two ways: two counts whose product is a circle and its copies, standing in a grid
/// from it. Each way's spacing is the dimension from the circle to its neighbour that way.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_grid(sk: &mut Sketch, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value],
              copies: &IndexMap<Handle, Vec<Handle>>, cons: &mut Vec<Value>, params: &mut Vec<Value>) -> bool {
    let mut names: Vec<(u32, String, usize)> = sk.counts.iter().filter(|(name, _)| sk.dims.iter().all(|d| d.name != **name))
        .map(|(name, &n)| (number(name), name.clone(), n as usize)).collect();
    names.sort();
    let [first, second] = &names[..] else { return false };
    if first.2 < 2 || second.2 < 2 { return false; }
    let Some((seed, others)) = copies.iter().find(|(_, v)| v.len() + 1 == first.2 * second.2) else { return false };
    let circle = |h: &Handle| {
        let cid = sk.curve_of.get(&curve_key(&h.cls, h.id))?;
        let &(centre, r) = sk.circles.get(cid.strip_prefix('c')?.parse::<usize>().ok()?.checked_sub(1)?)?;
        Some((cid.clone(), centre, r))
    };
    let Some(all) = std::iter::once(seed).chain(others).map(circle).collect::<Option<Vec<_>>>() else { return false };
    let (from, radius) = (p[&all[0].1], all[0].2);
    if all.iter().any(|c| (c.2 - radius).abs() > 1e-9 || !index.contains_key(&c.1)) { return false; }
    let mut ways: Vec<(f64, f64)> = all[1..].iter().map(|c| (p[&c.1].0 - from.0, p[&c.1].1 - from.1)).collect();
    ways.sort_by(|a, b| a.0.hypot(a.1).total_cmp(&b.0.hypot(b.1)));
    let Some(&s) = ways.first() else { return false };
    let Some(&t) = ways.iter().find(|t| (t.0 * s.1 - t.1 * s.0).abs() > 1e-9) else { return false };
    let place = |i: usize, j: usize, a: (f64, f64), b: (f64, f64)| {
        let at = (from.0 + i as f64 * a.0 + j as f64 * b.0, from.1 + i as f64 * a.1 + j as f64 * b.1);
        all.iter().position(|c| (p[&c.1].0 - at.0).hypot(p[&c.1].1 - at.1) < 1e-8)
    };
    // the way the first count runs, and the second's
    let Some((u, v, grid)) = [(s, t), (t, s)].into_iter().find_map(|(u, v)| {
        let grid: Vec<([usize; 2], usize)> = (0..first.2).flat_map(|i| (0..second.2).map(move |j| (i, j)))
            .map(|(i, j)| place(i, j, u, v).map(|c| ([i, j], c))).collect::<Option<_>>()?;
        Some((u, v, grid))
    }) else { return false };
    let at = |cid: &str| curves.iter().position(|c| c["id"] == cid).map(|i| i as u64);
    let Some(drawn) = all.iter().map(|c| at(&c.0)).collect::<Option<Vec<_>>>() else { return false };
    let id = format!("pat{}", sk.patterns.len() + 1);
    let length = |w: (f64, f64)| w.0.hypot(w.1);
    for (way, step, is_second) in [(u, grid.iter().find(|g| g.0 == [1, 0]), false), (v, grid.iter().find(|g| g.0 == [0, 1]), true)] {
        let Some(&(_, next)) = step else { return false };
        let ends = [from, p[&all[next].1]];
        let spot = |c: &Value, k: &str| c[k].as_u64().and_then(|i| index.iter().find(|x| *x.1 as u64 == i)).map(|x| p[x.0]);
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) < 1e-8;
        if let Some(c) = cons.iter_mut().find(|c| {
            let (Some(a), Some(b)) = (spot(c, "p"), spot(c, "q")) else { return false };
            c["type"].as_str().is_some_and(|t| t.starts_with("distance")) && c["param"].is_string()
                && (near(a, ends[0]) && near(b, ends[1]) || near(a, ends[1]) && near(b, ends[0]))
        }) {
            let mut spacing = json!({"type": "pattern_spacing", "pattern": id, "param": c["param"],
                                     "value": round(length(way) * 1000.0, 9), "id": c["id"]});
            if is_second { spacing["second"] = json!(true); }
            *c = spacing;
        }
    }
    cons.retain(|c| !(c["type"] == "equal" && c["a"].as_u64().is_some_and(|a| drawn.contains(&a))
        && c["b"].as_u64().is_some_and(|b| drawn.contains(&b))));
    for (k, c) in cons.iter_mut().enumerate() { c["id"] = json!(format!("k{}", k + 1)); }
    let own = |pid: u32| if index[&pid] == 0 { "origin".to_string() } else { format!("p{pid}") };
    let mut instances = Vec::new();
    for &([i, j], c) in grid.iter().filter(|g| g.0 != [0, 0]) {
        let start = cons.len();
        let offset = [i as f64 * u.0 + j as f64 * v.0, i as f64 * u.1 + j as f64 * v.1].map(|w| round(w * 1000.0, 9));
        cons.push(json!({"type": "pattern_point", "p": index[&all[0].1], "q": index[&all[c].1], "center": null,
                         "angle": 0.0, "offset": offset, "directions": [null, null]}));
        cons.push(json!({"type": "pattern_radius", "a": drawn[0], "b": drawn[c]}));
        let ids: Vec<String> = (start + 1..=cons.len()).map(|k| format!("k{k}")).collect();
        for (c, id) in cons[start..].iter_mut().zip(&ids) { c["id"] = json!(id); }
        instances.push(json!({"constraints": ids, "curves": [all[c].0], "index": [i, j],
                              "points": [[own(all[0].1), own(all[c].1)]]}));
    }
    let dir = |w: (f64, f64)| [round(w.0 / length(w), 12) + 0.0, round(w.1 / length(w), 12) + 0.0];
    let names = [param_name(&sk.name, &first.1), param_name(&sk.name, &second.1)];
    sk.patterns.push(json!({"id": id, "entities": [all[0].0], "instances": instances,
        "expressions": {"count": names[0], "count2": names[1]},
        "kind": {"type": "rectangular", "dir": dir(u), "dir2": dir(v), "direction": null, "direction2": null,
                 "count": first.2, "spacing": round(length(u) * 1000.0, 9), "count2": second.2,
                 "spacing2": round(length(v) * 1000.0, 9), "alignment": "right", "alignment2": "right",
                 "reversed": false, "reversed2": false}}));
    for (name, way) in names.into_iter().zip([first, second]) {
        params.push(json!({"name": name, "expr": way.2.to_string(), "model": true, "unit": ""}));
    }
    true
}

/// The number in a dimension's name ("D12").
pub(super) fn number(name: &str) -> u32 {
    name.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0)
}

/// `patterns_at` with the curve handles as the file numbers them, then shifted to where the
/// sketch's curve ids start: the rows must still turn or shift onto each other.
#[allow(clippy::too_many_arguments)]
pub(super) fn patterns_of(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value],
               copies: &IndexMap<Handle, Vec<Handle>>, count: usize, names: usize, cons: &[Value], others: &[Copies]) -> Vec<Copies> {
    std::iter::once(0).chain(curve_shifts(sk))
        .map(|shift| patterns_at(sk, p, index, curves, copies, shift, count, names, cons, others))
        .find(|found| !found.is_empty()).unwrap_or_default()
}

/// The patterns made by the rows of `count` curves; empty where any row is neither turned nor
/// shifted by equal steps, or shares curves or corners.
#[allow(clippy::too_many_arguments)]
pub(super) fn patterns_at(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value],
               copies: &IndexMap<Handle, Vec<Handle>>, shift: i64, count: usize, names: usize, cons: &[Value],
               others: &[Copies]) -> Vec<Copies> {
    let id = |h: &Handle| sk.curve_of.get(&curve_key(&h.cls, u32::try_from(h.id as i64 + shift).ok()?)).cloned();
    let Some(mut rows) = copies.iter().filter(|(_, v)| v.len() == count - 1)
        .map(|(a, v)| std::iter::once(a).chain(v).map(id).collect::<Option<Vec<String>>>())
        .collect::<Option<Vec<_>>>() else { return Vec::new() };
    let flat: HashSet<&String> = rows.iter().flatten().collect();
    if rows.is_empty() || flat.len() != rows.iter().map(Vec::len).sum::<usize>()
        || flat.iter().any(|c| curves.iter().all(|x| x["id"] != c.as_str()))
        || flat.iter().any(|c| others.iter().any(|o| o.rows.iter().flatten().any(|x| x == *c))) { return Vec::new(); }
    let of = |cid: &str| cid[1..].parse::<usize>().unwrap() - 1;
    let points = |cid: &String| match &cid[..1] {
        "c" => vec![sk.circles[of(cid)].0],
        "a" => { let a = sk.arcs[of(cid)]; vec![a.2, a.0, a.1] }
        _ => { let l = sk.lines[of(cid)]; vec![l.0, l.1] }
    };
    if rows.iter().any(|row| row.iter().any(|c| c[..1] != row[0][..1]
        || c.starts_with('c') && (sk.circles[of(c)].1 - sk.circles[of(&row[0])].1).abs() > 1e-9)) { return Vec::new(); }
    let drawn = |row: &Vec<String>| row.iter().map(points).collect::<Vec<_>>();
    let middle = |centre: (f64, f64)| p.iter().filter(|(_, at)| (at.0 - centre.0).hypot(at.1 - centre.1) < 1e-8)
        .filter_map(|(pid, _)| index.get(pid).map(|&i| (i, *pid))).min();
    let (mut turning, mut shifted) = (Vec::new(), Vec::new());
    for (r, row) in rows.iter_mut().enumerate() {
        if full_turn(p, &[drawn(row)], count).is_some_and(|t| middle(t.1).is_some()) {
            turning.push(r);
        } else {
            let first = p[&points(&row[0])[0]];
            let far = |c: &String| { let q = p[&points(c)[0]]; (q.0 - first.0).hypot(q.1 - first.1) };
            row[1..].sort_by(|a, b| far(a).total_cmp(&far(b)));
            if straight(p, &[drawn(row)]).is_none() { return Vec::new(); }
            shifted.push(r);
        }
    }
    // turned curves: one pattern, or with several numbers one for each set of joined curves
    let mut sets: Vec<Vec<usize>> = Vec::new();
    for &r in &turning {
        let joined = |set: &Vec<usize>| names == 1
            || set.iter().any(|&s| points(&rows[s][0]).iter().any(|a| points(&rows[r][0]).contains(a)));
        let (mut with, apart): (Vec<_>, Vec<_>) = sets.into_iter().partition(joined);
        let mut set: Vec<usize> = with.drain(..).flatten().collect();
        set.push(r);
        sets = apart;
        sets.push(set);
    }
    sets.sort_by_key(|set| set.iter().min().copied());
    // shifted curves: a pattern for each spacing dimension; the rest go with an equal step
    let steps: HashMap<usize, ((f64, f64), Vec<(usize, u32, u32)>)> =
        shifted.iter().map(|&r| (r, straight(p, &[drawn(&rows[r])]).unwrap())).collect();
    let spacing = |r: usize| {
        let ((dx, dy), pairs) = &steps[&r];
        let length = dx.hypot(*dy) * 1000.0;
        cons.iter().enumerate().find_map(|(k, c)| {
            // by position: the dimension may sit on points of its own over the centres
            let at = |k: &str| c[k].as_u64().and_then(|i| index.iter().find(|x| *x.1 as u64 == i)).map(|x| p[x.0]);
            let (a, b) = (at("p")?, at("q")?);
            let near = |x: &u32, y: (f64, f64)| (p[x].0 - y.0).hypot(p[x].1 - y.1) < 1e-8;
            let next = pairs.iter().any(|&(i, x, y)| i == 1 && (near(&x, a) && near(&y, b) || near(&x, b) && near(&y, a)));
            if !next || !c["type"].as_str()?.starts_with("distance") || (c["value"].as_f64()? - length).abs() > 1e-6 { return None; }
            let dim = sk.dims.iter().find(|d| c["param"] == param_name(&sk.name, &d.name).as_str())?;
            Some((k, number(&dim.name)))
        })
    };
    let equal = |a: usize, b: usize| (steps[&a].0 .0 - steps[&b].0 .0).hypot(steps[&a].0 .1 - steps[&b].0 .1) < 1e-8;
    let mut lines: Vec<(Vec<usize>, Option<(usize, u32)>)> = Vec::new();
    for &r in &shifted {
        if let Some(dim) = spacing(r) { lines.push((vec![r], Some(dim))); }
    }
    for &r in &shifted {
        if lines.iter().any(|l| l.0.contains(&r)) { continue; }
        match lines.iter_mut().find(|l| equal(l.0[0], r)) {
            Some(l) => l.0.push(r),
            None => lines.push((vec![r], None)),
        }
    }
    lines.sort_by_key(|l| l.0.iter().min().copied());
    let mut out = Vec::new();
    for (set, turned, spacing) in sets.into_iter().map(|s| (s, true, None)).chain(lines.into_iter().map(|l| (l.0, false, l.1))) {
        let own: Vec<Vec<String>> = set.iter().map(|&r| rows[r].clone()).collect();
        let all: Vec<_> = own.iter().map(drawn).collect();
        let (turn, shift, pairs) = if turned {
            let Some((step, centre, mut pairs)) = full_turn(p, &all, count) else { return Vec::new() };
            let Some(middle) = middle(centre) else { return Vec::new() };
            // spokes meet at the centre: it stays where it is in every copy
            pairs.retain(|x| x.1 != x.2 || (p[&x.1].0 - centre.0).hypot(p[&x.1].1 - centre.1) > 1e-8);
            (Some((step, middle)), (0.0, 0.0), pairs)
        } else {
            let Some((shift, pairs)) = straight(p, &all) else { return Vec::new() };
            (None, shift, pairs)
        };
        let ends: HashSet<usize> = pairs.iter().map(|x| index[&x.2]).collect();
        if ends.len() != pairs.len() || ends.contains(&0) || pairs.iter().any(|x| ends.contains(&index[&x.1])) {
            return Vec::new();     // copies that share a corner
        }
        out.push(Copies { rows: own, pairs, turn, shift, spacing, name: String::new() });
    }
    out
}

/// Points the sketch's own curves are drawn through.
pub(super) fn drawn_points(sk: &Sketch) -> HashSet<u32> {
    let mut drawn: HashSet<u32> = sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).flat_map(|(_, l)| [l.0, l.1]).collect();
    drawn.extend(sk.arcs.iter().flat_map(|a| [a.0, a.1, a.2]));
    drawn.extend(sk.circles.iter().map(|c| c.0));
    drawn
}
