//! Sketches drawn on a face follow it. The solids are built with solidcraft-cli when it is there.
use serde_json::{json, Value};
use sw2sc_core::cli::CliEvaluator;
use sw2sc_core::features::{Feature, Sketch};
use sw2sc_core::on_face::{attach, drawn_on_a_face, only_face};
use sw2sc_core::verify::Evaluator;

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

fn drawn(how: &str, z_mm: f64) -> Sketch {
    let mut sk = Sketch::new("Pocket sketch", 0);
    sk.planes.push((([X, Y, Z], [0.0, 0.0, z_mm / 1000.0]), how.into()));
    sk
}

fn square(id: i64, name: &str, z: f64, lo: f64, hi: f64) -> Value {
    let points: Vec<Value> = [[lo, lo], [hi, lo], [hi, hi], [lo, hi]].iter().enumerate()
        .map(|(i, p)| json!({"id": format!("p{i}"), "pos": p, "fixed": true})).collect();
    let curves: Vec<Value> = (0..4).map(|i| json!({"id": format!("l{i}"), "type": "line", "a": i, "b": (i + 1) % 4, "construction": false})).collect();
    json!({"id": id, "name": name, "type": "sketch", "suppressed": false,
           "plane": {"type": "custom", "plane": {"origin": [0.0, 0.0, z], "x_dir": X, "y_dir": Y}},
           "sketch": {"points": points, "curves": curves, "constraints": []}})
}

fn extrude(id: i64, sketch: i64, name: &str, operation: &str, direction: &str, depth: &str) -> Value {
    json!({"id": id, "name": name, "type": "extrude", "suppressed": false, "sketch": sketch, "operation": operation,
           "profiles": {"type": "all"}, "extent": {"convention": "total_distance", "direction": direction, "distance": depth}})
}

/// A plate T thick with a pocket 1 mm deep from its top.
fn plate(t: &str) -> Value {
    json!({"format": "solidcraft/69", "name": "Plate", "units": "mm", "next_id": 5,
           "params": [{"name": "T", "expr": t, "unit": "mm"}],
           "features": [square(1, "Plate sketch", 0.0, 0.0, 20.0), extrude(2, 1, "Plate", "new_body", "positive", "T"),
                        square(3, "Pocket sketch", 5.0, 5.0, 10.0), extrude(4, 3, "Pocket", "cut", "negative", "1")]})
}

fn feats(how: &str) -> Vec<Feature> {
    let mut f = Feature::new("sketch", "Pocket sketch", 0, "moProfileFeature_c");
    f.sketch = Some(drawn(how, 5.0));
    vec![f]
}

#[test]
fn only_a_sketch_the_file_puts_on_a_face_counts() {
    let at = [3.0, 4.0, 5.0];
    assert!(drawn_on_a_face(&drawn("face it is on (after its points)", 5.0), &at, &Z));
    assert!(drawn_on_a_face(&drawn("plane reference before it: face the sketch is on", 5.0), &at, &Z));
    assert!(!drawn_on_a_face(&drawn("plane feature 12", 5.0), &at, &Z));
    // the face read lies elsewhere, or is turned
    assert!(!drawn_on_a_face(&drawn("face it is on", 5.01), &at, &Z));
    assert!(!drawn_on_a_face(&drawn("face it is on", 5.0), &at, &X));
}

#[test]
fn a_face_is_taken_only_where_it_is_the_only_one() {
    let face = |name: &str, z: f64, n: [f64; 3]| json!({"name": name, "point": [1.0, 1.0, z], "plane_normal": n});
    let plane = json!({"origin": [0.0, 0.0, 5.0], "x_dir": X, "y_dir": Y});
    let (top, side, below) = (face("F2:top", 5.0, Z), face("F2:side:l1", 5.0, X), face("F2:start", 0.0, Z));
    assert_eq!(only_face(&json!([below, side, top]), &plane).unwrap()["name"], "F2:top");
    assert!(only_face(&json!([top, face("F4:top", 5.0, Z)]), &plane).is_none());
    assert!(only_face(&json!([below, side]), &plane).is_none());
    assert!(only_face(&json!([face("", 5.0, Z)]), &plane).is_none());
}

#[test]
fn a_pocket_stays_under_the_top_of_a_thicker_plate() {
    let Some(mut ev) = CliEvaluator::find() else { return };
    let tree = plate("5");
    let on = attach(&tree, &tree, &feats("face it is on"), &mut ev).expect("attached");
    assert_eq!(on["features"][2]["plane"]["type"], "face");
    assert!(attach(&tree, &tree, &feats("plane feature 12"), &mut ev).is_none());
    let mut thicker = on.clone();
    thicker["params"][0]["expr"] = json!("8");
    let volume = |ev: &mut CliEvaluator, d: &Value| ev.evaluate(d).and_then(|e| e.volume).unwrap();
    assert!((volume(&mut ev, &on) - (20.0 * 20.0 * 5.0 - 25.0)).abs() < 1e-6);
    assert!((volume(&mut ev, &thicker) - (20.0 * 20.0 * 8.0 - 25.0)).abs() < 1e-6);
}

/// Its faces are the plate's; a design with a sketch on a face never builds, or always does.
/// `at`: the seconds gone when asked, `slow` more after each look at faces.
struct Host { loses: bool, at: std::cell::Cell<f64>, slow: f64 }

impl Evaluator for Host {
    fn evaluate(&mut self, d: &Value) -> Option<sw2sc_core::verify::Eval> {
        let lost = d["features"].as_array()?.iter().any(|f| f["plane"]["type"] == "face");
        Some(sw2sc_core::verify::Eval { volume: Some(1.0), area: Some(6.0), lo: Some([0.0; 3]), hi: Some([1.0; 3]), com: Some([0.5; 3]), errors: if lost && self.loses { vec!["the reference no longer exists".into()] } else { vec![] }, ..Default::default() })
    }
    fn edges(&mut self, _d: &Value) -> Option<Value> { None }
    fn faces(&mut self, _d: &Value) -> Option<Value> { self.at.set(self.at.get() + self.slow); Some(json!([{"name": "F2:top", "point": [1.0, 1.0, 5.0], "plane_normal": Z}])) }
    fn difference_volume(&mut self, _a: &Value, _b: &Value) -> Option<f64> { Some(0.0) }
    fn now(&self) -> f64 { self.at.get() }
}

fn host(loses: bool, at: f64, slow: f64) -> Host { Host { loses, at: std::cell::Cell::new(at), slow } }

#[test]
fn a_sketch_whose_face_is_lost_keeps_its_plane() {
    let tree = plate("5");
    assert!(attach(&tree, &tree, &feats("face it is on"), &mut host(true, 0.0, 0.0)).is_none());
}

#[test]
fn a_late_or_slow_part_keeps_its_tree_as_it_is() {
    let tree = plate("5");
    let tried = |at: f64, slow: f64| attach(&tree, &tree, &feats("face it is on"), &mut host(false, at, slow)).is_some();
    assert!(tried(10.0, 100.0));
    assert!(!tried(160.0, 0.0));
    assert!(!tried(140.0, 100.0));
}
