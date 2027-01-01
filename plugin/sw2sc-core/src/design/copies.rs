use super::*;

/// The features from `at` on, and the sketches they are drawn on, moved ahead of the last solid copy
/// of the sheet.
pub(super) fn before_solid(out: &mut Vec<Value>, copies: &mut [(usize, String, String)], at: usize) {
    let Some(to) = out[..at.min(out.len())].iter().rposition(|g| g["type"].as_str() == Some("box") && g["name"].as_str().is_some_and(|n| n.ends_with(" (solid)"))) else { return };
    let moved: Vec<Value> = out.drain(at..).collect();
    let drawn: Vec<i64> = moved.iter().filter_map(|g| g["sketch"].as_i64()).collect();
    let mut first: Vec<Value> = Vec::new();
    for k in (to..out.len()).rev() {
        if out[k]["id"].as_i64().is_some_and(|id| drawn.contains(&id)) {
            first.insert(0, out.remove(k));
        }
    }
    first.extend(moved);
    for c in copies.iter_mut().filter(|c| c.0 > to) {
        c.0 += first.len();
    }
    out.splice(to..to, first);
}

/// Where a mirror or a pattern puts what it copies.
#[derive(Clone, Copy, Debug)]
pub(super) enum Move {
    /// Mirrored about the plane through this point with this normal.
    Mirror([f64; 3], [f64; 3]),
    /// Moved by this.
    Shift([f64; 3]),
}

impl Move {
    pub(super) fn dir(&self, v: [f64; 3]) -> [f64; 3] {
        match self {
            Move::Mirror(_, n) => {
                let d: f64 = (0..3).map(|k| v[k] * n[k]).sum();
                [0, 1, 2].map(|k| v[k] - 2.0 * d * n[k])
            }
            Move::Shift(_) => v,
        }
    }
    pub(super) fn point(&self, p: [f64; 3]) -> [f64; 3] {
        match self {
            Move::Mirror(o, _) => {
                let v = self.dir([0, 1, 2].map(|k| p[k] - o[k]));
                [0, 1, 2].map(|k| o[k] + v[k])
            }
            Move::Shift(s) => [0, 1, 2].map(|k| p[k] + s[k]),
        }
    }
}

/// The moves to each copy of a row or grid (the seed itself left out).
pub(super) fn row_moves(pattern: &Value) -> Vec<Move> {
    let num = |k: &str| pattern[k].as_str().and_then(|s| s.parse::<f64>().ok());
    if pattern["type"].as_str() != Some("rectangular") {
        return vec![];
    }
    let (Some(n1), Some(s1)) = (num("count1"), num("spacing1")) else { return vec![] };
    let (n2, s2) = (num("count2").unwrap_or(1.0), num("spacing2").unwrap_or(0.0));
    let (a, b) = (v3_of(&pattern["dir1"]), if pattern["dir2"].is_array() { v3_of(&pattern["dir2"]) } else { [0.0; 3] });
    let skipped = skipped_steps(pattern);
    let mut out = Vec::new();
    for j in 0..n2.max(1.0) as i64 {
        for i in 0..n1.max(1.0) as i64 {
            if i + j > 0 && !skipped.contains(&(i, j)) {
                out.push(Move::Shift([0, 1, 2].map(|k| i as f64 * s1 * a[k] + j as f64 * s2 * b[k])));
            }
        }
    }
    out
}

