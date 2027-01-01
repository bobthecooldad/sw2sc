use super::*;

/// A row (`n1` placements `s1` apart) or grid (and `n2` rows `s2` apart) among one component's
/// placements, turned alike: the seed (the first in order `seed_ok` allows from which one is
/// found), the copies (each `copy_ok`) and the directions.
#[allow(clippy::type_complexity)]
pub(super) fn find_grid(v: &[&Value], n1: usize, s1: f64, n2: usize, s2: f64, seed_ok: &dyn Fn(i64) -> bool, copy_ok: &dyn Fn(i64) -> bool) -> Option<(i64, Vec<i64>, [f64; 3], Option<[f64; 3]>)> {
    let id = |o: &Value| o["id"].as_i64().unwrap_or(0);
    let pos = |o: &Value| -> [f64; 3] { [0, 1, 2].map(|k| o["transform"][3][k].as_f64().unwrap_or(0.0)) };
    let rot = |o: &Value| -> Vec<f64> { (0..3).flat_map(|i| (0..3).map(move |k| (i, k))).map(|(i, k)| o["transform"][i][k].as_f64().unwrap_or(0.0)).collect() };
    let dist = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();
    let tol = 1e-3 * s1.max(s2).max(1.0);
    for seed in v.iter().filter(|o| seed_ok(id(o))) {
        let (p0, r0) = (pos(seed), rot(seed));
        let alike: Vec<&&Value> = v.iter().filter(|o| id(o) != id(seed) && copy_ok(id(o)) && rot(o).iter().zip(&r0).all(|(a, b)| (a - b).abs() < 1e-6)).collect();
        // the directions: towards each placement that far off
        let dirs = |s: f64| -> Vec<[f64; 3]> {
            alike.iter().map(|o| pos(o)).filter(|q| (dist(*q, p0) - s).abs() <= tol).map(|q| [0, 1, 2].map(|k| (q[k] - p0[k]) / s)).collect()
        };
        let d1s = if n1 > 1 { dirs(s1) } else { vec![[1.0, 0.0, 0.0]] };
        for d1 in d1s {
            let d2s: Vec<Option<[f64; 3]>> = if n2 > 1 { dirs(s2).into_iter().filter(|d| n1 == 1 || dot(*d, d1).abs() < 1.0 - 1e-6).map(Some).collect() } else { vec![None] };
            for d2 in d2s {
                let mut outs = Vec::new();
                for j in 0..n2 {
                    for i in 0..n1 {
                        if i == 0 && j == 0 {
                            continue;
                        }
                        let want = [0, 1, 2].map(|k| p0[k] + i as f64 * s1 * d1[k] + d2.map_or(0.0, |d| j as f64 * s2 * d[k]));
                        if let Some(o) = alike.iter().find(|o| dist(pos(o), want) < tol) {
                            outs.push(id(o));
                        }
                    }
                }
                if outs.len() == n1 * n2 - 1 {
                    return Some((id(seed), outs, d1, d2));
                }
            }
        }
    }
    None
}

