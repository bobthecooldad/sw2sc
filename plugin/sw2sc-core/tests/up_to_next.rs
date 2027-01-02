//! A cut that ends at the next face, where that face is round (as the Python's test_up_to_next).
//! Needs solidcraft-cli.
use std::collections::HashMap;

use sw2sc_core::cli::CliEvaluator;
use sw2sc_core::design::{design, Choices, Picks};
use sw2sc_core::features::{Feature, Sketch, FRONT};
use sw2sc_core::search::rebuild;

/// A round bar and a hole from its middle out through its curved wall.
fn bar_with_a_side_hole(end_type: Option<i32>) -> Vec<Feature> {
    let sketch = |name: &str, at, centre, radius, plane| {
        let mut sk = Sketch::new(name, at);
        sk.points.insert(1, centre);
        sk.circles.push((1, radius));
        sk.add_plane(&(plane, [0.0; 3]), "test", false);
        let mut f = Feature::new("sketch", name, at, "moProfileFeature_c");
        f.sketch = Some(sk);
        f
    };
    let mut boss = Feature::new("boss", "Boss-Extrude1", 1, "moExtrusion_c");
    boss.depth_mm = Some(40.0);
    boss.profile = Some("Sketch1".into());
    let mut cut = Feature::new("cut", "Cut-Extrude1", 3, "moICE_c");
    cut.profile = Some("Sketch2".into());
    cut.through_all = end_type.is_none();
    cut.end_type = end_type;
    let side = [[1., 0., 0.], [0., 0., 1.], [0., -1., 0.]];
    vec![sketch("Sketch1", 0, (0., 0.), 0.02, FRONT), boss, sketch("Sketch2", 2, (0., 0.015), 0.004, side), cut]
}

#[test]
fn a_cut_up_to_a_round_wall_is_rebuilt() {
    let Some(mut ev) = CliEvaluator::find() else { return };
    for (side, end_type) in [("positive", 2), ("negative", 2), ("positive", 4)] {
        let mut choices = Choices::new();
        choices.insert("Cut-Extrude1".into(), serde_json::json!([side, "cut"]));
        let saved = design("t", &mut bar_with_a_side_hole(None), &choices, &HashMap::new(), true, &Picks::new(), None);
        let (built, _out) = rebuild(&mut bar_with_a_side_hole(Some(end_type)), &saved, "t", &mut ev);
        let built = built.expect("a rebuild that matches");
        let extent = &built["features"].as_array().unwrap().last().unwrap()["extent"];
        // up to next stays up to next; a lost surface end is reached by going through all
        let end = if end_type == 2 { "to_next" } else { "through_all" };
        assert_eq!((extent["direction"].as_str(), extent[end].as_bool()), (Some(side), Some(true)));
    }
}
