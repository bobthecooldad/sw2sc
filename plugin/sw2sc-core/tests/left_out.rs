//! Fillets SolidCraft refuses, on generated parts: one exactly as wide as a round beside its edge
//! is made a hair smaller, one it can't build is left suppressed where the rest agrees with the
//! part. Needs solidcraft-cli.
use std::sync::Mutex;

use serde_json::{json, Value};
use sw2sc_core::cli::CliEvaluator;
use sw2sc_core::features::{FaceRef, Feature, Sketch, FRONT};
use sw2sc_core::left_out::Piece;
use sw2sc_core::search::{rebuild, Outcome};
use sw2sc_core::verify::{Eval, Evaluator};

// CliEvaluator uses a process-specific scratch directory.
static CLI_TEST: Mutex<()> = Mutex::new(());

/// SolidCraft, but for the fillets it is made to refuse.
struct Refusing(CliEvaluator);

impl Evaluator for Refusing {
    fn evaluate(&mut self, design: &Value) -> Option<Eval> {
        let mut e = self.0.evaluate(design)?;
        if design["features"].as_array()?.iter().any(|f| f["type"] == "fillet" && f["suppressed"] == false) {
            e.errors.push("not supported yet: the fillet is larger than the faces beside its edges allow".into());
        }
        Some(e)
    }
    fn edges(&mut self, design: &Value) -> Option<Value> { self.0.edges(design) }
    fn faces(&mut self, design: &Value) -> Option<Value> { self.0.faces(design) }
    fn difference_volume(&mut self, target: &Value, tool: &Value) -> Option<f64> { self.0.difference_volume(target, tool) }
    fn difference_pieces(&mut self, target: &Value, tool: &Value) -> Option<Vec<Piece>> { self.0.difference_pieces(target, tool) }
    fn now(&self) -> f64 { self.0.now() }
}

fn sketch(name: &str, id: usize, points: &[(f64, f64)]) -> Sketch {
    let mut s = Sketch::new(name, id);
    for (k, (x, y)) in points.iter().enumerate() {
        s.points.insert(k as u32 + 1, (x / 1000.0, y / 1000.0));
    }
    s.add_plane(&(FRONT, [0.0; 3]), "test", false);
    s
}

fn drawn(s: Sketch, id: usize) -> Feature {
    let mut f = Feature::new("sketch", &s.name.clone(), id, "moProfileFeature_c");
    f.sketch = Some(s);
    f
}

fn solid(kind: &str, name: &str, id: usize, profile: &str, depth: f64) -> Feature {
    let mut f = Feature::new(kind, name, id, "moExtrusion_c");
    f.profile = Some(profile.into());
    f.depth_mm = Some(depth);
    f.fid = id as u32;
    f
}

fn fillet(id: usize, on: u32, sides: &[u32], radius: f64) -> Feature {
    let mut f = Feature::new("fillet", "Fillet1", id, "moFillet_c");
    f.radius_mm = Some(radius);
    f.fid = id as u32;
    f.edges = sides.iter().map(|v| (FaceRef { side: true, fid: on, v: *v }, FaceRef { side: false, fid: on, v: 0 })).collect();
    f
}

fn design(features: Value) -> Value {
    json!({"format": "solidcraft/28", "name": "reference", "units": "mm", "params": [], "next_id": 90, "features": features})
}

fn half_rod(radius: f64) -> (Vec<Feature>, Value) {
    let mut s = sketch("Sketch1", 1, &[(-5.0, 0.0), (5.0, 0.0), (0.0, 0.0)]);
    s.lines = vec![(1, 2)];
    s.arcs = vec![(2, 1, 3)];
    let feats = vec![drawn(s, 1), solid("boss", "Boss-Extrude1", 2, "Sketch1", 20.0), fillet(3, 2, &[2], radius)];
    // the same solid without a fillet: a rod ending in a ball, cut in half
    let reference = design(json!([
        {"id": 1, "name": "Rod", "type": "cylinder", "suppressed": false, "base": [0, 0, 0], "axis": [0, 0, 1], "radius": "5", "height": "15", "operation": "new_body", "body_names": ["Body1"]},
        {"id": 2, "name": "Ball", "type": "sphere", "suppressed": false, "center": [0, 0, 15], "radius": "5", "operation": "join"},
        {"id": 3, "name": "Half", "type": "box", "suppressed": false, "corner": [-10, -10, -1], "length": "20", "width": "10", "height": "30", "operation": "cut"}]));
    (feats, reference)
}

