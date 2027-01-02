//! Bounded straight-line region alternatives. Python's `sw2sc.line_regions`.
//! All vertices and dimension targets remain those of the decoded sketch.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use crate::features::Sketch;
use crate::pyfmt::round;

type Point = (f64, f64);
type Edge = (u32, u32);
pub type Splits = Vec<(usize, Vec<u32>)>;

fn sub(a: Point, b: Point) -> Point { (a.0 - b.0, a.1 - b.1) }
fn cross(a: Point, b: Point) -> f64 { a.0 * b.1 - a.1 * b.0 }
fn dot(a: Point, b: Point) -> f64 { a.0 * b.0 + a.1 * b.1 }
fn len(a: Point) -> f64 { a.0.hypot(a.1) }

/// Return source line splits and up to four single-boundary outlines. Crossings
/// without a recorded endpoint, overlaps, and disconnected graphs are excluded.
pub fn line_regions(sk: &Sketch) -> Option<(Splits, Vec<Vec<String>>)> {
    const TOL: f64 = 1e-9;
    if !sk.arcs.is_empty() || !sk.circles.is_empty() || !sk.ellipses.is_empty()
        || !sk.conics.is_empty() || !sk.splines.is_empty() || !sk.spatial_lines.is_empty()
        || sk.lines.len() > 48 { return None; }
    let lines: Vec<_> = sk.lines.iter().copied().enumerate().filter(|(i, _)| !sk.construction.contains(i)).collect();
    if !(4..=32).contains(&lines.len()) { return None; }
    let ids: BTreeSet<_> = lines.iter().flat_map(|(_, (a, b))| [*a, *b]).collect();
    let coords: BTreeMap<_, _> = ids.iter().map(|&p| sk.points.get(&p).copied().map(|v| (p, v))).collect::<Option<_>>()?;
    if coords.values().any(|p| !p.0.is_finite() || !p.1.is_finite()) { return None; }
    let keys: BTreeSet<_> = coords.values().map(|p| ((round(p.0, 9) * 1e9).round() as i64,
                                                   (round(p.1, 9) * 1e9).round() as i64)).collect();
    if keys.len() != ids.len() { return None; }
    let mut splits = Vec::new();
    let mut pieces = Vec::new();
    for &(i, (a, b)) in &lines {
        let (u, d) = (coords[&a], sub(coords[&b], coords[&a]));
        let l = len(d);
        if l <= TOL || !l.is_finite() { return None; }
        let mut on = Vec::new();
        for &p in &ids {
            let q = sub(coords[&p], u);
            let t = dot(q, d) / (l * l);
            if -TOL / l <= t && t <= 1.0 + TOL / l && cross(q, d).abs() <= TOL * l {
                if p != a && p != b && (t <= TOL / l || t >= 1.0 - TOL / l) { return None; }
                on.push((t, p));
            }
        }
        on.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let points: Vec<_> = on.into_iter().map(|(_, p)| p).collect();
        if points.first() != Some(&a) || points.last() != Some(&b) { return None; }
        if points.len() > 2 { splits.push((i, points.clone())); }
        pieces.extend(points.windows(2).map(|p| (i, p[0], p[1])));
    }
    if splits.is_empty() || pieces.len() > 64 { return None; }
    for (n, &(_, (a, b))) in lines.iter().enumerate() {
        let (u, d) = (coords[&a], sub(coords[&b], coords[&a]));
        let ld = len(d);
        for &(_, (c, e)) in &lines[n + 1..] {
            let (v, f) = (coords[&c], sub(coords[&e], coords[&c]));
            let lf = len(f);
            let den = cross(d, f);
            if den.abs() <= TOL * ld.min(lf) {
                if cross(sub(v, u), d).abs() <= TOL * ld {
                    let t0 = dot(sub(v, u), d) / (ld * ld);
                    let t1 = dot(sub(coords[&e], u), d) / (ld * ld);
                    if 1.0f64.min(t0.max(t1)) - 0.0f64.max(t0.min(t1)) > TOL / ld { return None; }
                }
                continue;
            }
            let (t, s) = (cross(sub(v, u), f) / den, cross(sub(v, u), d) / den);
            if TOL / ld < t && t < 1.0 - TOL / ld && TOL / lf < s && s < 1.0 - TOL / lf { return None; }
        }
    }
    let split_indices: BTreeSet<_> = splits.iter().map(|(i, _)| *i).collect();
    let mut edges: BTreeMap<Edge, (String, usize)> = BTreeMap::new();
    let mut next = sk.lines.len() + 1;
    for (i, a, b) in pieces {
        if edges.contains_key(&(a, b)) { return None; }
        let id = if split_indices.contains(&i) { let id = format!("l{next}"); next += 1; id }
                 else { format!("l{}", i + 1) };
        edges.insert((a, b), (id.clone(), i));
        edges.insert((b, a), (id, i));
    }
    let mut adj: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(a, b) in edges.keys() { adj.entry(a).or_default().push(b); }
    // Open branches and separate lines cannot bound a region.
    let mut pending: Vec<_> = adj.iter().filter(|(_, v)| v.len() < 2).map(|(&a, _)| a).collect();
    while let Some(a) = pending.pop() {
        for b in adj.remove(&a).unwrap_or_default() {
            edges.remove(&(a, b));
            edges.remove(&(b, a));
            if let Some(neighbors) = adj.get_mut(&b) {
                neighbors.retain(|&n| n != a);
                if neighbors.len() < 2 { pending.push(b); }
            }
        }
    }
    if adj.is_empty() { return None; }
    let mut seen = BTreeSet::new();
    let mut todo = vec![*adj.keys().next()?];
    while let Some(a) = todo.pop() {
        if seen.insert(a) { todo.extend(&adj[&a]); }
    }
    if seen.len() != adj.len() { return None; }
    for (&a, neighbors) in &mut adj {
        let angle = |b: u32| { let d = sub(coords[&b], coords[&a]); d.1.atan2(d.0) };
        neighbors.sort_by(|&b, &c| angle(b).total_cmp(&angle(c)).then(b.cmp(&c)));
    }
    let mut used = BTreeSet::new();
    let mut faces: Vec<Vec<Edge>> = Vec::new();
    for &start in edges.keys() {
        if used.contains(&start) { continue; }
        let (mut a, mut b) = start;
        let mut ring = Vec::new();
        while used.insert((a, b)) {
            ring.push((a, b));
            let nbr = &adj[&b];
            let pos = nbr.iter().position(|&v| v == a)?;
            (a, b) = (b, nbr[(pos + nbr.len() - 1) % nbr.len()]);
        }
        if (a, b) != start { return None; }
        let area: f64 = ring.iter().map(|(u, v)| cross(coords[u], coords[v])).sum();
        if area > TOL * TOL {
            if ring.iter().map(|(u, _)| *u).collect::<BTreeSet<_>>().len() != ring.len() { return None; }
            faces.push(ring);
        }
    }
    if !(2..=6).contains(&faces.len()) { return None; }
    let mut candidates: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    for mask in 1..(1 << faces.len()) {
        let mut boundary = BTreeSet::new();
        for (i, face) in faces.iter().enumerate() {
            if mask & (1 << i) == 0 { continue; }
            for &(a, b) in face {
                if !boundary.remove(&(b, a)) { boundary.insert((a, b)); }
            }
        }
        let successors: BTreeMap<_, _> = boundary.iter().copied().collect();
        if successors.is_empty() || successors.len() != boundary.len() { continue; }
        let start = *successors.keys().next()?;
        let (mut a, mut ring) = (start, Vec::new());
        while !ring.contains(&a) {
            let Some(&b) = successors.get(&a) else { break };
            ring.push(a);
            a = b;
        }
        if a != start || ring.len() != boundary.len() { continue; }
        let pairs: Vec<_> = (0..ring.len()).map(|i| (ring[i], ring[(i + 1) % ring.len()])).collect();
        let curves: Vec<_> = pairs.iter().map(|e| edges[e].0.clone()).collect();
        let count = pairs.iter().map(|e| edges[e].1).collect::<BTreeSet<_>>().len();
        candidates.insert(curves, count);
    }
    let mut ordered: Vec<_> = candidates.into_iter().collect();
    ordered.sort_by(|(a, ac), (b, bc)| bc.cmp(ac).then(b.len().cmp(&a.len())).then(a.cmp(b)));
    ordered.truncate(4);
    if ordered.is_empty() { None } else { Some((splits, ordered.into_iter().map(|(c, _)| c).collect())) }
}

