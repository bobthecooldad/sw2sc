//! Regions whose record names curves the sketch has no record of, in the tree built from the
//! records alone. Made-up sketches throughout.
use serde_json::{json, Value};
use sw2sc_core::features::{Feature, Sketch, FRONT};
use sw2sc_core::search::direct;
use sw2sc_core::verify::{Eval, Evaluator};

/// Builds everything; the body so far has the edges given.
struct Builds(Value);

impl Evaluator for Builds {
    fn evaluate(&mut self, _: &Value) -> Option<Eval> { Some(Eval { volume: Some(1.0), ..Default::default() }) }
    fn edges(&mut self, _: &Value) -> Option<Value> { Some(self.0.clone()) }
    fn faces(&mut self, _: &Value) -> Option<Value> { None }
    fn difference_volume(&mut self, _: &Value, _: &Value) -> Option<f64> { None }
    fn now(&self) -> f64 { 0.0 }
}

fn sketch(name: &str, draw: impl Fn(&mut Sketch)) -> Feature {
    let mut sk = Sketch::new(name, 0);
    sk.add_plane(&(FRONT, [0.0; 3]), "front", false);
    draw(&mut sk);
    Feature { kind: "sketch".into(), name: name.into(), sketch: Some(sk), ..Default::default() }
}

fn boss(name: &str, profile: &str) -> Feature {
    Feature { kind: "boss".into(), name: name.into(), profile: Some(profile.into()), depth_mm: Some(5.0), ..Default::default() }
}

/// Two upright lines 2 mm apart and 10 mm long, and a small circle beside them.
fn strip(sk: &mut Sketch) {
    sk.points.extend([(1, (-0.001, -0.005)), (2, (-0.001, 0.005)), (3, (0.001, -0.005)), (4, (0.001, 0.005)), (5, (0.02, 0.0))]);
    sk.lines = vec![(1, 2), (3, 4)];
    sk.circles = vec![(5, 0.003)];
}

/// The region between the lines, closed by two curves the sketch has no record of.
fn picked(sketch: &Feature, name: &str) -> Feature {
    let side = |c: &str, s| (c.to_string(), s);
    let region = vec![side("l1", Some("right")), side("?7", None), side("l2", Some("left")), side("?8", None)];
    let mut f = boss(name, &sketch.name);
    f.edge_regions = Some(Box::new((sketch.sketch.clone().unwrap(), vec![region])));
    f
}

fn loops(design: &Value, name: &str) -> Value {
    design["features"].as_array().unwrap().iter().find(|g| g["name"] == name).unwrap()["profiles"]["loops"].clone()
}

#[test]
fn a_region_is_closed_by_the_curves_drawn_again() {
    let sk = sketch("Sketch1", |sk| {
        strip(sk);
        sk.lines.extend([(2, 4), (1, 3)]);
    });
    let f = picked(&sk, "Boss1");
    let built = direct(&mut [sk, f], "part", &mut Builds(Value::Null)).unwrap();
    assert_eq!(loops(&built.design, "Boss1"), json!([["l1", "l3", "l2", "l4"]]));
}

#[test]
fn a_region_is_closed_by_edges_of_the_body_so_far() {
    let base = sketch("Sketch1", |sk| {
        sk.points.insert(1, (0.0, 0.0));
        sk.circles = vec![(1, 0.005)];
    });
    let sk = sketch("Sketch2", strip);
    let f = picked(&sk, "Boss2");
    let edge = |y: f64| json!({"start": [-1.0, y, 0.0], "end": [1.0, y, 0.0], "mid": [0.0, y, 0.0], "length": 2.0});
    let built = direct(&mut [base, boss("Boss1", "Sketch1"), sk, f], "part", &mut Builds(json!([edge(5.0), edge(-5.0)]))).unwrap();
    assert_eq!(loops(&built.design, "Boss1"), json!([["c1"]]));
    let drawn = loops(&built.design, "Boss2");
    assert_eq!(drawn[0].as_array().unwrap().len(), 4, "{drawn}");
    assert!(drawn[0].as_array().unwrap().contains(&json!("l3")) && drawn[0].as_array().unwrap().contains(&json!("l4")), "{drawn}");
}

/// Four lines across the strip where a region needs two: a pair 10 mm apart and one 6 mm apart, so six ways.
fn several_ways() -> (Feature, Feature) {
    let sk = sketch("Sketch1", |sk| {
        strip(sk);
        sk.points.extend([(6, (-0.001, -0.003)), (7, (-0.001, 0.003)), (8, (0.001, -0.003)), (9, (0.001, 0.003))]);
        sk.lines.extend([(2, 4), (1, 3), (7, 9), (6, 8)]);
    });
    let f = picked(&sk, "Boss1");
    (sk, f)
}

#[test]
fn of_several_ways_to_close_a_region_none_is_chosen() {
    let (sk, f) = several_ways();
    let built = direct(&mut [sk, f], "part", &mut Builds(Value::Null));
    let suppressed = built.map(|b| b.suppressed).unwrap_or_default();
    assert!(suppressed.iter().any(|(name, why)| name == "Boss1" && why.contains("ways to take them")), "{suppressed:?}");
}

#[test]
fn the_recorded_box_of_a_region_leaves_one_of_its_ways() {
    for (across, loops_want) in [(0.010_f64, json!([["l1", "l3", "l2", "l4"]])), (0.006, json!([["l1", "l5", "l2", "l6"]]))] {
        let (sk, mut f) = several_ways();
        f.region_boxes = vec![[0.0, 0.0, 0.0, across.hypot(0.002)]];
        let built = direct(&mut [sk, f], "part", &mut Builds(Value::Null)).unwrap();
        assert!(built.suppressed.is_empty(), "{:?}", built.suppressed);
        assert_eq!(loops(&built.design, "Boss1"), loops_want);
    }
}

#[test]
fn a_box_that_fits_no_way_rules_none_out() {
    // (the box of a size the sketch had before)
    let old = vec![[0.0, 0.0, 0.0, 0.5]];
    let (sk, mut f) = several_ways();
    f.region_boxes = old.clone();
    let suppressed = direct(&mut [sk, f], "part", &mut Builds(Value::Null)).map(|b| b.suppressed).unwrap_or_default();
    assert!(suppressed.iter().any(|(name, why)| name == "Boss1" && why.contains("6 ways")), "{suppressed:?}");
    let sk = sketch("Sketch1", |sk| {
        strip(sk);
        sk.lines.extend([(2, 4), (1, 3)]);
    });
    let mut f = picked(&sk, "Boss1");
    f.region_boxes = old;
    let built = direct(&mut [sk, f], "part", &mut Builds(Value::Null)).unwrap();
    assert_eq!(loops(&built.design, "Boss1"), json!([["l1", "l3", "l2", "l4"]]));
}

#[test]
fn a_region_no_way_closes_is_not_built_from_the_whole_sketch() {
    let sk = sketch("Sketch1", strip);
    let f = picked(&sk, "Boss1");
    let suppressed = direct(&mut [sk, f], "part", &mut Builds(Value::Null)).map(|b| b.suppressed).unwrap_or_default();
    assert_eq!(suppressed, [("Boss1".to_string(), "its regions name curves that weren't found".to_string())]);
}