/// A plate with a hole through it and a fillet on one of its top edges; the reference has its hole
/// at `hole`, and a pocket on top where `pocket` says so.
fn plate(hole: (f64, f64), pocket: Option<[f64; 3]>) -> (Vec<Feature>, Value) {
    let mut s = sketch("Sketch1", 1, &[(0.0, 0.0), (40.0, 0.0), (40.0, 30.0), (0.0, 30.0)]);
    s.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
    let mut h = sketch("Sketch2", 3, &[(25.0, 15.0)]);
    h.circles = vec![(1, 0.003)];
    let mut cut = solid("cut", "Cut-Extrude1", 4, "Sketch2", 10.0);
    cut.through_all = true;
    let feats = vec![drawn(s, 1), solid("boss", "Boss-Extrude1", 2, "Sketch1", 10.0), fillet(5, 2, &[1], 2.0), drawn(h, 3), cut];
    let mut features = vec![
        json!({"id": 1, "name": "Plate", "type": "box", "suppressed": false, "corner": [0, 0, 0], "length": "40", "width": "30", "height": "10", "operation": "new_body", "body_names": ["Body1"]}),
        json!({"id": 2, "name": "Round", "type": "fillet", "suppressed": false, "edges": [[20, 0, 10]], "radius": "2"}),
        json!({"id": 3, "name": "Hole", "type": "cylinder", "suppressed": false, "base": [hole.0, hole.1, -1], "axis": [0, 0, 1], "radius": "3", "height": "20", "operation": "cut"})];
    if let Some(corner) = pocket {
        features.push(json!({"id": 4, "name": "Pocket", "type": "box", "suppressed": false, "corner": corner, "length": "4", "width": "2", "height": "3", "operation": "cut"}));
    }
    (feats, design(json!(features)))
}

fn refused((mut feats, reference): (Vec<Feature>, Value)) -> Option<(Option<Value>, Outcome)> {
    let mut ev = Refusing(CliEvaluator::find()?);
    Some(rebuild(&mut feats, &reference, "t", &mut ev))
}

fn round(design: &Value) -> &Value {
    design["features"].as_array().unwrap().iter().find(|f| f["type"] == "fillet").unwrap()
}

#[test]
fn a_fillet_as_wide_as_the_round_beside_it_is_made_a_hair_smaller() {
    let _guard = CLI_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut ev) = CliEvaluator::find() else { return };
    let (mut feats, reference) = half_rod(5.0);
    let (built, out) = rebuild(&mut feats, &reference, "t", &mut ev);
    let built = built.unwrap_or_else(|| panic!("no rebuild: {:?}", out.stuck));
    // (released versions refuse the full width; later ones build it)
    let radius = round(&built)["radius"].as_str().unwrap();
    assert!(["Fillet1_D1 - 0.0001", "Fillet1_D1"].contains(&radius), "{radius}");
    assert_eq!(round(&built)["suppressed"], false);
    assert!(out.left_out.is_empty());
    // one that fits keeps its radius
    let (mut feats, _) = half_rod(4.0);
    let own = {
        let mut other = feats.clone();
        let mut d = reference.clone();
        d["features"] = json!([{"id": 1, "name": "Rod", "type": "cylinder", "suppressed": false, "base": [0, 0, 0], "axis": [0, 0, 1], "radius": "5", "height": "20", "operation": "new_body", "body_names": ["Body1"]},
            {"id": 3, "name": "Half", "type": "box", "suppressed": false, "corner": [-10, -10, -1], "length": "20", "width": "10", "height": "30", "operation": "cut"},
            {"id": 4, "name": "Round", "type": "fillet", "suppressed": false, "tangent_chain": false, "edges": [[0, 5, 20]], "radius": "4"}]);
        other.clear();
        d
    };
    let (built, out) = rebuild(&mut feats, &own, "t", &mut ev);
    let built = built.unwrap_or_else(|| panic!("no rebuild: {:?}", out.stuck));
    assert_eq!(round(&built)["radius"], "Fillet1_D1");
}

