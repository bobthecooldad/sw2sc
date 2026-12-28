//! Bounded alternatives for two line chains tangent to concentric circles.
//! These are rebuild candidates, checked against the saved solid by the search.
use crate::features::Sketch;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub struct Plan {
    pub outer: usize,
    pub center: u32,
    pub arcs: Vec<(u32, u32)>,
    pub lines: Vec<usize>,
}

pub fn tangent_regions(sk: &Sketch) -> Option<Plan> {
    if !sk.arcs.is_empty()
        || !sk.ellipses.is_empty()
        || !sk.conics.is_empty()
        || !sk.splines.is_empty()
        || !sk.spatial_lines.is_empty()
        || sk.circles.len() != 2
        || !sk.construction_circles.is_empty()
        || sk.lines.len() > 32
    {
        return None;
    }
    let ((ca, ra), (cb, rb)) = (sk.circles[0], sk.circles[1]);
    let (a, b) = (*sk.points.get(&ca)?, *sk.points.get(&cb)?);
    let dist = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1);
    if !ra.is_finite()
        || !rb.is_finite()
        || dist(a, b) > 1e-9
        || ra.min(rb) <= 0.0
        || (ra - rb).abs() <= 1e-9
    {
        return None;
    }
    let outer = if ra > rb { 0 } else { 1 };
    let (center, radius) = sk.circles[outer];
    let origin = *sk.points.get(&center)?;
    let lines: Vec<_> = sk
        .lines
        .iter()
        .copied()
        .enumerate()
        .filter(|(i, _)| !sk.construction.contains(i))
        .collect();
    if !(4..=24).contains(&lines.len()) {
        return None;
    }
    let mut adj: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(_, (a, b)) in &lines {
        if a == b
            || !sk.points.contains_key(&a)
            || !sk.points.contains_key(&b)
            || adj.get(&a).is_some_and(|ns| ns.contains(&b))
        {
            return None;
        }
        adj.entry(a).or_default().push(b);
        adj.entry(b).or_default().push(a);
    }
    if adj.values().any(|v| !(1..=2).contains(&v.len())) {
        return None;
    }
    let (mut components, mut seen) = (Vec::new(), BTreeSet::<u32>::new());
    for &p in adj.keys() {
        if seen.contains(&p) {
            continue;
        }
        let (mut component, mut todo) = (BTreeSet::new(), vec![p]);
        while let Some(q) = todo.pop() {
            if component.insert(q) {
                todo.extend(&adj[&q]);
            }
        }
        seen.extend(&component);
        let ends: Vec<_> = component
            .into_iter()
            .filter(|q| adj[q].len() == 1)
            .collect();
        if ends.len() != 2 {
            return None;
        }
        components.push(ends);
    }
    if components.len() != 2 {
        return None;
    }
    let mut angle = BTreeMap::new();
    for &p in components.iter().flatten() {
        let q = sk.points[&p];
        let other = sk.points[&adj[&p][0]];
        let radial = (q.0 - origin.0, q.1 - origin.1);
        let edge = (other.0 - q.0, other.1 - q.1);
        let length = edge.0.hypot(edge.1);
        if ![radial.0, radial.1, edge.0, edge.1]
            .iter()
            .all(|v| v.is_finite())
            || length <= 1e-9
            || (radial.0.hypot(radial.1) - radius).abs() > 1e-9
            || (radial.0 * edge.0 + radial.1 * edge.1).abs() > 1e-6 * radius * length
        {
            return None;
        }
        angle.insert(p, radial.1.atan2(radial.0));
    }
    let short = |a, b| {
        let t: f64 = (angle[&b] - angle[&a]).rem_euclid(std::f64::consts::TAU);
        if t <= std::f64::consts::PI {
            (t, a, b)
        } else {
            (std::f64::consts::TAU - t, b, a)
        }
    };
    let a = &components[0];
    let b = &components[1];
    let mut pairs = [
        vec![short(a[0], b[0]), short(a[1], b[1])],
        vec![short(a[0], b[1]), short(a[1], b[0])],
    ];
    let sum = |p: &Vec<(f64, u32, u32)>| p.iter().map(|x| x.0).sum::<f64>();
    pairs.sort_by(|a, b| sum(a).total_cmp(&sum(b)));
    if (sum(&pairs[0]) - sum(&pairs[1])).abs() < 1e-8
        || pairs[0]
            .iter()
            .any(|x| x.0 < 1e-8 || x.0 >= std::f64::consts::PI - 1e-8)
    {
        return None;
    }
    let mut arcs: Vec<_> = pairs[0].iter().map(|&(_, a, b)| (a, b)).collect();
    arcs.sort_unstable();
    Some(Plan {
        outer,
        center,
        arcs,
        lines: lines.iter().map(|x| x.0).collect(),
    })
}