/// `n` placements of one component round an axis, `step` degrees apart, turned with it: the seed
/// (the first `seed_ok` allows from which they are found), the copies in order round the axis
/// (each `copy_ok`), a point on the axis and its direction (the copies turn about it the right
/// way round).
#[allow(clippy::type_complexity)]
pub(super) fn find_ring(v: &[&Value], n: usize, step: f64, seed_ok: &dyn Fn(i64) -> bool, copy_ok: &dyn Fn(i64) -> bool) -> Option<(i64, Vec<i64>, [f64; 3], [f64; 3])> {
    let id = |o: &Value| o["id"].as_i64().unwrap_or(0);
    let pos = |o: &Value| -> [f64; 3] { [0, 1, 2].map(|k| o["transform"][3][k].as_f64().unwrap_or(0.0)) };
    // the turn as rows (`m[row][col]`; the transform keeps columns)
    let rot = |o: &Value| -> [[f64; 3]; 3] { [0, 1, 2].map(|r| [0, 1, 2].map(|c| o["transform"][c][r].as_f64().unwrap_or(0.0))) };
    let mul = |a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]| -> [[f64; 3]; 3] { [0, 1, 2].map(|r| [0, 1, 2].map(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum())) };
    let tr = |a: &[[f64; 3]; 3]| -> [[f64; 3]; 3] { [0, 1, 2].map(|r| [0, 1, 2].map(|c| a[c][r])) };
    let apply = |a: &[[f64; 3]; 3], p: [f64; 3]| -> [f64; 3] { [0, 1, 2].map(|r| (0..3).map(|k| a[r][k] * p[k]).sum()) };
    let same = |a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]| (0..3).all(|r| (0..3).all(|c| (a[r][c] - b[r][c]).abs() < 1e-6));
    let theta = step.to_radians();
    for seed in v.iter().filter(|o| seed_ok(id(o))) {
        let (rs, ps) = (rot(seed), pos(seed));
        for cand in v.iter().filter(|o| id(o) != id(seed) && copy_ok(id(o))) {
            // the turn from the seed to this one: by the step, about some axis
            let r = mul(&rot(cand), &tr(&rs));
            let ang = (((r[0][0] + r[1][1] + r[2][2]) - 1.0) / 2.0).clamp(-1.0, 1.0).acos();
            if (ang - theta).abs() > 1e-5 || ang.sin().abs() < 1e-6 {
                continue;
            }
            let s2 = 2.0 * ang.sin();
            let a = [(r[2][1] - r[1][2]) / s2, (r[0][2] - r[2][0]) / s2, (r[1][0] - r[0][1]) / s2];
            // the axis's point: p' = R (p - c) + c, solved across the axis
            let pc = pos(cand);
            let rp = apply(&r, ps);
            let b = [0, 1, 2].map(|k| pc[k] - rp[k]);
            let u = across(a);
            let w = cross(a, u);
            let (al, be) = (1.0 - ang.cos(), ang.sin());
            let (bu, bw) = (dot(b, u), dot(b, w));
            let d = al * al + be * be;
            let (cu, cw) = ((al * bu - be * bw) / d, (be * bu + al * bw) / d);
            let along = dot(ps, a);
            let c = [0, 1, 2].map(|k| cu * u[k] + cw * w[k] + along * a[k]);
            // every copy where the turn by k steps puts the seed
            let size = [0, 1, 2].map(|k| ps[k] - c[k]);
            let tol = 1e-3 * dot(size, size).sqrt().max(1.0);
            let mut rk = r;
            let mut outs = Vec::new();
            for _ in 1..n {
                let want_r = mul(&rk, &rs);
                let q = apply(&rk, size);
                let want_p = [0, 1, 2].map(|k| q[k] + c[k]);
                let Some(o) = v.iter().find(|o| id(o) != id(seed) && copy_ok(id(o)) && same(&rot(o), &want_r) && (0..3).all(|k| (pos(o)[k] - want_p[k]).abs() < tol)) else { break };
                outs.push(id(o));
                rk = mul(&r, &rk);
            }
            if outs.len() == n - 1 {
                return Some((id(seed), outs, c, a));
            }
        }
    }
    None
}

/// The names of the assembly's own (`Local …`) component patterns of every kind, those
/// `add_patterns` doesn't take included (a pattern driven by a part's feature, say).
pub fn local_patterns(sw: &SwFile) -> Vec<String> {
    let Some(kw) = sw.xml("swXmlContents/KeyWords") else { return vec![] };
    let re = Regex::new(r"<Feature\b([^>]*?)/?>").unwrap();
    re.captures_iter(&kw).map(|c| attrs(&c[1])).filter(|a| a.get("Type").is_some_and(|t| (t.starts_with("Local") || t.starts_with("Lokales")) && (t.contains("Pattern") || t.contains("Muster"))))
        .map(|a| a.get("Name").cloned().unwrap_or_default()).collect()
}

/// Whether a KeyWords feature type is a local component pattern, and whether a circular one.
pub(super) fn local_pattern(ty: &str) -> Option<bool> {
    let linear = ty.contains("lineares Muster") || ty.contains("Linear Pattern") || ty.contains("LPattern");
    let circular = ty.contains("Kreismuster") || ty.contains("Circular Pattern") || ty.contains("CirPattern");
    ((ty.starts_with("Lokales") || ty.starts_with("Local")) && (linear || circular)).then_some(circular)
}