/// Rounds or chamfers turned all the way round a circular pattern's axis: one for each of
/// `sources`, on the edges its copies reach that none of `sources` or an earlier copy rounds.
/// None where the pattern isn't a whole turn of equal steps or a source has no edge points.
pub(super) fn turned_rounds(sources: &[Value], pattern: &Value) -> Vec<Value> {
    let count = pattern["count"].as_str().and_then(|s| s.parse::<u32>().ok()).filter(|n| (2..=1000).contains(n));
    let whole = pattern["type"].as_str() == Some("circular") && pattern["angle"].as_str() == Some("360 deg") && pattern["skip"].is_null();
    let Some(count) = count.filter(|_| whole) else { return vec![] };
    if sources.iter().any(|x| !matches!(x["type"].as_str(), Some("fillet" | "chamfer")) || x["edge_radii"].is_array() || x["edges"].as_array().is_none_or(Vec::is_empty)) {
        return vec![];
    }
    let (origin, axis) = (v3_of(&pattern["origin"]), v3_of(&pattern["axis"]));
    let length = (0..3).map(|k| axis[k] * axis[k]).sum::<f64>().sqrt();
    if length < 1e-9 {
        return vec![];
    }
    let n = axis.map(|v| v / length);
    let turn = |p: [f64; 3], angle: f64| -> [f64; 3] {
        let v = [0, 1, 2].map(|k| p[k] - origin[k]);
        let along: f64 = (0..3).map(|k| v[k] * n[k]).sum();
        let cross = [n[1] * v[2] - n[2] * v[1], n[2] * v[0] - n[0] * v[2], n[0] * v[1] - n[1] * v[0]];
        let (s, c) = angle.sin_cos();
        [0, 1, 2].map(|k| origin[k] + v[k] * c + cross[k] * s + n[k] * along * (1.0 - c))
    };
    let points = |x: &Value| -> Vec<[f64; 3]> { x["edges"].as_array().into_iter().flatten().map(v3_of).collect() };
    let near = |a: &[f64; 3], b: &[f64; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3);
    let mut seen: Vec<[f64; 3]> = sources.iter().flat_map(points).collect();
    let mut out = Vec::new();
    for x in sources {
        let mut edges = Vec::new();
        for i in 1..count {
            for p in points(x) {
                let q = turn(p, std::f64::consts::TAU * f64::from(i) / f64::from(count));
                if !seen.iter().any(|s| near(s, &q)) {
                    seen.push(q);
                    edges.push(q);
                }
            }
        }
        if !edges.is_empty() {
            let mut c = x.clone();
            c["edges"] = json!(edges);
            c["edge_names"] = json!([]);
            c["tangent_chain"] = json!(false);
            out.push(c);
        }
    }
    out
}

/// The copies a pattern leaves out, as its steps along each direction (SolidCraft's `skip`: each
/// `[[0, i, j]]`).
pub(super) fn skipped_steps(pattern: &Value) -> Vec<(i64, i64)> {
    pattern["skip"].as_array().into_iter().flatten().filter_map(|s| s.get(0).and_then(Value::as_array)).filter_map(|s| Some((s.get(1)?.as_i64()?, s.get(2)?.as_i64()?))).collect()
}

/// Where a row or grid puts its copies (microns, in order), the same for every way of writing it:
/// both its directions swapped, or a row both ways begun at its other side. None for another.
pub(crate) fn copies_at(pattern: &Value) -> Option<Vec<[i64; 3]>> {
    let mut at: Vec<[i64; 3]> = row_moves(pattern).iter().map(|m| m.point([0.0; 3]).map(|x| (x * 1000.0).round() as i64)).collect();
    at.sort();
    at.dedup();
    (!at.is_empty()).then_some(at)
}

/// Feature types SolidCraft's own mirror and pattern don't take ("cannot be patterned or mirrored
/// yet"), that a copy of them moved does as well.
pub(super) const COPIED: &[&str] = &["sheet_tab", "sheet_flange"];

/// The features named, for SolidCraft's mirror or pattern: where those it doesn't take are put down
/// as copies, without them and without those `put` says are repeated already. A row both ways put
/// down as two (`both_rows`) is both.
pub(super) fn repeated_by_solidcraft(out: &[Value], what: &Value, put: Option<&[i64]>) -> Vec<Value> {
    let bn: HashMap<&str, &Value> = out.iter().map(|x| (x["name"].as_str().unwrap_or(""), x)).collect();
    what.as_array().map_or(vec![], |w| {
        w.iter().filter_map(Value::as_str).flat_map(|n| [bn.get(n), bn.get(format!("{n} (back)").as_str())]).flatten().filter(|g| put.is_none_or(|p| !COPIED.contains(&g["type"].as_str().unwrap_or("")) && !p.contains(&g["id"].as_i64().unwrap_or(0)))).map(|g| g["id"].clone()).collect()
    })
}