pub fn apply_tangent_region(feature: &mut Value, sk: &Sketch, mode: &str) -> bool {
    let Some(plan) = tangent_regions(sk) else {
        return false;
    };
    let sketch = &mut feature["sketch"];
    if mode == "annulus" {
        let Some(curves) = sketch["curves"].as_array_mut() else {
            return false;
        };
        for c in curves {
            if c["type"] == "line" {
                c["construction"] = json!(true);
            }
        }
        return true;
    }
    if mode != "outer" {
        return false;
    }
    // Resolve source point identities after writing the sketch, before modifying it.
    let Some(points) = sketch["points"].as_array() else {
        return false;
    };
    let index = |p: u32| {
        points
            .iter()
            .position(|q| q["id"] == format!("p{p}") || (p == 0 && q["id"] == "origin"))
    };
    let Some(center) = index(plan.center) else {
        return false;
    };
    let Some(arcs): Option<Vec<_>> = plan
        .arcs
        .iter()
        .map(|&(a, b)| Some((index(a)?, index(b)?)))
        .collect()
    else {
        return false;
    };
    let curves = sketch["curves"].as_array_mut().unwrap();
    for c in curves.iter_mut() {
        if c["id"] == format!("c{}", plan.outer + 1) {
            c["construction"] = json!(true);
        }
    }
    for (n, (a, b)) in arcs.iter().enumerate() {
        curves.push(json!({"id":format!("a{}",n+1),"type":"arc","a":a,"b":b,"c":center,"construction":false}));
    }
    sketch["counters"]["a"] = json!(arcs.len());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tangent_sketch() -> Sketch {
        let mut sk = Sketch::new("Profile", 0);
        let (x, y) = 0.2_f64.sin_cos();
        let h = (1.0 - 3.0 * x) / y;
        sk.points.extend([
            (0, (0., 0.)),
            (1, (-x, y)),
            (2, (-x, -y)),
            (3, (x, y)),
            (4, (x, -y)),
            (5, (-3., h)),
            (6, (-3., -h)),
            (7, (3., h)),
            (8, (3., -h)),
        ]);
        sk.lines = vec![(1, 5), (5, 6), (6, 2), (3, 7), (7, 8), (8, 4)];
        sk.circles = vec![(0, 1.), (0, 0.5)];
        sk
    }

    #[test]
    fn short_arcs_join_tangent_chains() {
        let sk = tangent_sketch();
        let plan = tangent_regions(&sk).unwrap();
        assert_eq!(
            (plan.outer, plan.center, plan.arcs, plan.lines),
            (0, 0, vec![(2, 4), (3, 1)], (0..6).collect())
        );
        let mut f = json!({"sketch":{"points":[{"id":"origin"},{"id":"p1"},{"id":"p2"},{"id":"p3"},
            {"id":"p4"},{"id":"p5"},{"id":"p6"},{"id":"p7"},{"id":"p8"}],
            "curves":[{"id":"c1","type":"circle"},{"id":"c2","type":"circle"}],"counters":{"a":0}}});
        assert!(apply_tangent_region(&mut f, &sk, "outer"));
        assert_eq!(f["sketch"]["curves"][0]["construction"], true);
        assert_eq!(
            f["sketch"]["curves"][2],
            json!({"id":"a1","type":"arc","a":2,"b":4,"c":0,"construction":false})
        );
    }

    #[test]
    fn ordinary_and_non_tangent_sketches_are_unchanged() {
        let mut sk = tangent_sketch();
        sk.points.insert(5, (-3., 2.));
        assert!(tangent_regions(&sk).is_none());
        sk.circles.clear();
        assert!(tangent_regions(&sk).is_none());
        let mut sk = tangent_sketch();
        sk.points.insert(9, (0.1, 0.));
        sk.circles[1].0 = 9;
        assert!(tangent_regions(&sk).is_none());
    }
}
