//! Independently readable sketches beside an imported body. No geometry is inferred from the body.

use serde_json::{json, Value};
use crate::features::{Feature, Sketch};

pub(super) fn applies(feats: &[Feature]) -> bool {
    feats.iter().any(|f| f.kind == "import") && feats.iter().any(|f| f.kind == "sketch")
        && feats.iter().all(|f| matches!(f.kind.as_str(), "import" | "sketch" | "plane" | "absorbed"))
}

/// Without a consuming solid feature there is no rebuild with which to disambiguate a frame
/// or a curve. Only write the unambiguous line and circle geometry in that case.
fn reason(sk: &Sketch) -> Option<&'static str> {
    if sk.used { return Some("sketch is referenced by another feature"); }
    if sk.planes.is_empty() { return Some("sketch plane not read"); }
    if sk.planes.len() != 1 && !sk.dropped.is_empty() { return Some("sketch plane has multiple possible frames and curve records are incomplete"); }
    if sk.planes.len() != 1 { return Some("sketch plane has multiple possible frames"); }
    if !sk.problems.is_empty() { return Some("sketch geometry is incomplete"); }
    if !sk.dropped.is_empty() { return Some("sketch has incomplete curve records"); }
    if !sk.arcs.is_empty() || !sk.splines.is_empty() || !sk.ellipses.is_empty()
        || !sk.conics.is_empty() || !sk.spatial_lines.is_empty() || !sk.alt_centres.is_empty()
    { return Some("sketch curves need a rebuild to resolve their geometry"); }
    if sk.lines.is_empty() && sk.circles.is_empty() { return Some("sketch has no readable curves"); }
    let ((axes, origin), _) = &sk.planes[0];
    let dot = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|k| a[k] * b[k]).sum::<f64>();
    let cross = [axes[0][1]*axes[1][2]-axes[0][2]*axes[1][1],
                 axes[0][2]*axes[1][0]-axes[0][0]*axes[1][2],
                 axes[0][0]*axes[1][1]-axes[0][1]*axes[1][0]];
    if !origin.iter().chain(axes.iter().flatten()).all(|v| v.is_finite())
        || axes.iter().any(|a| (dot(a, a) - 1.0).abs() > 1e-6)
        || [(0, 1), (0, 2), (1, 2)].iter().any(|&(a, b)| dot(&axes[a], &axes[b]).abs() > 1e-6)
        || dot(&cross, &axes[2]) < 1.0 - 1e-6
    { return Some("sketch plane is invalid"); }
    let point = |p: &u32| (*p == 0 && !sk.points.contains_key(p))
        || sk.points.get(p).is_some_and(|(x, y)| x.is_finite() && y.is_finite());
    if sk.points.values().any(|(x, y)| !x.is_finite() || !y.is_finite())
        || sk.lines.iter().any(|(a, b)| !point(a) || !point(b) || a == b)
        || sk.circles.iter().any(|(p, r)| !point(p) || !r.is_finite() || *r <= 0.0)
    { return Some("sketch curve points or radii are invalid"); }
    None
}

/// Append sketches to the existing imported body. The original import and its STEP are unchanged.
/// The summary records each sketch that could not be delivered.
pub(super) fn append(feats: &[Feature], base: &Value, summary: &mut [Value]) -> (Value, usize) {
    let mut candidate = base.clone();
    let component = base["components"][0]["id"].clone();
    let mut next = base["next_id"].as_i64().unwrap_or(4);
    let mut count = 0;
    for (i, f) in feats.iter().enumerate().filter(|(_, f)| f.kind == "sketch") {
        let why = if let Some(sk) = f.sketch.as_ref() { reason(sk) } else { Some("sketch data not read") };
        let mut sk = f.sketch.clone();
        let mut problem = if !f.reason.is_empty() { Some(f.reason.clone()) } else { why.map(str::to_owned) };
        if problem.is_none() {
            let sk = sk.as_mut().unwrap();
            let mut feature = crate::design::sketch_feature(sk, next, true);
            let existing = candidate["params"].as_array().cloned().unwrap_or_default();
            if sk.name != f.name {
                problem = Some("sketch feature name does not match".into());
            } else if !sk.dims_skipped.is_empty() || sk.relations_skipped != 0 {
                problem = Some("sketch constraints could not all be written".into());
            } else if sk.params.iter().any(|p| existing.iter().any(|q| q["name"] == p["name"])) {
                problem = Some("sketch parameter names conflict".into());
            } else if candidate["features"].as_array().is_some_and(|fs| fs.iter().any(|g| g["name"] == feature["name"])) {
                problem = Some("sketch feature name conflicts".into());
            } else {
                feature["component"] = component.clone();
                candidate["features"].as_array_mut().unwrap().push(feature);
                candidate["params"].as_array_mut().unwrap().extend(sk.params.clone());
                next += 1;
                candidate["next_id"] = json!(next);
                count += 1;
            }
        }
        if let Some(why) = problem {
            summary[i]["status"] = json!("tbd");
            summary[i]["why"] = json!(why);
        }
    }
    (candidate, count)
}

/// A failed geometry check leaves every proposed sketch unresolved and retains the original body.
pub(super) fn reject(summary: &mut [Value]) {
    for s in summary.iter_mut().filter(|s| s["kind"] == "sketch" && s["status"] == "read") {
        s["status"] = json!("tbd");
        s["why"] = json!("the sketch could not be checked beside the imported body");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{Feature, Sketch};

    fn sketch() -> Sketch {
        let mut s = Sketch::default();
        s.name = "Profile".into();
        s.planes.push((([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], [0.; 3]), "record".into()));
        s.points.insert(1, (0.01, 0.02));
        s.circles.push((1, 0.005));
        s
    }

    #[test]
    fn only_unambiguous_complete_sketches_are_written() {
        let mut s = sketch();
        assert_eq!(reason(&s), None);
        s.planes.push(s.planes[0].clone());
        assert!(reason(&s).is_some());
        s = sketch();
        s.dropped.push("incomplete line".into());
        assert!(reason(&s).is_some());
        s = sketch();
        s.circles[0].0 = 99;
        assert!(reason(&s).is_some());
        s = sketch();
        s.used = true;
        assert!(reason(&s).is_some());
    }

    #[test]
    fn appended_sketch_does_not_replace_the_import() {
        let f = Feature { kind: "sketch".into(), name: "Profile".into(), sketch: Some(sketch()), ..Feature::default() };
        let base = json!({"components":[{"id":1}], "features":[{"id":3,"type":"import","component":1,"step":"original"}],
                          "params":[], "next_id":4});
        let mut summary = vec![json!({"kind":"sketch","name":"Profile","status":"read"})];
        let (out, n) = append(&[f], &base, &mut summary);
        assert_eq!(n, 1);
        assert_eq!(out["features"][0], base["features"][0]);
        assert_eq!(out["features"][1]["type"], "sketch");
        assert_eq!(out["features"][1]["component"], 1);
        reject(&mut summary);
        assert_eq!(summary[0]["status"], "tbd");
    }
}
