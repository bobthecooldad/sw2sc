//! Geometric acceptance of generated solids, using solidcraft-cli when it is available.
use std::collections::HashMap;
use std::sync::Mutex;

use sw2sc_core::cli::CliEvaluator;
use sw2sc_core::design::{design, Choices, Picks};
use sw2sc_core::features::{Feature, Sketch, FRONT};
use sw2sc_core::verify::{same, same_shape, same_shape_by_faces, Eval, Evaluator};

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
    let mut without_booleans = NoDifference(ev);
    assert!(same_shape(&mut without_booleans, &reference, &reference));
    assert!(!same_shape(&mut without_booleans, &reference, &rotated));
}
