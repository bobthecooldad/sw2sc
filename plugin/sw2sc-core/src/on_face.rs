//! Sketches drawn on a face, put on that face in the rebuilt tree, so that they move with it when
//! an earlier size changes. The Python converter's `on_face.py` does the same.
use serde_json::{json, Value};

use crate::features::{Feature, Sketch};
use crate::verify::{same, same_volume, Evaluator, TIME_BUDGET};

type V3 = [f64; 3];

/// How far (mm) a sketch's plane may lie from the face it was drawn on.
const OFF_MM: f64 = 1e-4;

/// This step only starts in the first half of the time a part has, and is dropped when three
/// quarters of it are gone: a tree that is right must not be lost to it.
const START: f64 = 0.5 * TIME_BUDGET;
const STOP: f64 = 0.75 * TIME_BUDGET;

fn v3(v: &Value) -> Option<V3> {
    let a = v.as_array().filter(|a| a.len() == 3)?;
    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
}

fn dot(a: &V3, b: &V3) -> f64 { a.iter().zip(b).map(|(x, y)| x * y).sum() }

fn cross(a: &V3, b: &V3) -> V3 { [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]] }

/// Whether both planes, each a point (mm) and a normal, are one.
fn one_plane(p: &V3, n: &V3, q: &V3, m: &V3) -> bool {
    dot(n, m).abs() > 1.0 - 1e-9 && dot(&[q[0] - p[0], q[1] - p[1], q[2] - p[2]], n).abs() < OFF_MM
}

/// Whether the file says that the sketch was drawn on a face, and that face lies in this plane.
/// A sketch on a plane feature that a face happens to lie in was not.
pub fn drawn_on_a_face(sk: &Sketch, origin: &V3, normal: &V3) -> bool {
    sk.planes.iter().any(|((r, t), how)| {
        (how.contains("face it is on") || how.contains("face the sketch is on"))
            && one_plane(origin, normal, &t.map(|c| c * 1000.0), &cross(&r[0], &r[1]))
    })
}

/// The one flat face in the plane, as a sketch's plane names it; None where none or several lie there.
pub fn only_face(faces: &Value, plane: &Value) -> Option<Value> {
    let (o, x, y) = (v3(&plane["origin"])?, v3(&plane["x_dir"])?, v3(&plane["y_dir"])?);
    let n = cross(&x, &y);
    let mut there = faces.as_array()?.iter().filter(|f| {
        matches!((v3(&f["plane_normal"]), v3(&f["point"])), (Some(m), Some(p)) if one_plane(&o, &n, &p, &m))
    });
    let face = there.next()?;
    let name = face["name"].as_str().filter(|s| !s.is_empty())?;
    there.next().is_none().then(|| json!({"type": "face", "name": name, "at": face["point"], "plane": plane}))
}

/// `tree` with each such sketch on its face, where it still builds `reference`. None where nothing
/// changes. A sketch whose face doesn't hold it keeps its fixed plane.
pub fn attach(reference: &Value, tree: &Value, feats: &[Feature], ev: &mut dyn Evaluator) -> Option<Value> {
    if ev.now() >= START { return None; }
    let list = tree["features"].as_array()?;
    let mut found: Vec<(usize, Value)> = Vec::new();
    for (i, g) in list.iter().enumerate().skip(1) {
        if g["plane"]["type"] != "custom" || g.get("sketch").is_none_or(|s| !s.is_object()) { continue; }
        let plane = &g["plane"]["plane"];
        let (Some(o), Some(x), Some(y)) = (v3(&plane["origin"]), v3(&plane["x_dir"]), v3(&plane["y_dir"])) else { continue };
        let drawn = feats.iter().filter(|f| Some(f.name.as_str()) == g["name"].as_str()).filter_map(|f| f.sketch.as_ref())
            .any(|sk| drawn_on_a_face(sk, &o, &cross(&x, &y)));
        if !drawn { continue; }
        if ev.now() >= STOP { return None; }
        let mut before = tree.clone();
        before["features"] = json!(&list[..i]);
        if let Some(on) = ev.faces(&before).and_then(|f| only_face(&f, plane)) { found.push((i, on)); }
    }
    if found.is_empty() { return None; }
    let was = ev.evaluate(tree)?;
    let with = |base: &Value, on: &[(usize, Value)]| {
        let mut out = base.clone();
        for (i, plane) in on { out["features"][*i]["plane"] = plane.clone(); }
        out
    };
    let holds = |d: &Value, ev: &mut dyn Evaluator| {
        ev.evaluate(d).is_some_and(|e| e.errors.is_empty() && same(Some(&e), Some(&was)) && same_volume(Some(&e), Some(&was)))
    };
    let mut out = with(tree, &found);
    if !holds(&out, ev) {
        // one of them loses its face: each by itself
        out = tree.clone();
        for one in &found {
            if ev.now() >= STOP { return None; }
            let trial = with(&out, std::slice::from_ref(one));
            if holds(&trial, ev) { out = trial; }
        }
    }
    (out != *tree && ev.now() < STOP && ev.shape_matches(reference, &out)).then_some(out)
}
