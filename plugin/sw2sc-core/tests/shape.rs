//! Geometric acceptance of generated solids, using solidcraft-cli when it is available.
use std::collections::HashMap;
use std::sync::Mutex;

use sw2sc_core::cli::CliEvaluator;
use sw2sc_core::design::{design, Choices, Picks};
use sw2sc_core::features::{Feature, Sketch, FRONT};
use serde_json::{json, Value};
use sw2sc_core::verify::{edges_pair, edges_total_alike, faces_pair, same, same_boundary, same_shape, same_shape_by_faces, Eval, Evaluator};

// CliEvaluator uses a process-specific scratch directory.
static CLI_TEST: Mutex<()> = Mutex::new(());

struct NoDifference(CliEvaluator);

impl Evaluator for NoDifference {
    fn evaluate(&mut self, design: &serde_json::Value) -> Option<Eval> { self.0.evaluate(design) }
    fn edges(&mut self, design: &serde_json::Value) -> Option<serde_json::Value> { self.0.edges(design) }
    fn faces(&mut self, design: &serde_json::Value) -> Option<serde_json::Value> { self.0.faces(design) }
    fn difference_volume(&mut self, _target: &serde_json::Value, _tool: &serde_json::Value) -> Option<f64> { None }
    fn now(&self) -> f64 { self.0.now() }
}

#[test]
fn the_slit_of_a_rounded_face_is_no_edge() {
    let edge = |name: &str, x: f64| json!({"name": name, "start": [x, 0.0, 0.0], "mid": [x, 1.0, 0.0], "end": [x, 2.0, 0.0], "length": 2.0});
    let part = json!([edge("F1:a|F1:b", 0.0), edge("F1:b|F1:c", 5.0)]);
    let with = |name: &str| json!([edge("F3:top|F4:side", 0.0), edge("F4:side|F4:end", 5.0), edge(name, 9.0)]);
    assert!(edges_pair(&part, &with("F5:blend(F3:top|F4:side:c1)"), 0.01));
    // an edge between the blend and another face counts
    assert!(!edges_pair(&part, &with("F3:top|F5:blend(F3:top|F4:side:c1)"), 0.01));
    assert!(!edges_pair(&part, &with("F5:blend(F3:top|F4:side:c1)|F4:side:c1"), 0.01));
}

#[test]
fn edges_cut_at_other_places_total_alike_between_each_two_faces() {
    let face = |name: &str, z: f64| json!({"name": name, "surface_type": "plane", "area": 4.0, "centroid": [0.0, 0.0, z]});
    let faces = |a: &str, b: &str| json!([face(a, 0.0), face(b, 1.0)]);
    let edge = |name: &str, length: f64| json!({"name": name, "length": length});
    let (ours, part) = (faces("F1:a", "F1:b"), faces("F3:face:0", "F3:face:1"));
    let whole = json!([edge("F3:face:0|F3:face:1", 8.0)]);
    let cut = json!([edge("F1:a|F1:b~1", 3.0), edge("F1:a|F1:b~2", 5.0)]);
    assert!(edges_total_alike(&part, &ours, &whole, &cut, 0.01));
    // shorter between them, or a face the list doesn't have
    assert!(!edges_total_alike(&part, &ours, &whole, &json!([edge("F1:a|F1:b", 7.9)]), 0.01));
    assert!(!edges_total_alike(&part, &ours, &whole, &json!([edge("F1:a|F1:c", 8.0)]), 0.01));
}

/// Two 1 mm cubes, the second at `x`, listed as `bodies` bodies; with `turned`, one edge elsewhere.
struct Cubes;