/// A row both ways from its seed as two rows, the second numbered `id`: as one grid, SolidCraft
/// makes copies that fall on each other and on the seed, and its cuts can fail on them.
pub(super) fn both_rows(g: &Value, id: i64) -> Option<[Value; 2]> {
    let p = &g["pattern"];
    if !p["dir2"].is_array() {
        return None;
    }
    // (each row with the copies left out along it)
    let skipped = skipped_steps(p);
    let row = |dir: &str, count: &str, spacing: &str, second: bool| {
        let mut r = json!({"type": "rectangular", "dir1": p[dir], "count1": p[count], "spacing1": p[spacing]});
        let skip: Vec<Value> = skipped.iter().filter(|(i, j)| if second { *i == 0 && *j > 0 } else { *j == 0 && *i > 0 }).map(|(i, j)| json!([[0, i.max(j), 0]])).collect();
        if !skip.is_empty() {
            r["skip"] = json!(skip);
        }
        r
    };
    let (mut one, mut back) = (g.clone(), g.clone());
    one["pattern"] = row("dir1", "count1", "spacing1", false);
    back["pattern"] = row("dir2", "count2", "spacing2", true);
    back["id"] = json!(id);
    back["name"] = json!(format!("{} (back)", g["name"].as_str().unwrap_or("")));
    Some([one, back])
}

/// Puts down a copy of every tab and edge flange among the features `what` names, for each of
/// `moves`: a tab as the same outline on its sketch's plane moved, a flange at its edges moved.
/// A copy goes last, or, where its original was built before a cut on a solid copy of the sheet,
/// just before that (the solid takes no tab). Those numbered in `idle` are left out. The
/// features among them built before the first tab or flange (a cut that makes room for it) are
/// repeated before the copies, by SolidCraft's own, as `own` says (its mirror or pattern). Returns
/// those, or None where there was nothing to copy.
#[allow(clippy::too_many_arguments)]
pub(super) fn repeat_sheet(out: &mut Vec<Value>, ids: &mut HashMap<String, i64>, sk_of: &mut HashMap<String, Sketch>, copies: &mut [(usize, String, String)], repeats: &mut HashMap<String, Vec<i64>>, nid: &mut i64, own: &Value, what: &Value, moves: &[Move], idle: &[i64]) -> Option<Vec<i64>> {
    let name = own["name"].as_str().unwrap_or("");
    let mut from: Vec<i64> = Vec::new();
    for s in what.as_array().into_iter().flatten().filter_map(Value::as_str) {
        // (a feature put down as several has the others numbered: `Tab1 (2)`)
        let more = format!("{s} (");
        from.extend(out.iter().filter(|g| COPIED.contains(&g["type"].as_str().unwrap_or("")) && g["name"].as_str().is_some_and(|n| n == s || (n.starts_with(&more) && n[more.len()..].trim_end_matches(')').parse::<u32>().is_ok()))).filter_map(|g| g["id"].as_i64()));
        from.extend(repeats.get(s).into_iter().flatten());
    }
    if from.is_empty() || moves.is_empty() {
        return None;
    }
    // where an original's copy goes
    let place = |out: &[Value], at: usize| out[at..].iter().position(|g| g["type"].as_str() == Some("box") && g["name"].as_str().is_some_and(|n| n.ends_with(" (solid)"))).map_or(out.len(), |k| at + k);
    let mut before: Vec<i64> = Vec::new();
    if let Some(at) = from.iter().filter_map(|id| out.iter().position(|g| g["id"].as_i64() == Some(*id))).min() {
        before = repeated_by_solidcraft(&out[..at], what, Some(&[])).iter().filter_map(Value::as_i64).collect();
        if !before.is_empty() {
            let mut g = own.clone();
            g["id"] = json!(*nid);
            g["name"] = json!(format!("{name} (before)"));
            g["features"] = json!(before);
            *nid += 1;
            let to = place(out, at);
            for c in copies.iter_mut().filter(|c| c.0 > to) {
                c.0 += 1;
            }
            out.insert(to, g);
        }
    }
    let mut put: Vec<i64> = Vec::new();
    for (m, mv) in moves.iter().enumerate() {
        // what each original's copy is, for a flange standing on a copied tab
        let mut now: Vec<(i64, i64)> = Vec::new();
        for &id in &from {
            let Some(at) = out.iter().position(|g| g["id"].as_i64() == Some(id)) else { continue };
            let mut g = out[at].clone();
            let num = *nid + if g["type"].as_str() == Some("sheet_tab") { 1 } else { 0 };
            if idle.contains(&num) {
                *nid = num + 1;
                continue;
            }
            let label = |n: &str| if m == 0 { format!("{n} {name}") } else { format!("{n} {name} {}", m + 1) };
            let mut new: Vec<Value> = Vec::new();
            if g["type"].as_str() == Some("sheet_tab") {
                let Some(sk) = out.iter().find(|x| x["id"] == g["sketch"]) else { continue };
                let mut sk = sk.clone();
                let old = sk["name"].as_str().unwrap_or("").to_string();
                let p = &mut sk["plane"]["plane"];
                p["origin"] = json!(mv.point(v3_of(&p["origin"])));
                p["x_dir"] = json!(mv.dir(v3_of(&p["x_dir"])));
                p["y_dir"] = json!(mv.dir(v3_of(&p["y_dir"])));
                sk["id"] = json!(*nid);
                sk["name"] = json!(label(&old));
                g["sketch"] = json!(*nid);
                if let Some(s) = sk_of.get(&old).cloned() {
                    sk_of.insert(label(&old), s);
                    ids.insert(label(&old), *nid);
                }
                now.push((out.iter().find(|x| x["name"] == json!(old)).and_then(|x| x["id"].as_i64()).unwrap_or(0), *nid));
                *nid += 1;
                new.push(sk);
            } else {
                g["edges"] = json!(g["edges"].as_array().map_or(vec![], |e| e.iter().map(|p| mv.point(v3_of(p))).collect::<Vec<_>>()));
                // (its edges named after the tab it stands on: after the tab's copy)
                let names: Vec<Option<String>> = g["edge_names"].as_array().map_or(vec![], |e| e.iter().map(|n| renumbered(n.as_str().unwrap_or(""), &now)).collect());
                g["edge_names"] = json!(names.into_iter().collect::<Option<Vec<String>>>().unwrap_or_default());
                if matches!(mv, Move::Mirror(..)) {
                    // walked the other way round, the edge starts where it ended
                    let o = g.as_object_mut().unwrap();
                    for (a, b) in [("start_setback", "end_setback"), ("start_extension", "end_extension")] {
                        let (x, y) = (o.remove(a), o.remove(b));
                        if let Some(y) = y {
                            o.insert(a.into(), y);
                        }
                        if let Some(x) = x {
                            o.insert(b.into(), x);
                        }
                    }
                }
            }
            g["name"] = json!(label(g["name"].as_str().unwrap_or("")));
            g["id"] = json!(*nid);
            now.push((id, *nid));
            put.push(*nid);
            *nid += 1;
            new.push(g);
            let to = place(out, at);
            for c in copies.iter_mut().filter(|c| c.0 > to) {
                c.0 += new.len();
            }
            out.splice(to..to, new);
        }
    }
    repeats.insert(name.to_string(), put);
    Some(before)
}