#[test]
fn a_fillet_solidcraft_refuses_is_left_suppressed_and_named() {
    let _guard = CLI_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let Some((built, out)) = refused(plate((25.0, 15.0), None)) else { return };
    let built = built.unwrap_or_else(|| panic!("no rebuild: {:?}", out.stuck));
    assert_eq!(round(&built)["suppressed"], true);
    assert_eq!(round(&built)["radius"], "Fillet1_D1");
    assert_eq!(round(&built)["edges"].as_array().unwrap().len(), 1);
    assert_eq!(out.left_out.len(), 1);
    assert_eq!(out.left_out[0].0, "Fillet1");
    assert!(out.left_out[0].1.contains("larger than the faces"));
    // the cut after it is in the tree too
    assert!(built["features"].as_array().unwrap().iter().any(|f| f["operation"] == "cut"));
}

#[test]
fn a_left_out_fillet_hides_no_other_difference() {
    let _guard = CLI_TEST.lock().unwrap_or_else(|e| e.into_inner());
    for (what, hole, pocket) in [
        ("the hole 0.2 mm to the side", (25.2, 15.0), None),
        ("a pocket the tree lacks", (25.0, 15.0), Some([5.0, 20.0, 9.0])),
        ("a pocket the tree lacks, at the fillet", (25.0, 15.0), Some([5.0, 1.0, 5.0])),
    ] {
        let Some((built, out)) = refused(plate(hole, pocket)) else { return };
        assert!(built.is_none() && out.left_out.is_empty(), "{what}: accepted");
        assert!(out.stuck.is_some_and(|s| s.contains("Fillet1") || s.contains("Cut-Extrude1")), "{what}");
    }
}

/// `Refusing`, with the partial tree asked for.
struct Keeping(Refusing);

impl Evaluator for Keeping {
    fn evaluate(&mut self, design: &Value) -> Option<Eval> { self.0.evaluate(design) }
    fn keep_partial(&self) -> bool { true }
    fn edges(&mut self, design: &Value) -> Option<Value> { self.0.edges(design) }
    fn faces(&mut self, design: &Value) -> Option<Value> { self.0.faces(design) }
    fn difference_volume(&mut self, target: &Value, tool: &Value) -> Option<f64> { self.0.difference_volume(target, tool) }
    fn difference_pieces(&mut self, target: &Value, tool: &Value) -> Option<Vec<Piece>> { self.0.difference_pieces(target, tool) }
    fn now(&self) -> f64 { self.0.now() }
}

#[test]
fn a_tree_that_doesnt_match_is_kept_only_when_asked_for() {
    let _guard = CLI_TEST.lock().unwrap_or_else(|e| e.into_inner());
    // a pocket the tree lacks: never a match
    let (mut feats, reference) = plate((25.0, 15.0), Some([5.0, 20.0, 9.0]));
    let Some(cli) = CliEvaluator::find() else { return };
    let mut ev = Keeping(Refusing(cli));
    let (built, out) = rebuild(&mut feats, &reference, "t", &mut ev);
    assert!(built.is_none(), "reported as a match");
    let partial = out.partial.expect("no tree kept");
    assert_eq!(round(&partial.design)["suppressed"], true);
    assert_eq!(partial.suppressed.len(), 1);
    assert_eq!(partial.suppressed[0].0, "Fillet1");
    assert!(partial.suppressed[0].1.contains("larger than the faces"), "{}", partial.suppressed[0].1);
    assert!(partial.design["features"].as_array().unwrap().iter().any(|f| f["operation"] == "cut"));
}