/// Append split lines, preserving original lines as dimension targets.
pub fn apply_line_regions(sketch: &mut Value, source: &Sketch, splits: &Splits, constraints_enabled: bool) {
    let data = &mut sketch["sketch"];
    let curves = data["curves"].as_array().unwrap();
    let mut point_index = BTreeMap::new();
    for (j, &(p, q)) in source.lines.iter().enumerate() {
        point_index.insert(p, curves[j]["a"].as_u64().unwrap());
        point_index.insert(q, curves[j]["b"].as_u64().unwrap());
    }
    let mut next = data["counters"]["l"].as_u64().unwrap() + 1;
    for (i, points) in splits {
        data["curves"][*i]["construction"] = json!(true);
        if constraints_enabled {
            for p in &points[1..points.len() - 1] {
                let pi = point_index[p];
                let constraints = data["constraints"].as_array_mut().unwrap();
                if !constraints.iter().any(|c| c["type"] == "point_on_curve" && c["p"] == json!(pi) && c["c"] == json!(i)) {
                    let id = format!("k{}", constraints.len() + 1);
                    constraints.push(json!({"type":"point_on_curve", "p":pi, "c":i, "id":id}));
                }
            }
        }
        for pair in points.windows(2) {
            data["curves"].as_array_mut().unwrap().push(json!({"a":point_index[&pair[0]], "b":point_index[&pair[1]],
                "construction":false, "id":format!("l{next}"), "type":"line"}));
            next += 1;
        }
    }
    data["counters"]["l"] = json!(next - 1);
    data["counters"]["k"] = json!(data["constraints"].as_array().unwrap().len());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn divided_rectangle() -> Sketch {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(4.,0.)),(3,(4.,4.)),(4,(0.,4.)),(5,(2.,0.)),(6,(2.,4.))]);
        sk.lines = vec![(1,2),(2,3),(3,4),(4,1),(5,6)];
        sk
    }

    #[test]
    fn recorded_junctions_preserve_source_targets() {
        let sk = divided_rectangle();
        let (splits, outlines) = line_regions(&sk).unwrap();
        assert_eq!(splits, vec![(0,vec![1,5,2]),(2,vec![3,6,4])]);
        let expected = vec![vec!["l6","l7","l2","l8","l9","l4"],
                            vec!["l2","l8","l5","l7"], vec!["l6","l5","l9","l4"]];
        assert_eq!(outlines, expected);
        let curves: Vec<_> = sk.lines.iter().enumerate().map(|(i, &(a,b))|
            json!({"id":format!("l{}",i+1),"a":a,"b":b,"construction":false,"type":"line"})).collect();
        let dim = json!({"id":"k1","type":"length","l":0,"param":"Width","value":4.});
        let mut doc = json!({"sketch":{"curves":curves,"constraints":[dim.clone()],"counters":{"l":5,"k":1}}});
        apply_line_regions(&mut doc, &sk, &splits, true);
        let data = &doc["sketch"];
        assert_eq!(data["constraints"][0], dim);
        assert_eq!(data["constraints"][1]["p"], 5);
        assert_eq!(data["constraints"][1]["c"], 0);
        assert_eq!(data["constraints"][2]["p"], 6);
        assert_eq!(data["constraints"][2]["c"], 2);
        assert_eq!(data["curves"][0]["construction"], true);
        assert_eq!(data["curves"][2]["construction"], true);
        assert_eq!(data["curves"][5]["a"], 1);
        assert_eq!(data["curves"][5]["b"], 5);
        assert_eq!(data["counters"]["l"], 9);
        assert_eq!(data["counters"]["k"], 3);
        assert!(sk.construction.is_empty());
    }

    #[test]
    fn ambiguous_and_unsupported_geometry_is_rejected() {
        let mut sk = divided_rectangle();
        sk.lines.push((1,3));
        assert!(line_regions(&sk).is_none());
        let mut sk = divided_rectangle();
        sk.lines.push((1,5));
        assert!(line_regions(&sk).is_none());
        let mut sk = divided_rectangle();
        sk.points.insert(7, sk.points[&5]);
        sk.lines[4] = (7,6);
        sk.lines.push((5,3));
        assert!(line_regions(&sk).is_none());
        let mut sk = divided_rectangle();
        sk.circles.push((1,1.));
        assert!(line_regions(&sk).is_none());
        let mut sk = divided_rectangle();
        sk.construction.insert(4);
        assert!(line_regions(&sk).is_none());
    }

    #[test]
    fn open_branches_and_separate_lines_do_not_bound_regions() {
        let mut sk = divided_rectangle();
        sk.points.extend([(7,(2.,-2.)),(8,(8.,8.)),(9,(10.,8.))]);
        sk.lines.extend([(5,7),(8,9)]);
        let (splits, outlines) = line_regions(&sk).unwrap();
        assert_eq!(splits, vec![(0,vec![1,5,2]),(2,vec![3,6,4])]);
        assert_eq!(outlines.len(), 3);
        assert_eq!(outlines[0].len(), 6);
        assert!(!outlines.iter().flatten().any(|s| s == "l6" || s == "l7"));
    }
}