/// The assembly's own linear component patterns (`Local Linear
/// Pattern`: KeyWords gives the count as D1 and the spacing as D3), each as a SolidCraft
/// component pattern: the instances it made are the placements of one component in a row, the
/// seed's spacing apart; the pattern keeps them, with its count and spacing as parameters
/// (`<pattern>_D1`, `<pattern>_D3`). A pattern of two directions, of a component also placed
/// elsewhere, or whose row isn't found is left as placements. Returns the patterns taken and the
/// ones left, with why.
pub fn add_patterns(sw: &SwFile, design: &mut Value, ev: &mut dyn crate::verify::Evaluator) -> (Vec<String>, Vec<(String, String)>) {
    let (mut taken, mut left) = (Vec::new(), Vec::new());
    let Some(kw) = sw.xml("swXmlContents/KeyWords") else { return (taken, left) };
    let feat_re = Regex::new(r"(?s)<Feature\b([^>]*?)(/>|>(.*?)</Feature>)").unwrap();
    let dim_re = Regex::new(r#"<Dimension Name="(D\d+)">([^<]*)<"#).unwrap();
    let occs = design["occurrences"].as_array().cloned().unwrap_or_default();
    let mut used: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut next = design["next_id"].as_i64().unwrap_or(1);
    let (mut feats, mut params): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
    // each pattern taken: its name, its features and parameters, the placements it makes
    #[allow(clippy::type_complexity)]
    let mut groups: Vec<(String, std::ops::Range<usize>, std::ops::Range<usize>, Vec<i64>)> = Vec::new();
    let pos = |o: &Value| -> [f64; 3] { [0, 1, 2].map(|k| o["transform"][3][k].as_f64().unwrap_or(0.0)) };
    let rot = |o: &Value| -> Vec<f64> { (0..3).flat_map(|i| (0..3).map(move |k| (i, k))).map(|(i, k)| o["transform"][i][k].as_f64().unwrap_or(0.0)).collect() };
    // the top-level placements a mate names (directly, or a part inside them)
    let mates = crate::mates::read(sw);
    let mated: std::collections::HashSet<i64> = mates
        .iter()
        .flat_map(|m| m.instances.iter().cloned().chain(m.entities.iter().filter_map(|e| e.component.clone())))
        .filter_map(|i| occurrence_for(&occs, &i).and_then(|ch| ch[0]["id"].as_i64()))
        .collect();
    // (without mates read, nothing tells a pattern's copies from other placements)
    let relaxed = !mates.is_empty();
    for c in feat_re.captures_iter(&kw) {
        let a = attrs(&c[1]);
        let (name, ty) = (a.get("Name").cloned().unwrap_or_default(), a.get("Type").cloned().unwrap_or_default());
        let Some(circular) = local_pattern(&ty) else { continue };
        if circular {
            // the count (D1) and the angle between copies (D2) or the whole angle shared evenly
            // (D3; 360°: all round)
            let raw: HashMap<String, f64> = dim_re
                .captures_iter(c.get(3).map_or("", |m| m.as_str()))
                .filter_map(|d| Some((d[1].to_string(), d[2].trim().trim_end_matches('°').trim().replace(',', ".").parse().ok()?)))
                .collect();
            let Some(n) = raw.get("D1").map(|v| v.round() as usize).filter(|n| *n >= 2) else { continue };
            let (step, whole) = match (raw.get("D2"), raw.get("D3")) {
                (Some(&s), _) => (s, if (s * n as f64 - 360.0).abs() < 1e-6 { 360.0 } else { s * (n - 1) as f64 }),
                (None, Some(&t)) => (if (t - 360.0).abs() < 1e-6 { t / n as f64 } else { t / (n - 1) as f64 }, t),
                _ => continue,
            };
            let mut by_comp: Vec<(i64, Vec<&Value>)> = Vec::new();
            for o in occs.iter().filter(|o| o["parent"] == 0 && !used.contains(&o["id"].as_i64().unwrap_or(0))) {
                let cid = o["component"].as_i64().unwrap_or(0);
                match by_comp.iter_mut().find(|c| c.0 == cid) {
                    Some(c) => c.1.push(o),
                    None => by_comp.push((cid, vec![o])),
                }
            }
            by_comp.sort_by_key(|c| (c.1.len() != n, c.0));
            let mut ring = None;
            for (cid, mut v) in by_comp.into_iter().filter(|(_, v)| v.len() >= n) {
                v.sort_by_key(|o| o["name"].as_str().and_then(|s| s.rsplit_once(':')).and_then(|x| x.1.parse::<i64>().ok()).unwrap_or(0));
                let first = occs.iter().find(|o| o["component"].as_i64() == Some(cid)).and_then(|o| o["id"].as_i64());
                let exact = v.len() == n;
                // (as for rows: from its first placement, copies no mate names, unless the
                // component is placed exactly that often)
                let found = find_ring(&v, n, step, &|id| !used.contains(&id) && (exact || Some(id) == first), &|id| !used.contains(&id) && (exact || !(relaxed && mated.contains(&id))));
                if let Some(r) = found.filter(|_| exact || relaxed) {
                    ring = Some((cid, r));
                    break;
                }
            }
            let Some((cid, (_seed, outs, origin, axis))) = ring else {
                left.push((name, "its placements round an axis aren't found".into()));
                continue;
            };
            let (f0, q0) = (feats.len(), params.len());
            let p = name.replace(|ch: char| !ch.is_alphanumeric(), "_");
            let (pn, pa) = (format!("{p}_D1"), format!("{p}_angle"));
            params.push(json!({"name": pn, "expr": format!("{n}"), "unit": "", "model": false, "comment": format!("{name}: count")}));
            params.push(json!({"name": pa, "expr": format!("{} deg", (whole * 1e6).round() / 1e6), "unit": "deg", "model": false, "comment": format!("{name}: angle")}));
            feats.push(json!({"id": next, "name": name, "suppressed": false, "type": "pattern", "features": [],
                              "pattern": {"type": "circular", "origin": origin, "axis": axis, "count": pn, "angle": pa},
                              "components": [cid], "occurrences": outs}));
            next += 1;
            used.extend(outs.iter().copied());
            groups.push((name.clone(), f0..feats.len(), q0..params.len(), outs));
            continue;
        }
        let dims: HashMap<String, f64> = dim_re.captures_iter(c.get(3).map_or("", |m| m.as_str())).filter_map(|d| Some((d[1].to_string(), d[2].trim().replace(',', ".").parse().ok()?))).collect();
        let (Some(&n1), Some(&s1)) = (dims.get("D1"), dims.get("D3")) else { continue };
        // a second direction: count D2, spacing D4
        let (n2, s2) = (dims.get("D2").copied().unwrap_or(1.0), dims.get("D4").copied().unwrap_or(0.0));
        let (n1, n2) = (n1.round() as usize, n2.round().max(1.0) as usize);
        if n1 < 1 || n1 * n2 < 2 || (n1 > 1 && s1 <= 0.0) || (n2 > 1 && s2 <= 0.0) {
            continue;
        }
        let total = n1 * n2;
        // a component placed n1 × n2 times at the top level, on a grid s1 and s2 apart from the
        // placement SolidWorks numbered first (the seed), its placements turned alike
        let mut by_comp: HashMap<i64, Vec<&Value>> = HashMap::new();
        for o in occs.iter().filter(|o| o["parent"] == 0 && !used.contains(&o["id"].as_i64().unwrap_or(0))) {
            by_comp.entry(o["component"].as_i64().unwrap_or(0)).or_default().push(o);
        }
        let mut found: Option<(i64, Vec<i64>, [f64; 3], Option<[f64; 3]>)> = None;
        let mut comps: Vec<_> = by_comp.into_iter().filter(|(_, v)| v.len() == total).collect();
        comps.sort_by_key(|c| c.0);
        let dist = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();
        for (cid, mut v) in comps {
            v.sort_by_key(|o| o["name"].as_str().and_then(|s| s.rsplit_once(':')).and_then(|x| x.1.parse::<i64>().ok()).unwrap_or(0));
            let p0 = pos(v[0]);
            // a direction: towards the nearest other placement that far off (and across `not`)
            let dir_at = |s: f64, not: Option<[f64; 3]>| -> Option<[f64; 3]> {
                v[1..].iter().map(|o| pos(o)).filter(|q| (dist(*q, p0) - s).abs() <= 1e-3 * s.max(1.0)).find_map(|q| {
                    let d = [q[0] - p0[0], q[1] - p0[1], q[2] - p0[2]].map(|x| x / s);
                    not.is_none_or(|n| dot(n, d).abs() < 1.0 - 1e-6).then_some(d)
                })
            };
            let Some(d1) = (if n1 > 1 { dir_at(s1, None) } else { Some([1.0, 0.0, 0.0]) }) else { continue };
            let d2 = if n2 > 1 { match dir_at(s2, (n1 > 1).then_some(d1)) { Some(d) => Some(d), None => continue } } else { None };
            let r0 = rot(v[0]);
            let mut outs = Vec::new();
            for j in 0..n2 {
                for i in 0..n1 {
                    if i == 0 && j == 0 {
                        continue;
                    }
                    let want = [0, 1, 2].map(|k| p0[k] + i as f64 * s1 * d1[k] + d2.map_or(0.0, |d| j as f64 * s2 * d[k]));
                    let tol = 1e-3 * s1.max(s2).max(1.0);
                    if let Some(o) = v[1..].iter().find(|o| dist(pos(o), want) < tol && rot(o).iter().zip(&r0).all(|(a, b)| (a - b).abs() < 1e-6)) {
                        outs.push(o["id"].as_i64().unwrap_or(0));
                    }
                }
            }
            if outs.len() == total - 1 {
                found = Some((cid, outs, d1, d2));
                break;
            }
        }
        // Else a component placed elsewhere too, or a pattern of several seeds: every row or grid
        // among a component's placements whose copies no mate names (SolidWorks drives a
        // pattern's copies by the pattern: they have no mates of their own).
        let mut grids: Vec<(i64, Vec<i64>, [f64; 3], Option<[f64; 3]>)> = found.into_iter().collect();
        if grids.is_empty() && relaxed {
            let mut by_comp: Vec<(i64, Vec<&Value>)> = Vec::new();
            for o in occs.iter().filter(|o| o["parent"] == 0 && !used.contains(&o["id"].as_i64().unwrap_or(0))) {
                let cid = o["component"].as_i64().unwrap_or(0);
                match by_comp.iter_mut().find(|c| c.0 == cid) {
                    Some(c) => c.1.push(o),
                    None => by_comp.push((cid, vec![o])),
                }
            }
            by_comp.sort_by_key(|c| c.0);
            for (cid, mut v) in by_comp.into_iter().filter(|(_, v)| v.len() >= total) {
                v.sort_by_key(|o| o["name"].as_str().and_then(|s| s.rsplit_once(':')).and_then(|x| x.1.parse::<i64>().ok()).unwrap_or(0));
                let mut taken_here: Vec<i64> = Vec::new();
                // (SolidCraft patterns a component from its first placement: the seed must be it)
                let first = occs.iter().find(|o| o["component"].as_i64() == Some(cid)).and_then(|o| o["id"].as_i64());
                loop {
                    let free = |id: i64| !taken_here.contains(&id) && !used.contains(&id);
                    let Some((seed, outs, d1, d2)) = find_grid(&v, n1, s1, n2, s2, &|id| free(id) && Some(id) == first, &|id| free(id) && !mated.contains(&id)) else { break };
                    taken_here.extend(outs.iter().copied());
                    taken_here.push(seed);
                    grids.push((cid, outs, d1, d2));
                    if grids.len() >= MAX_PATTERN_SEEDS {
                        break;
                    }
                }
            }
        }
        if grids.is_empty() {
            left.push((name, "its placements on a row or grid aren't found (a component placed elsewhere too, or several seeds)".into()));
            continue;
        }
        // the count and spacing as parameters, once; a SolidCraft pattern per seed on them
        let (f0, q0) = (feats.len(), params.len());
        let mut gouts: Vec<i64> = Vec::new();
        let p = name.replace(|ch: char| !ch.is_alphanumeric(), "_");
        let (pn, ps, qn, qs) = (format!("{p}_D1"), format!("{p}_D3"), format!("{p}_D2"), format!("{p}_D4"));
        params.push(json!({"name": pn, "expr": format!("{n1}"), "unit": "", "model": false, "comment": format!("{name}: count")}));
        params.push(json!({"name": ps, "expr": format!("{} mm", (s1 * 1e6).round() / 1e6), "unit": "mm", "model": false, "comment": format!("{name}: spacing")}));
        if n2 > 1 {
            params.push(json!({"name": qn, "expr": format!("{n2}"), "unit": "", "model": false, "comment": format!("{name}: count, second direction")}));
            params.push(json!({"name": qs, "expr": format!("{} mm", (s2 * 1e6).round() / 1e6), "unit": "mm", "model": false, "comment": format!("{name}: spacing, second direction")}));
        }
        for (k, (cid, outs, dir, dir2)) in grids.into_iter().enumerate() {
            let mut pat = json!({"type": "rectangular", "dir1": dir, "count1": pn, "spacing1": ps});
            if let Some(d2) = dir2 {
                pat["dir2"] = json!(d2);
                pat["count2"] = json!(qn);
                pat["spacing2"] = json!(qs);
            }
            let fname = if k == 0 { name.clone() } else { format!("{name} ({})", k + 1) };
            feats.push(json!({"id": next, "name": fname, "suppressed": false, "type": "pattern", "features": [],
                              "pattern": pat, "components": [cid], "occurrences": outs}));
            next += 1;
            used.extend(outs.iter().copied());
            gouts.extend(outs.iter().copied());
        }
        groups.push((name.clone(), f0..feats.len(), q0..params.len(), std::mem::take(&mut gouts)));
    }
    if !groups.is_empty() {
        // the check: the placements the patterns make are where SolidWorks has them (each body's
        // centre of mass and the box of all as before); a pattern that would move them stays
        // placements
        // (on the design's stand-in of small cubes: where a placement goes doesn't hang on the
        // part's solid, and a check of the whole design can take minutes)
        let base = proxy_design(design, next);
        let before = ev.evaluate(&base);
        let apply = |set: &[usize]| -> Value {
            let mut d = base.clone();
            let outs: std::collections::HashSet<i64> = set.iter().flat_map(|&g| groups[g].3.iter().copied()).collect();
            if let Some(os) = d["occurrences"].as_array_mut() {
                for o in os.iter_mut().filter(|o| outs.contains(&o["id"].as_i64().unwrap_or(0))) {
                    o["grounded"] = json!(false);
                }
            }
            if let Some(fs) = d["features"].as_array_mut() {
                fs.extend(set.iter().flat_map(|&g| feats[groups[g].1.clone()].iter().cloned()));
            }
            if let Some(ps) = d["params"].as_array_mut() {
                ps.extend(set.iter().flat_map(|&g| params[groups[g].2.clone()].iter().cloned()));
            }
            d["next_id"] = json!(next);
            d
        };
        let near = |a: Option<[f64; 3]>, b: Option<[f64; 3]>| a.zip(b).is_some_and(|(a, b)| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3));
        let mut stays = |set: &[usize]| -> bool {
            let after = ev.evaluate(&apply(set));
            before.as_ref().zip(after.as_ref()).is_some_and(|(b, a)| {
                a.errors.is_empty() && near(a.lo, b.lo) && near(a.hi, b.hi) && near(a.com, b.com) && a.coms.len() == b.coms.len() && a.coms.iter().zip(&b.coms).all(|(x, y)| x.is_none() && y.is_none() || near(*x, *y))
                    && a.boxes.len() == b.boxes.len() && a.boxes.iter().zip(&b.boxes).all(|(x, y)| match (x, y) { (Some(x), Some(y)) => (0..6).all(|k| (x[k] - y[k]).abs() < 1e-3), (None, None) => true, _ => false })
            })
        };
        let all: Vec<usize> = (0..groups.len()).collect();
        let mut keep = all.clone();
        if !stays(&all) {
            keep.clear();
            for g in all {
                let mut t = keep.clone();
                t.push(g);
                if stays(&t) {
                    keep = t;
                } else {
                    left.push((groups[g].0.clone(), "the pattern would move its placements from where SolidWorks has them".to_string()));
                }
            }
        }
        // the design itself with the patterns kept (the stand-in's cubes only checked them)
        if let Some(os) = design["occurrences"].as_array_mut() {
            let outs: std::collections::HashSet<i64> = keep.iter().flat_map(|&g| groups[g].3.iter().copied()).collect();
            for o in os.iter_mut().filter(|o| outs.contains(&o["id"].as_i64().unwrap_or(0))) {
                o["grounded"] = json!(false);
            }
        }
        if let Some(fs) = design["features"].as_array_mut() {
            fs.extend(keep.iter().flat_map(|&g| feats[groups[g].1.clone()].iter().cloned()));
        }
        if let Some(ps) = design["params"].as_array_mut() {
            ps.extend(keep.iter().flat_map(|&g| params[groups[g].2.clone()].iter().cloned()));
        }
        design["next_id"] = json!(next);
        taken = keep.iter().map(|&g| groups[g].0.clone()).collect();
    }
    (taken, left)
}