impl Evaluator for Cubes {
    fn evaluate(&mut self, d: &Value) -> Option<Eval> {
        let names = (0..d["bodies"].as_u64()?).map(|n| format!("Body{n}")).collect();
        Some(Eval { volume: Some(2.0), area: Some(12.0), lo: Some([0.0; 3]), hi: Some([6.0, 1.0, 1.0]), com: Some([3.0, 0.5, 0.5]), names, ..Default::default() })
    }
    fn faces(&mut self, d: &Value) -> Option<Value> {
        let mut out = Vec::new();
        for x in [0.0, d["x"].as_f64()?] {
            for axis in 0..3 {
                for side in [0.0, 1.0] {
                    let (mut at, mut normal) = ([x + 0.5, 0.5, 0.5], [0.0; 3]);
                    at[axis] += side - 0.5;
                    normal[axis] = 1.0;
                    out.push(json!({"surface_type": "plane", "area": 1.0, "centroid": at, "exact": true, "plane_normal": normal}));
                }
            }
        }
        out.truncate(d["faces"].as_u64().unwrap_or(12) as usize);
        Some(Value::Array(out))
    }
    fn edges(&mut self, d: &Value) -> Option<Value> {
        let mut out = Vec::new();
        for x in [0.0, d["x"].as_f64()?] {
            for (a, b) in [([0.0, 0.0], [0.0, 1.0]), ([0.0, 1.0], [1.0, 1.0]), ([1.0, 1.0], [1.0, 0.0]), ([1.0, 0.0], [0.0, 0.0])] {
                let y = if d["turned"] == true { 0.5 } else { 0.0 };
                out.push(json!({"start": [x + a[0], a[1], y], "end": [x + b[0], b[1], y], "length": 1.0,
                                "mid": [x + (a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0, y]}));
            }
        }
        Some(Value::Array(out))
    }
    fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> { None }
    fn now(&self) -> f64 { 0.0 }
}

#[test]
fn a_part_of_two_bodies_is_the_solid_that_holds_both_as_one() {
    let solid = json!({"bodies": 1, "x": 5.0});
    assert!(same_boundary(&mut Cubes, &solid, &json!({"bodies": 2, "x": 5.0})));
    // the second body elsewhere, a face missing, other edges: the totals alone would accept each
    for wrong in [json!({"bodies": 2, "x": 4.9}), json!({"bodies": 2, "x": 5.0, "faces": 11}), json!({"bodies": 2, "x": 5.0, "turned": true})] {
        assert!(!same_boundary(&mut Cubes, &solid, &wrong), "{wrong}");
    }
}

fn box_design(move_by: f64) -> serde_json::Value {
    let mut sk = Sketch::new("Sketch1", 0);
    for (k, (x, y)) in [(1, (0.0, 0.0)), (2, (10.0, 0.0)), (3, (10.0, 10.0)), (4, (0.0, 10.0))] {
        sk.points.insert(k, (x / 1000.0, y / 1000.0));
    }
    sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
    sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
    let mut sketch = Feature::new("sketch", "Sketch1", 0, "moProfileFeature_c");
    sketch.sketch = Some(sk);
    let mut boss = Feature::new("boss", "Boss-Extrude1", 1, "moExtrusion_c");
    boss.profile = Some("Sketch1".into());
    boss.depth_mm = Some(10.0);
    let mut feats = vec![sketch, boss];
    if move_by != 0.0 {
        let mut movement = Feature::new("move", "Move", 2, "moMoveCopyBody_c");
        movement.translate = Some([move_by, 0.0, 0.0]);
        feats.push(movement);
    }
    design("Box", &mut feats, &Choices::new(), &HashMap::new(), true, &Picks::new(), None)
}

#[test]
fn identical_solids_pass_and_a_shifted_solid_fails() {
    let _guard = CLI_TEST.lock().unwrap();
    let Some(mut ev) = CliEvaluator::find() else { return };
    let reference = box_design(0.0);
    let same = box_design(0.0);
    let shifted = box_design(20.0);
    assert!(same_shape(&mut ev, &reference, &same));
    assert!(!same_shape(&mut ev, &reference, &shifted));
    assert!(same_shape_by_faces(&mut ev, &reference, &same));
    assert!(!same_shape_by_faces(&mut ev, &reference, &shifted));
    let mut without_booleans = NoDifference(ev);
    assert!(same_shape(&mut without_booleans, &reference, &same));
    assert!(!same_shape(&mut without_booleans, &reference, &shifted));
}

fn plate_with_holes(holes_on_x: bool) -> serde_json::Value {
    let mut sk = Sketch::new("Sketch1", 0);
    for (id, p) in [(1, (-0.05, -0.05)), (2, (0.05, -0.05)),
                    (3, (0.05, 0.05)), (4, (-0.05, 0.05))] {
        sk.points.insert(id, p);
    }
    let centres = if holes_on_x { [(-0.02, 0.0), (0.02, 0.0)] } else { [(0.0, -0.02), (0.0, 0.02)] };
    for (id, centre) in [5, 6].into_iter().zip(centres) {
        sk.points.insert(id, centre);
        sk.circles.push((id, 0.005));
    }
    sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
    sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
    let mut sketch = Feature::new("sketch", "Sketch1", 0, "moProfileFeature_c");
    sketch.sketch = Some(sk);
    let mut boss = Feature::new("boss", "Boss-Extrude1", 1, "moExtrusion_c");
    boss.profile = Some("Sketch1".into());
    boss.depth_mm = Some(10.0);
    design("Plate", &mut vec![sketch, boss], &Choices::new(), &HashMap::new(), true, &Picks::new(), None)
}

#[test]
fn orthogonal_holes_are_not_the_same_solid() {
    let _guard = CLI_TEST.lock().unwrap();
    let Some(mut ev) = CliEvaluator::find() else { return };
    let reference = plate_with_holes(true);
    let rotated = plate_with_holes(false);
    let a = ev.evaluate(&reference).expect("reference builds");
    let b = ev.evaluate(&rotated).expect("rotated plate builds");
    assert!(same(Some(&a), Some(&b)), "the metric filter alone accepts both: {a:?} {b:?}");
    assert!(!same_shape(&mut ev, &reference, &rotated));
    assert!(!same_shape_by_faces(&mut ev, &reference, &rotated));
    assert!(same_boundary(&mut ev, &reference, &reference));
    assert!(!same_boundary(&mut ev, &reference, &rotated));
    let mut without_booleans = NoDifference(ev);
    assert!(same_shape(&mut without_booleans, &reference, &reference));
    assert!(!same_shape(&mut without_booleans, &reference, &rotated));
}

#[test]
fn a_boundary_is_compared_face_by_face_and_edge_by_edge() {
    let face = |kind: &str, area: f64, at: [f64; 3]| json!({"surface_type": kind, "area": area, "centroid": at, "plane_normal": if kind == "plane" { json!([0.0, 0.0, 1.0]) } else { Value::Null }, "exact": true, "name": "x", "index": 0, "point": at});
    let part = json!([face("plane", 9.6, [0.0, 0.0, 1.0]), face("spline", 0.416, [5.0, 1.0, 0.0])]);
    // the round SolidCraft computes lies some thousandths from the saved one and is of another kind
    assert!(faces_pair(&part, &json!([face("other", 0.416001, [5.003, 1.0, 0.0]), face("plane", 9.60001, [0.0, 0.0, 1.0])]), 0.01));
    // a round elsewhere, of another size, a face more, a flat face that isn't flat or is turned
    assert!(!faces_pair(&part, &json!([face("other", 0.416, [5.03, 1.0, 0.0]), face("plane", 9.6, [0.0, 0.0, 1.0])]), 0.01));
    assert!(!faces_pair(&part, &json!([face("other", 0.42, [5.0, 1.0, 0.0]), face("plane", 9.6, [0.0, 0.0, 1.0])]), 0.01));
    assert!(!faces_pair(&part, &json!([part[0], part[1], part[1]]), 0.01));
    assert!(!faces_pair(&part, &json!([part[1], face("other", 9.6, [0.0, 0.0, 1.0])]), 0.01));
    let mut turned = part.clone();
    turned[0]["plane_normal"] = json!([0.0, 0.01, 0.99995]);
    assert!(!faces_pair(&part, &turned, 0.01));
    assert!(!faces_pair(&json!([]), &json!([]), 0.01));

    let line = |a: [f64; 3], b: [f64; 3]| json!({"start": a, "end": b, "mid": [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0, (a[2] + b[2]) / 2.0], "length": ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()});
    let ring = |from: f64| json!({"start": [from, 0.0, 0.0], "end": [from, 0.0, 0.0], "mid": [-from, 0.0, 0.0], "length": 12.566});
    let (a, b, c, d) = ([0.0; 3], [10.0, 0.0, 0.0], [10.0, 5.0, 0.0], [0.0, 5.0, 0.0]);
    let edges = json!([line(a, b), line(b, c), line(c, d), line(d, a), ring(2.0)]);
    // run the other way, begun elsewhere on the ring, one in two pieces
    assert!(edges_pair(&edges, &json!([line(b, a), line(b, c), line(c, [4.0, 5.0, 0.0]), line([4.0, 5.0, 0.0], d), line(d, a), ring(-2.0)]), 0.01));
    // one elsewhere, one missing, most of them different
    assert!(!edges_pair(&edges, &json!([line(a, b), line(b, c), line(c, [0.0, 6.0, 0.0]), line(d, a), ring(2.0)]), 0.01));
    assert!(!edges_pair(&edges, &json!([line(a, b), line(b, c), line(c, d), line(d, a)]), 0.01));
    assert!(!edges_pair(&edges, &json!([line(a, c), line(b, d), line(c, a), line(d, b), ring(2.0)]), 0.01));
    // the slit of a round face is no edge: it may be anywhere on it
    let slit = |x: f64| { let mut e = line([x, 0.0, 0.0], [x, 5.0 + x, 0.0]); e["name"] = json!("F3:side:c1"); e };
    let with = |x: f64| { let mut v = edges.clone(); (0..6).for_each(|_| v.as_array_mut().unwrap().push(slit(x))); v };
    assert!(edges_pair(&with(1.0), &with(2.0), 0.01));
}
