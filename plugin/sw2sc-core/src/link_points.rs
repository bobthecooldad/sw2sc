//! Sketch points SolidWorks ties to corners of the model. A sketch of converted edges holds its
//! corners by points with no curve of their own, coincident with its curves' ends. Written as
//! free points they stay behind when an earlier dimension moves the corner, so each one that sits
//! on a vertex of the body built before the sketch is projected from that vertex.

use crate::verify::{same, same_volume, Evaluator};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};

/// mm: how close a sketch point lies to the vertex it is tied to.
const AT_VERTEX: f64 = 1e-6;

fn v3(v: &Value) -> Option<[f64; 3]> {
    Some([v.get(0)?.as_f64()?, v.get(1)?.as_f64()?, v.get(2)?.as_f64()?])
}

/// The indices of the points of `sketch` that no drawn curve uses and a coincidence holds to one that a
/// curve uses. Curves and constraints name points by their place in the list, the origin first.
fn tie_points(sketch: &Value) -> Vec<usize> {
    let used: HashSet<u64> = sketch["curves"].as_array().into_iter().flatten()
        .filter(|c| c["construction"] != true)
        .flat_map(|c| ["a", "b", "c"].iter().filter_map(|k| c[*k].as_u64()))
        .collect();
    let mut out = Vec::new();
    for k in sketch["constraints"].as_array().into_iter().flatten().filter(|k| k["type"] == "coincident") {
        let (Some(p), Some(q)) = (k["p"].as_u64(), k["q"].as_u64()) else { continue };
        for (a, b) in [(p, q), (q, p)] {
            if a != 0 && !used.contains(&a) && used.contains(&b) && !out.contains(&(a as usize)) {
                out.push(a as usize);
            }
        }
    }
    out
}

/// Where the sketch point `n` of `g` lies in the model.
fn model_position(g: &Value, n: usize) -> Option<[f64; 3]> {
    let plane = &g["plane"]["plane"];
    let (o, x, y) = (v3(&plane["origin"])?, v3(&plane["x_dir"])?, v3(&plane["y_dir"])?);
    let point = g["sketch"]["points"].get(n)?;
    let (u, v) = (point["pos"][0].as_f64()?, point["pos"][1].as_f64()?);
    Some([0, 1, 2].map(|k| o[k] + u * x[k] + v * y[k]))
}

