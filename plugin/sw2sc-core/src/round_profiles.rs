//! Source-backed sketch alternatives for overlapping rounds and cut corners.
use crate::design::param_name;
use crate::features::{Feature, Sketch};
use serde_json::{json, Value};
use std::collections::BTreeMap;

type P = (f64, f64);
fn dist(a: P, b: P) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}
fn mm(sk: &Sketch, p: u32) -> Option<P> {
    let &(x, y) = sk.points.get(&p)?;
    Some((1000. * x, 1000. * y))
}
fn pair(f: &Feature, op: &Feature, sk: &Sketch) -> Option<(String, String)> {
    if f.kind != "fillet"
        || f.full_round
        || !f.variable_radii_mm.is_empty()
        || !f.radius_mm.is_some_and(|r| r > 0. && r.is_finite())
        || f.edges.len() != 1
    {
        return None;
    }
    let (a, b) = f.edges[0];
    if !a.side || !b.side || a.fid != op.fid || b.fid != op.fid {
        return None;
    }
    Some((
        sk.numbered.get(&a.v)?.clone(),
        sk.numbered.get(&b.v)?.clone(),
    ))
}
fn li(s: &str) -> Option<usize> {
    s.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)
}
fn ai(s: &str) -> Option<usize> {
    s.strip_prefix('a')?.parse::<usize>().ok()?.checked_sub(1)
}
fn intersections(a: P, ra: f64, b: P, rb: f64) -> Vec<P> {
    let d = dist(a, b);
    if d <= 1e-9 || d >= ra + rb - 1e-9 || d <= (ra - rb).abs() + 1e-9 {
        return vec![];
    }
    let u = ((b.0 - a.0) / d, (b.1 - a.1) / d);
    let x = (ra * ra - rb * rb + d * d) / (2. * d);
    let h = (ra * ra - x * x).max(0.).sqrt();
    [1., -1.]
        .map(|s| (a.0 + x * u.0 - s * h * u.1, a.1 + x * u.1 + s * h * u.0))
        .to_vec()
}
#[derive(Clone)]
pub struct RevolvePlan {
    shoulder: String,
    neck: String,
    arc: String,
    outer: u32,
    arc_end: u32,
    p: P,
    c1: P,
    c2: P,
    t: P,
    r1: f64,
    r2: f64,
    first: String,
    second: String,
}
pub fn revolve_plan(
    op: &Feature,
    sk: &Sketch,
    first: &Feature,
    second: &Feature,
) -> Option<RevolvePlan> {
    let (a, b) = pair(first, op, sk)?;
    let (c, d) = pair(second, op, sk)?;
    let common: Vec<_> = [&a, &b]
        .into_iter()
        .filter(|x| **x == c || **x == d)
        .collect();
    if common.len() != 1 {
        return None;
    }
    let neck = common[0].clone();
    let shoulder = if a == neck { b } else { a };
    let arc = if c == neck { d } else { c };
    let &(s0, s1) = sk.lines.get(li(&shoulder)?)?;
    let &(n0, n1) = sk.lines.get(li(&neck)?)?;
    let &(aa, ab, ac) = sk.arcs.get(ai(&arc)?)?;
    let common: Vec<_> = [s0, s1]
        .into_iter()
        .filter(|p| *p == n0 || *p == n1)
        .collect();
    let far: Vec<_> = [n0, n1]
        .into_iter()
        .filter(|p| *p == aa || *p == ab)
        .collect();
    if common.len() != 1 || far.len() != 1 || common[0] == far[0] {
        return None;
    }
    let outer = if common[0] == s0 { s1 } else { s0 };
    let (q, n, end, center) = (
        mm(sk, outer)?,
        mm(sk, common[0])?,
        mm(sk, far[0])?,
        mm(sk, ac)?,
    );
    let (r1, r2) = (first.radius_mm?, second.radius_mm?);
    if r1.min(r2) <= 0.
        || (q.1 - n.1).abs() > 1e-7
        || (n.0 - end.0).abs() > 1e-7
        || center.0.abs() > 1e-7
        || ((q.0 - n.0).abs() - r1).abs() > 1e-7
        || n.0 * q.0 <= 0.
        || (end.1 - n.1).abs() <= r1 + 1e-7
    {
        return None;
    }
    let side = if n.0 > 0. { 1. } else { -1. };
    let direction = if end.1 > n.1 { 1. } else { -1. };
    let radius = dist(center, end);
    if radius <= r2 || (dist(center, mm(sk, aa)?) - radius).abs() > 1e-6 {
        return None;
    }
    let radicand = (radius + r2).powi(2) - (n.0.abs() + r2).powi(2);
    if radicand <= 0. {
        return None;
    }
    let ideal_y = center.1 - direction * radicand.sqrt();
    let p = (n.0, n.1 + direction * r1);
    if direction * (p.1 - ideal_y) <= 1e-7 {
        return None;
    }
    let target = (side * (n.0.abs() + r2), ideal_y);
    let c2 = intersections(p, r2, center, radius + r2)
        .into_iter()
        .min_by(|a, b| dist(*a, target).total_cmp(&dist(*b, target)))?;
    if side * c2.0 <= 0. {
        return None;
    }
    let t = (
        center.0 + (c2.0 - center.0) * radius / (radius + r2),
        center.1 + (c2.1 - center.1) * radius / (radius + r2),
    );
    Some(RevolvePlan {
        shoulder,
        neck,
        arc,
        outer,
        arc_end: far[0],
        p,
        c1: (q.0, n.1 + direction * r1),
        c2,
        t,
        r1,
        r2,
        first: first.name.clone(),
        second: second.name.clone(),
    })
}
fn index(sk: &Value, key: &str, id: &str) -> Option<usize> {
    sk[key]
        .as_array()?
        .iter()
        .position(|v| v["id"].as_str() == Some(id))
}
fn add_point(sk: &mut Value, name: &str, p: P) -> usize {
    let a = sk["points"].as_array_mut().unwrap();
    let i = a.len();
    a.push(json!({"id":name,"pos":[p.0,p.1],"fixed":false}));
    i
}
fn xy(sk: &Value, i: usize) -> Option<P> {
    let v = &sk["points"][i]["pos"];
    Some((v[0].as_f64()?, v[1].as_f64()?))
}
fn arc(sk: &mut Value, a: usize, b: usize, c: usize) -> Option<(String, usize)> {
    let (p, q, o) = (xy(sk, a)?, xy(sk, b)?, xy(sk, c)?);
    let (a, b) = if (p.0 - o.0) * (q.1 - o.1) - (p.1 - o.1) * (q.0 - o.0) < 0. {
        (b, a)
    } else {
        (a, b)
    };
    let n = sk["counters"]["a"].as_u64().unwrap_or(0) + 1;
    let id = format!("a{n}");
    let cs = sk["curves"].as_array_mut()?;
    let i = cs.len();
    cs.push(json!({"id":id,"type":"arc","a":a,"b":b,"c":c,"construction":false}));
    sk["counters"]["a"] = json!(n);
    Some((id, i))
}
fn constraint(sk: &mut Value, mut c: Value) {
    let cs = sk["constraints"].as_array_mut().unwrap();
    let next = cs
        .iter()
        .filter_map(|c| c["id"].as_str()?.strip_prefix('k')?.parse::<usize>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    c["id"] = json!(format!("k{next}"));
    cs.push(c);
    sk["counters"]["k"] = json!(next);
}
pub fn apply_revolve(
    sk: &mut Value,
    loops: &[Vec<String>],
    p: &RevolvePlan,
    source: &mut Sketch,
) -> Option<Vec<Vec<String>>> {
    if !loops
        .iter()
        .any(|l| [&p.shoulder, &p.neck, &p.arc].iter().all(|n| l.contains(n)))
    {
        return None;
    }
    let (sh, ne, ar) = (
        index(sk, "curves", &p.shoulder)?,
        index(sk, "curves", &p.neck)?,
        index(sk, "curves", &p.arc)?,
    );
    let q = index(sk, "points", &format!("p{}", p.outer))?;
    let end = index(sk, "points", &format!("p{}", p.arc_end))?;
    let a = sk["curves"][ar]["a"].as_u64()? as usize;
    let b = sk["curves"][ar]["b"].as_u64()? as usize;
    if a != end && b != end {
        return None;
    }
    sk["curves"][sh]["construction"] = json!(true);
    sk["curves"][ne]["construction"] = json!(true);
    let pp = add_point(sk, "round_end", p.p);
    let c1 = add_point(sk, "round_center_1", p.c1);
    let c2 = add_point(sk, "round_center_2", p.c2);
    let t = add_point(sk, "round_tangent", p.t);
    sk["curves"][ar][if a == end { "a" } else { "b" }] = json!(t);
    let (an, ai) = arc(sk, q, pp, c1)?;
    let (bn, bi) = arc(sk, pp, t, c2)?;
    constraint(
        sk,
        json!({"type":"radius","c":ai,"param":param_name(&p.first,"D1"),"value":p.r1}),
    );
    constraint(
        sk,
        json!({"type":"radius","c":bi,"param":param_name(&p.second,"D1"),"value":p.r2}),
    );
    constraint(sk, json!({"type":"tangent","a":ai,"b":sh}));
    constraint(sk, json!({"type":"point_on_curve","p":pp,"c":ne}));
    constraint(sk, json!({"type":"tangent","a":bi,"b":ar}));
    let offsets: Vec<_> = source
        .dims
        .iter()
        .filter(|d| d.cls == "sgSkOffsetDim" && d.handles.is_empty())
        .collect();
    let matches: Vec<_> = offsets
        .iter()
        .filter(|d| (d.value.abs() * 1000. - p.r1).abs() < 1e-7)
        .collect();
    if matches.len() == 1 {
        let d = matches[0];
        let (n, v) = (&d.name, d.value);
        let (mut a, mut b) = (
            sk["curves"][sh]["a"].as_u64()? as usize,
            sk["curves"][sh]["b"].as_u64()? as usize,
        );
        if xy(sk, a)?.0 > xy(sk, b)?.0 {
            std::mem::swap(&mut a, &mut b)
        }
        let name = param_name(&source.name, n);
        sk["constraints"]
            .as_array_mut()?
            .retain(|c| c["param"] != name);
        constraint(
            sk,
            json!({"type":"distance_x","p":a,"q":b,"param":name,"value":v.abs()*1000.}),
        );
        if !source.params.iter().any(|v| v["name"] == name) {
            source.params.push(json!({"name":name,"expr":crate::pyfmt::repr(crate::pyfmt::round(v.abs()*1000.,9)),"model":true,"unit":"mm"}));
        }
    }
    let mut out = vec![];
    for lp in loops {
        let n = lp.len();
        if !lp.contains(&p.shoulder) || !lp.contains(&p.neck) {
            out.push(lp.clone());
            continue;
        }
        let mut found = false;
        for (a, b) in [(&p.shoulder, &p.neck), (&p.neck, &p.shoulder)] {
            if let Some(i) = (0..n).find(|&i| lp[i] == *a && lp[(i + 1) % n] == *b) {
                let mut v = if *a == p.shoulder {
                    vec![an.clone(), bn.clone()]
                } else {
                    vec![bn.clone(), an.clone()]
                };
                v.extend((2..n).map(|j| lp[(i + j) % n].clone()));
                out.push(v);
                found = true;
                break;
            }
        }
        if !found {
            return None;
        }
    }
    Some(out)
}
#[derive(Clone)]
pub struct CutPlan {
    corners: Vec<(Vec<String>, Vec<P>, P)>,
    radius: f64,
    name: String,
}
pub fn cut_plan(op: &Feature, sk: &Sketch, f: &Feature) -> Option<CutPlan> {
    if f.kind != "fillet"
        || f.full_round
        || !f.variable_radii_mm.is_empty()
        || f.edges.is_empty()
        || op.kind != "cut"
        || op.regions.is_some()
        || op.selected_loops.is_some()
    {
        return None;
    }
    let r = f.radius_mm?;
    if r <= 0. || !r.is_finite() {
        return None;
    }
    let mut corners = vec![];
    let mut used = std::collections::BTreeSet::new();
    for &(a, b) in &f.edges {
        if !a.side || !b.side || a.fid != op.fid || b.fid != op.fid {
            return None;
        }
        let names = vec![
            sk.numbered.get(&a.v)?.clone(),
            sk.numbered.get(&b.v)?.clone(),
        ];
        if names[0] == names[1] || names.iter().any(|n| used.contains(n)) {
            return None;
        }
        let lines = [
            *sk.lines.get(li(&names[0])?)?,
            *sk.lines.get(li(&names[1])?)?,
        ];
        let common: Vec<_> = [lines[0].0, lines[0].1]
            .into_iter()
            .filter(|p| *p == lines[1].0 || *p == lines[1].1)
            .collect();
        if common.len() != 1 {
            return None;
        }
        let corner = common[0];
        let p = mm(sk, corner)?;
        let mut units = vec![];
        for (a, b) in lines {
            let q = mm(sk, if a == corner { b } else { a })?;
            let len = dist(p, q);
            if len <= r + 1e-7 {
                return None;
            }
            units.push(((q.0 - p.0) / len, (q.1 - p.1) / len));
        }
        let (u, v) = (units[0], units[1]);
        if (u.0 * v.0 + u.1 * v.1).abs() > 1e-8 {
            return None;
        }
        let ends = units
            .iter()
            .map(|w| (p.0 + w.0 * r, p.1 + w.1 * r))
            .collect();
        let center = (p.0 + (u.0 + v.0) * r, p.1 + (u.1 + v.1) * r);
        used.extend(names.iter().cloned());
        corners.push((names, ends, center));
    }
    Some(CutPlan {
        corners,
        radius: r,
        name: f.name.clone(),
    })
}
pub fn apply_cut(sk: &mut Value, loops: &[Vec<String>], p: &CutPlan) -> Option<Vec<Vec<String>>> {
    let mut pairs = vec![];
    for (names, ends, center) in &p.corners {
        let ids = [
            index(sk, "curves", &names[0])?,
            index(sk, "curves", &names[1])?,
        ];
        if !loops.iter().any(|l| {
            (0..l.len()).any(|i| {
                (l[i] == names[0] && l[(i + 1) % l.len()] == names[1])
                    || (l[i] == names[1] && l[(i + 1) % l.len()] == names[0])
            })
        }) {
            return None;
        }
        pairs.push((names, ids, ends, *center));
    }
    let mut remap = BTreeMap::new();
    for (_, ids, _, _) in &pairs {
        for &i in ids {
            let mut dup = sk["curves"][i].clone();
            dup["id"] = json!(format!("original_{}", dup["id"].as_str()?));
            dup["construction"] = json!(true);
            let cs = sk["curves"].as_array_mut()?;
            remap.insert(i, cs.len());
            cs.push(dup);
        }
    }
    for c in sk["constraints"].as_array_mut()? {
        let mut keys = vec!["l"];
        match c["type"].as_str()? {
            "parallel" | "tangent" | "equal" | "perpendicular" => keys.extend(["a", "b"]),
            "radius" | "diameter" | "point_on_curve" => keys.push("c"),
            _ => (),
        }
        for key in keys {
            if let Some(n) = c
                .get(key)
                .and_then(Value::as_u64)
                .and_then(|i| remap.get(&(i as usize)))
            {
                c[key] = json!(n)
            }
        }
    }
    let mut out = loops.to_vec();
    for (n, (names, ids, ends, center)) in pairs.into_iter().enumerate() {
        let ps = [
            add_point(sk, &format!("round_cut_{n}_0"), ends[0]),
            add_point(sk, &format!("round_cut_{n}_1"), ends[1]),
        ];
        let cp = add_point(sk, &format!("round_cut_center_{n}"), center);
        let orig = [remap[&ids[0]], remap[&ids[1]]];
        let ends0 = [
            sk["curves"][orig[0]]["a"].as_u64()?,
            sk["curves"][orig[0]]["b"].as_u64()?,
        ];
        let ends1 = [
            sk["curves"][orig[1]]["a"].as_u64()?,
            sk["curves"][orig[1]]["b"].as_u64()?,
        ];
        let common: Vec<_> = ends0.into_iter().filter(|x| ends1.contains(x)).collect();
        if common.len() != 1 {
            return None;
        }
        for (i, id) in ids.into_iter().enumerate() {
            let k = if sk["curves"][id]["a"].as_u64()? == common[0] {
                "a"
            } else {
                "b"
            };
            sk["curves"][id][k] = json!(ps[i]);
        }
        let (an, ai) = arc(sk, ps[0], ps[1], cp)?;
        constraint(
            sk,
            json!({"type":"radius","c":ai,"param":param_name(&p.name,"D1"),"value":p.radius}),
        );
        for i in 0..2 {
            constraint(sk, json!({"type":"point_on_curve","p":ps[i],"c":orig[i]}));
            constraint(sk, json!({"type":"tangent","a":ai,"b":orig[i]}));
        }
        for lp in &mut out {
            if names.iter().all(|n| lp.contains(n)) {
                lp.push(an.clone())
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::FaceRef;

    fn fillet(name: &str, fid: u32, a: u32, b: u32, radius: f64) -> Feature {
        let face = |v| FaceRef { side: true, fid, v };
        Feature {
            kind: "fillet".into(),
            name: name.into(),
            radius_mm: Some(radius),
            edges: vec![(face(a), face(b))],
            ..Feature::default()
        }
    }
    fn axial(y: f64) -> (Sketch, Feature, Feature, Feature) {
        let mut sk = Sketch {
            name: "Profile".into(),
            ..Sketch::default()
        };
        sk.points.extend([
            (1, (-0.002, 0.)),
            (2, (-0.001, 0.)),
            (3, (-0.001, (y - 3.0_f64.sqrt()) / 1000.)),
            (4, (0., y / 1000.)),
            (5, (0., (y + 2.) / 1000.)),
        ]);
        sk.lines = vec![(1, 2), (2, 3)];
        sk.arcs = vec![(3, 5, 4)];
        sk.numbered
            .extend([(1, "l1".into()), (2, "l2".into()), (3, "a1".into())]);
        let op = Feature {
            fid: 10,
            ..Feature::default()
        };
        (
            sk,
            op,
            fillet("First", 10, 1, 2, 1.),
            fillet("Second", 10, 2, 3, 1.),
        )
    }
    #[test]
    fn overlapping_axial_rounds_have_tangent_arcs() {
        let (mut sk, op, a, b) = axial(3.);
        let plan = revolve_plan(&op, &sk, &a, &b).unwrap();
        assert!((dist(plan.p, plan.c2) - 1.).abs() < 1e-9);
        assert!((dist(plan.t, plan.c2) - 1.).abs() < 1e-9);
        assert!((dist(plan.t, (0., 3.)) - 2.).abs() < 1e-9);
        let mut data = json!({"points":[{"id":"p1","pos":[-2,0]},{"id":"p2","pos":[-1,0]},
                 {"id":"p3","pos":[-1,1.267949192431]},{"id":"p4","pos":[0,3]},{"id":"p5","pos":[0,5]}],
             "curves":[{"id":"l1","type":"line","a":0,"b":1},{"id":"l2","type":"line","a":1,"b":2},
                 {"id":"a1","type":"arc","a":2,"b":4,"c":3}],
             "constraints":[],"counters":{"a":1,"k":0,"l":2}});
        let loops = apply_revolve(
            &mut data,
            &[vec!["l1".into(), "l2".into(), "a1".into()]],
            &plan,
            &mut sk,
        )
        .unwrap();
        assert_eq!(loops, vec![vec!["a2", "a3", "a1"]]);
        assert_eq!(data["constraints"][0]["param"], "First_D1");
        assert_eq!(data["constraints"][1]["param"], "Second_D1");
    }
    #[test]
    fn rejects_nonoverlap_and_unrelated_faces() {
        let (sk, op, a, b) = axial(5.);
        assert!(revolve_plan(&op, &sk, &a, &b).is_none());
        let (sk, op, a, mut b) = axial(3.);
        b.edges[0].0.fid = 11;
        assert!(revolve_plan(&op, &sk, &a, &b).is_none());
    }
    #[test]
    fn cut_requires_orthogonal_source_lines() {
        let mut sk = Sketch::default();
        sk.points
            .extend([(1, (0., 0.)), (2, (0.002, 0.)), (3, (0., 0.003))]);
        sk.lines = vec![(1, 2), (1, 3)];
        sk.numbered.extend([(1, "l1".into()), (2, "l2".into())]);
        let op = Feature {
            kind: "cut".into(),
            fid: 20,
            ..Feature::default()
        };
        let f = fillet("Round", 20, 1, 2, 0.5);
        assert!(cut_plan(&op, &sk, &f).is_some());
        sk.points.insert(3, (0.001, 0.003));
        assert!(cut_plan(&op, &sk, &f).is_none());
        sk.points.insert(3, (0., 0.0004));
        assert!(cut_plan(&op, &sk, &f).is_none());
    }
}