/// An edge's name with the features it is named after (`F12:…`) replaced as `now` says; None where
/// it names another.
pub(super) fn renumbered(name: &str, now: &[(i64, i64)]) -> Option<String> {
    let mut out = String::new();
    let mut rest = name;
    let mut start = true;
    while let Some(c) = rest.chars().next() {
        let digits = rest[c.len_utf8()..].chars().take_while(char::is_ascii_digit).count();
        if c == 'F' && start && digits > 0 {
            let id: i64 = rest[1..1 + digits].parse().ok()?;
            out.push_str(&format!("F{}", now.iter().find(|x| x.0 == id)?.1));
            rest = &rest[1 + digits..];
            start = false;
        } else {
            out.push(c);
            start = !c.is_alphanumeric();
            rest = &rest[c.len_utf8()..];
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Every string in `v` that is `from` made `to` (a body's name, in a feature naming it).
pub(super) fn rename_body(v: &mut Value, from: &str, to: &str) {
    match v {
        Value::String(s) if s == from => *s = to.to_string(),
        Value::Array(a) => a.iter_mut().for_each(|x| rename_body(x, from, to)),
        Value::Object(o) => o.iter_mut().filter(|(k, _)| k.as_str() != "name").for_each(|(_, x)| rename_body(x, from, to)),
        _ => {}
    }
}

/// `loose_curves_construction` on a design so far, at its end or where it stops for a pick (the
/// edges a fillet there could take are those of the solid built with it).
pub(super) fn loose_curves(mut out: Vec<Value>, ids: &HashMap<String, i64>, sk_of: &HashMap<String, Sketch>) -> Vec<Value> {
    loose_curves_construction(&mut out, ids, sk_of);
    patterned_profiles(&mut out);
    out
}

/// An extrude of every circle of a sketch with a pattern, all apart, takes the sketch's drawn area
/// rather than the circles by name: more copies than there are now would not be among those.
pub(super) fn patterned_profiles(out: &mut [Value]) {
    let whole: Vec<usize> = (0..out.len()).filter(|&n| {
        let g = &out[n];
        if g["type"] != "extrude" || g["profiles"]["type"] != "curves" { return false; }
        let Some(sk) = out.iter().find(|f| f["type"] == "sketch" && f["id"] == g["sketch"]).map(|f| &f["sketch"]) else { return false };
        if sk["patterns"].as_array().is_none_or(Vec::is_empty) { return false; }
        let drawn: Vec<&Value> = sk["curves"].as_array().into_iter().flatten().filter(|c| c["construction"] != true).collect();
        let mut loops: Vec<Vec<&str>> = g["profiles"]["loops"].as_array().into_iter().flatten()
            .map(|l| l.as_array().into_iter().flatten().filter_map(Value::as_str).collect()).collect();
        let mut own: Vec<Vec<&str>> = drawn.iter().filter_map(|c| c["id"].as_str().map(|id| vec![id])).collect();
        loops.sort();
        own.sort();
        if loops != own || drawn.iter().any(|c| c["type"] != "circle") { return false; }
        let rings: Vec<[f64; 3]> = drawn.iter().map(|c| {
            let at = &sk["points"][c["c"].as_u64().unwrap() as usize]["pos"];
            [&at[0], &at[1], &c["r"]].map(|v| v.as_f64().unwrap())
        }).collect();
        rings.iter().enumerate().all(|(n, a)| rings[..n].iter().all(|b| (a[0] - b[0]).hypot(a[1] - b[1]) > a[2] + b[2] + 1e-6))
    }).collect();
    for n in whole { out[n]["profiles"] = json!({"type": "drawn_material"}); }
}

/// Whether a path of segments runs both inside and outside a closed polygon (by points along it,
/// its ends left out: one that only touches the polygon doesn't cross it).
pub(super) fn crosses(path: &[(f64, f64)], poly: &Poly) -> bool {
    let at: Vec<bool> = path
        .windows(2)
        .flat_map(|s| (0..32).map(move |i| {
            let t = (i as f64 + 0.5) / 32.0;
            (s[0].0 + (s[1].0 - s[0].0) * t, s[0].1 + (s[1].1 - s[0].1) * t)
        }))
        .map(|p| inside(p, poly))
        .collect();
    at.contains(&true) && at.contains(&false)
}

/// In a sketch only extrudes and base flanges from its loops use, a line or arc in no closed loop
/// that crosses a hole of the profile (a helper from a hole's centre to a side, say) is made
/// construction: SolidCraft (0.57 on) otherwise takes the loops it crosses for no holes. One that
/// stays inside a hole, or crosses only the profile's own loop, is left: SolidCraft builds with it.
pub(super) fn loose_curves_construction(out: &mut [Value], ids: &HashMap<String, i64>, sk_of: &HashMap<String, Sketch>) {
    fn mentions(v: &Value, id: i64) -> bool {
        match v {
            Value::Object(m) => m.iter().any(|(k, x)| (k.contains("sketch") && x.as_i64() == Some(id)) || mentions(x, id)),
            Value::Array(a) => a.iter().any(|x| mentions(x, id)),
            _ => false,
        }
    }
    for (name, &id) in ids {
        let Some(sk) = sk_of.get(name) else { continue };
        let users: Vec<&Value> = out.iter().filter(|g| g["type"] != "sketch" && mentions(g, id)).collect();
        let from_loops = |g: &&Value| matches!(g["type"].as_str(), Some("extrude" | "sheet_base")) && g["profiles"]["type"] == "curves";
        if users.is_empty() || !users.iter().all(from_loops) {
            continue;
        }
        let named: BTreeSet<String> = users
            .iter()
            .flat_map(|g| g["profiles"]["loops"].as_array().into_iter().flatten())
            .flat_map(|lp| lp.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from))
            .collect();
        let all = loops(sk);
        // (and every curve a profile names: an open chain closed on a side, say)
        let used: BTreeSet<String> = all.iter().flat_map(|(c, _)| c.iter().cloned()).chain(named.iter().cloned()).collect();
        let holes: Vec<&Poly> = all.iter().filter(|(c, _)| !c.iter().any(|x| named.contains(x))).map(|(_, p)| p).collect();
        let path = |cid: &str| -> Option<Poly> {
            let n: usize = cid[1..].parse::<usize>().ok()?.checked_sub(1)?;
            match &cid[..1] {
                "l" => sk.lines.get(n).map(|&(a, b)| vec![sk.points[&a], sk.points[&b]]),
                "a" => sk.arcs.get(n).map(|_| arc_poly(sk, n)),
                _ => None,
            }
        };
        let through_hole = |cid: &str| path(cid).is_some_and(|pt| holes.iter().any(|h| crosses(&pt, h)));
        let Some(curves) = out.iter_mut().find(|g| g["type"] == "sketch" && g["id"] == id).and_then(|g| g["sketch"]["curves"].as_array_mut()) else { continue };
        for c in curves.iter_mut() {
            let cid = c["id"].as_str().unwrap_or("").to_string();
            if matches!(c["type"].as_str(), Some("line" | "arc")) && !used.contains(&cid) && through_hole(&cid) {
                c["construction"] = json!(true);
            }
        }
    }
}

#[cfg(test)]
mod loose_curves_tests {
    use super::*;

    #[test]
    fn a_line_through_a_hole_of_a_profile_is_construction() {
        // a square with a hole in it and a line from the hole's centre to the square's side
        let mut sk = Sketch::new("S1", 0);
        for (k, p) in [(1, (0.0, 0.0)), (2, (0.04, 0.0)), (3, (0.04, 0.04)), (4, (0.0, 0.04)), (5, (0.02, 0.02)), (6, (0.04, 0.02))] {
            sk.points.insert(k, p);
        }
        sk.lines.extend([(1, 2), (2, 3), (3, 4), (4, 1), (5, 6)]);
        sk.circles.push((5, 0.005));
        let curves = |n: usize| (1..=n).map(|k| json!({"id": format!("l{k}"), "type": "line", "construction": false})).chain([json!({"id": "c1", "type": "circle", "construction": false})]).collect::<Vec<_>>();
        let made = |sk: &Sketch, user: Value| {
            let mut out = vec![json!({"id": 1, "type": "sketch", "sketch": {"curves": curves(5)}}), user];
            loose_curves_construction(&mut out, &HashMap::from([("S1".to_string(), 1)]), &HashMap::from([("S1".to_string(), sk.clone())]));
            out[0]["sketch"]["curves"].as_array().unwrap().iter().filter(|c| c["construction"] == true).map(|c| c["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let extrude = json!({"id": 2, "type": "extrude", "sketch": 1, "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"]]}});
        assert_eq!(made(&sk, extrude.clone()), vec!["l5"]);
        // a sketch something else uses as well (an axis, a path) is left as it is
        let revolve = json!({"id": 2, "type": "revolve", "sketch": 1, "axis": "l5", "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"]]}});
        assert!(made(&sk, revolve).is_empty());
        // a line that stays inside the hole is left: SolidCraft builds with it
        sk.points.insert(6, (0.022, 0.02));
        assert!(made(&sk, extrude).is_empty());
        // and so is one that crosses the circle the profile is made of
        sk.points.insert(6, (0.04, 0.02));
        let boss = json!({"id": 2, "type": "extrude", "sketch": 1, "profiles": {"type": "curves", "loops": [["c1"]]}});
        assert!(made(&sk, boss).is_empty());
    }
}

#[cfg(test)]
mod turned_rounds_tests {
    #[test]
    fn turned_rounds_take_each_edge_once() {
        use super::*;
        // two edges a quarter turn apart, four times round: two are left to round
        let round = json!({"type": "fillet", "edges": [[10.0, 5.0, 0.0], [0.0, 5.0, 10.0]], "edge_names": ["a", "b"], "radius": "r"});
        let pattern = json!({"type": "circular", "origin": [0.0, 0.0, 0.0], "axis": [0.0, 1.0, 0.0], "count": "4", "angle": "360 deg"});
        let got = turned_rounds(std::slice::from_ref(&round), &pattern);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["edges"].as_array().unwrap().len(), 2);
        assert_eq!(got[0]["edge_names"], json!([]));
        // part of a turn could go either way round
        let mut part = pattern.clone();
        part["angle"] = json!("90 deg");
        assert!(turned_rounds(std::slice::from_ref(&round), &part).is_empty());
    }
}