/// The faces of an edge's name, split at the bars outside brackets.
fn faces_of(edge: &str) -> Vec<&str> {
    let (mut out, mut depth, mut from) = (Vec::new(), 0i32, 0);
    for (i, c) in edge.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            '|' if depth == 0 => {
                out.push(&edge[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&edge[from..]);
    out
}

/// SolidCraft's name of the vertex at `at`: the faces of the edges that end there. None where no
/// edge does, or a face there has a name qualified by others.
fn vertex_name(edges: &[Value], at: [f64; 3]) -> Option<String> {
    let mut faces = BTreeSet::new();
    for e in edges {
        let ends_here = ["start", "end"].iter()
            .any(|k| v3(&e[*k]).is_some_and(|p| (0..3).all(|i| (p[i] - at[i]).abs() < AT_VERTEX)));
        if ends_here {
            faces.extend(faces_of(e["name"].as_str()?));
        }
    }
    (faces.len() >= 3 && faces.iter().all(|f| !f.contains('#'))).then(|| faces.into_iter().collect::<Vec<_>>().join("|"))
}

/// `design` with its sketches' tie points projected from the vertices they sit on, or None where
/// there is nothing to tie or the tied design doesn't build to the same part.
pub fn link(design: &Value, ev: &mut dyn Evaluator) -> Option<Value> {
    let mut out = design.clone();
    let features = design["features"].as_array()?;
    let mut bodies: Vec<&str> = Vec::new();
    let mut tied = false;
    for (i, g) in features.iter().enumerate() {
        let ties = if g["type"] == "sketch" && g["sketch"].get("links").is_none() { tie_points(&g["sketch"]) } else { Vec::new() };
        let at: Vec<(usize, [f64; 3])> = ties.into_iter().filter_map(|n| model_position(g, n).map(|at| (n, at))).collect();
        if !at.is_empty() && !bodies.is_empty() {
            let mut before = design.clone();
            before["features"] = json!(features[..i]);
            let edges = ev.edges(&before).and_then(|e| e.as_array().cloned()).unwrap_or_default();
            let mut links = Vec::new();
            let mut points = g["sketch"]["points"].as_array()?.clone();
            for (n, at) in at {
                let Some(name) = vertex_name(&edges, at) else { continue };
                let link = format!("j{}", links.len() + 1);
                points[n]["fixed"] = json!(true);
                points[n]["link"] = json!(link);
                links.push(json!({"id": link, "kind": "project",
                    "source": {"type": "vertex", "body": bodies[0], "at": at}, "vertex_name": name}));
            }
            if !links.is_empty() {
                let sketch = &mut out["features"][i]["sketch"];
                sketch["counters"]["j"] = json!(links.len());
                sketch["links"] = json!(links);
                sketch["points"] = json!(points);
                tied = true;
            }
        }
        bodies.extend(g["body_names"].as_array().into_iter().flatten().filter_map(Value::as_str));
    }
    if !tied {
        return None;
    }
    let out = hold_under_edits(design, out, ev)?;
    let (a, b) = (ev.evaluate(design)?, ev.evaluate(&out)?);
    (b.errors.is_empty() && same(Some(&b), Some(&a)) && same_volume(Some(&b), Some(&a))).then_some(out)
}

/// How far a dimension is changed to see whether the projections hold.
const NUDGES: [f64; 2] = [1.01, 0.99];

/// `design` with the dimension at `n` times `by`, where it is a plain number.
fn nudged(design: &Value, n: usize, by: f64) -> Option<Value> {
    let value: f64 = design["params"][n]["expr"].as_str()?.parse().ok()?;
    let mut out = design.clone();
    out["params"][n]["expr"] = json!(format!("{}", value * by));
    Some(out)
}

/// Try a small local edit when a larger edit crosses a change in topology.
fn nudged_near(design: &Value, n: usize, direction: f64) -> Option<Value> {
    let value: f64 = design["params"][n]["expr"].as_str()?.parse().ok()?;
    let delta = 1e-4_f64.min(value.abs() * 1e-4);
    if delta == 0.0 { return None; }
    let mut out = design.clone();
    out["params"][n]["expr"] = json!(format!("{}", value + direction * delta));
    Some(out)
}

/// Whether the dimension at `n`, or one worked out from it, is named in the first `upto` features.
/// (any text with its name in it counts, so that a doubtful one is taken as used)
fn used_by(design: &Value, n: usize, upto: usize) -> bool {
    let params = design["params"].as_array().map_or(&[][..], Vec::as_slice);
    let name = |i: usize| params[i]["name"].as_str().filter(|s| !s.is_empty());
    let mut names = vec![n];
    let mut next = 0;
    while let Some(&i) = names.get(next) {
        next += 1;
        let Some(of) = name(i) else { return true };
        for (k, p) in params.iter().enumerate() {
            if !names.contains(&k) && p["expr"].as_str().is_some_and(|e| e.contains(of)) {
                names.push(k);
            }
        }
    }
    let features = design["features"].as_array().map_or(&[][..], Vec::as_slice);
    features.iter().take(upto).any(|f| {
        let text = f.to_string();
        names.iter().any(|&i| name(i).is_none_or(|of| text.contains(of)))
    })
}

/// `linked` without the projections of each sketch that fails when a dimension is edited either
/// way, where `design`, without any, takes an edit: a corner can be named by faces that meet elsewhere,
/// or not at all, at other sizes. None where no projection is left.
fn hold_under_edits(design: &Value, mut linked: Value, ev: &mut dyn Evaluator) -> Option<Value> {
    let params = design["params"].as_array().map_or(0, |p| p.len());
    let tied = |d: &Value| d["features"].as_array().map_or(vec![], |f| {
        (0..f.len()).filter(|&i| f[i]["sketch"].get("links").is_some() && design["features"][i]["sketch"].get("links").is_none()).collect::<Vec<_>>()
    });
    for n in 0..params {
        let Some(&last) = tied(&linked).last() else { break };
        // (up to the last projection all stays as it is, and builds: the edit does the same to both)
        if !used_by(design, n, last + 1) {
            continue;
        }
        // An edit may cross a topological boundary in one direction. A projection
        // remains useful when the dimension can be edited in at least one direction.
        let mut lost = None;
        let mut survives = false;
        for by in NUDGES {
            let Some(with) = nudged(&linked, n, by).and_then(|d| ev.evaluate(&d)) else { continue };
            if with.errors.is_empty() {
                survives = true;
                break;
            }
            if !nudged(design, n, by).and_then(|d| ev.evaluate(&d)).is_some_and(|r| r.errors.is_empty()) {
                continue;
            }
            // A larger edit may cross a topological boundary while the projection
            // remains valid locally. Keep it when the same direction works nearby.
            if nudged_near(&linked, n, (by - 1.0).signum()).and_then(|d| ev.evaluate(&d)).is_some_and(|r| r.errors.is_empty()) {
                survives = true;
                break;
            }
            lost.get_or_insert(with);
        }
        if survives { continue; }
        if let Some(with) = lost {
            let all = tied(&linked);
            let named: Vec<usize> = all.iter().copied().filter(|&i| {
                let name = format!("{}:", linked["features"][i]["name"].as_str().unwrap_or(""));
                with.errors.iter().any(|e| e.contains(&name))
            }).collect();
            for i in if named.is_empty() { all } else { named } {
                linked["features"][i]["sketch"] = design["features"][i]["sketch"].clone();
            }
        }
    }
    (!tied(&linked).is_empty()).then_some(linked)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EditEvaluator { low: f64, high: f64 }

    impl Evaluator for EditEvaluator {
        fn evaluate(&mut self, d: &Value) -> Option<crate::verify::Eval> {
            let value = d["params"][0]["expr"].as_str()?.parse::<f64>().ok()?;
            let loses_corner = (value < self.low || value > self.high)
                && d["features"][0]["sketch"].get("links").is_some();
            Some(crate::verify::Eval { errors: if loses_corner { vec!["Sketch1: projected vertex is lost".into()] } else { vec![] }, ..Default::default() })
        }
        fn edges(&mut self, _: &Value) -> Option<Value> { None }
        fn faces(&mut self, _: &Value) -> Option<Value> { None }
        fn difference_volume(&mut self, _: &Value, _: &Value) -> Option<f64> { None }
        fn now(&self) -> f64 { 0.0 }
    }

    #[test]
    fn a_dimension_is_used_by_the_features_that_name_it_or_one_worked_out_from_it() {
        let d = json!({
            "params": [{"name": "w", "expr": "10"}, {"name": "half", "expr": "w / 2"}, {"name": "depth", "expr": "3"}, {"expr": "1"}],
            "features": [{"name": "Sketch1", "sketch": {"value": "half"}}, {"name": "Cut1", "distance": "depth"}],
        });
        assert!(used_by(&d, 0, 1) && used_by(&d, 1, 1));
        assert!(!used_by(&d, 2, 1) && used_by(&d, 2, 2));
        assert!(used_by(&d, 3, 1)); // (without a name it can't be told)
    }

    #[test]
    fn a_dimension_first_used_after_the_last_projection_is_not_edited() {
        struct Never;
        impl Evaluator for Never {
            fn evaluate(&mut self, _: &Value) -> Option<crate::verify::Eval> { panic!("nothing to check") }
            fn edges(&mut self, _: &Value) -> Option<Value> { None }
            fn faces(&mut self, _: &Value) -> Option<Value> { None }
            fn difference_volume(&mut self, _: &Value, _: &Value) -> Option<f64> { None }
            fn now(&self) -> f64 { 0.0 }
        }
        let original = json!({"params": [{"name": "depth", "expr": "3"}],
            "features": [{"name": "Sketch1", "sketch": {"points": []}}, {"name": "Cut1", "distance": "depth"}]});
        let mut linked = original.clone();
        linked["features"][0]["sketch"]["links"] = json!([{"id": "j1"}]);
        assert_eq!(hold_under_edits(&original, linked.clone(), &mut Never), Some(linked));
    }

    #[test]
    fn a_corner_lost_in_both_directions_is_removed() {
        let original = json!({"params": [{"expr": "1"}], "features": [{"name": "Sketch1", "sketch": {"points": []}}]});
        let mut linked = original.clone();
        linked["features"][0]["sketch"]["links"] = json!([{"id": "j1"}]);
        let result = hold_under_edits(&original, linked, &mut EditEvaluator { low: 1.02, high: f64::INFINITY });
        assert!(result.is_none());
    }

    #[test]
    fn a_corner_that_survives_one_direction_is_kept() {
        let original = json!({"params": [{"expr": "1"}], "features": [{"name": "Sketch1", "sketch": {"points": []}}]});
        let mut linked = original.clone();
        linked["features"][0]["sketch"]["links"] = json!([{"id": "j1"}]);
        let result = hold_under_edits(&original, linked, &mut EditEvaluator { low: 1.0, high: f64::INFINITY });
        assert!(result.is_some());
    }

    #[test]
    fn a_projection_that_survives_local_edits_is_kept() {
        let original = json!({"params": [{"expr": "1"}], "features": [{"name": "Sketch1", "sketch": {"points": []}}]});
        let mut linked = original.clone();
        linked["features"][0]["sketch"]["links"] = json!([{"id": "j1"}]);
        let result = hold_under_edits(&original, linked, &mut EditEvaluator { low: 0.995, high: 1.005 });
        assert!(result.is_some());
    }

    #[test]
    fn a_vertex_is_named_by_the_faces_of_its_edges() {
        let edges = vec![
            json!({"name": "F7:top|F9:side:l3", "start": [0.0, 0.0, 1.0], "end": [2.0, 0.0, 1.0]}),
            json!({"name": "F9:side:l3|F9:side:l4", "start": [0.0, 0.0, 0.0], "end": [0.0, 0.0, 1.0]}),
            json!({"name": "F7:top|F9:side:l4", "start": [0.0, 0.0, 1.0], "end": [0.0, 2.0, 1.0]}),
        ];
        assert_eq!(vertex_name(&edges, [0.0, 0.0, 1.0]).as_deref(), Some("F7:top|F9:side:l3|F9:side:l4"));
        assert_eq!(vertex_name(&edges, [5.0, 0.0, 0.0]), None);
    }

    #[test]
    fn only_a_curveless_point_held_to_a_curve_end_is_a_tie() {
        let sketch = json!({"curves": [{"id": "l1", "type": "line", "a": 1, "b": 2}],
            "constraints": [{"type": "coincident", "p": 3, "q": 1}, {"type": "coincident", "p": 2, "q": 0}]});
        assert_eq!(tie_points(&sketch), [3]);
    }
}
