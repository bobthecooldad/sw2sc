use super::*;

/// Every edge of the design's bodies: (faces, mid point, name).
pub fn body_edges(design: &Value, ev: &mut dyn Evaluator) -> Option<Vec<ScEdge>> {
    body_edges_raw(design, ev).map(|x| x.0)
}

/// The same, and every edge as (mid point, name), those whose faces aren't read too (a hole's
/// bore); see the Python.
pub fn body_edges_raw(design: &Value, ev: &mut dyn Evaluator) -> Option<(Vec<ScEdge>, Vec<(Value, String)>)> {
    body_edges_records(design, ev).map(|(edges, raw, _)| (edges, raw))
}

pub(super) fn body_edges_records(design: &Value, ev: &mut dyn Evaluator) -> Option<(Vec<ScEdge>, Vec<(Value, String)>, Vec<Value>)> {
    let Value::Array(all) = ev.edges(design)? else { return None };
    let mut out = Vec::new();
    let mut raw = Vec::new();
    for e in &all {
        let name = e.get("name").and_then(Value::as_str).unwrap_or("");
        if !e["mid"].is_null() {
            raw.push((e["mid"].clone(), name.to_string()));
        }
        if let Some(fc) = faces_in(name, design) {
            out.push((fc, e["mid"].clone(), name.to_string()));
        }
    }
    Some((out, raw, all))
}

/// Every face of the design's bodies as `model.faces` gives it.
pub fn body_faces(design: &Value, ev: &mut dyn Evaluator) -> Vec<Value> {
    ev.faces(design).and_then(|v| v.as_array().cloned()).unwrap_or_default()
}

/// `from` and all that meets it, or what meets it, and so on.
pub(super) fn reached<T: Copy + Eq + std::hash::Hash>(from: T, meets: &HashMap<T, HashSet<T>>) -> HashSet<T> {
    let (mut all, mut left) = (HashSet::from([from]), vec![from]);
    while let Some(x) = left.pop() {
        left.extend(meets.get(&x).into_iter().flatten().filter(|y| all.insert(**y)));
    }
    all
}

pub(super) fn key_pair(a: &ScFace, b: &ScFace) -> (ScFace, ScFace) {
    if a <= b { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) }
}

/// One answer: the SolidCraft edges (mid point, name) in SolidWorks' order, with every
/// assignment that reaches them.
pub type Solution = (Vec<(Value, String)>, Vec<Amap>);
