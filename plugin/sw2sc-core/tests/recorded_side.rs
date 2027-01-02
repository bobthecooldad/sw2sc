//! The side of its sketch an extrude goes to, when nothing has been searched.
use std::collections::HashMap;

use sw2sc_core::design::{design, Choices, Picks};
use sw2sc_core::features::{Feature, Sketch, FRONT};

/// The direction written for a plate (`kind` "boss") or a hole in it, as its file records it.
fn written(kind: &str, record: impl Fn(&mut Feature)) -> String {
    let sketch = |name: &str, at, radius| {
        let mut sk = Sketch::new(name, at);
        sk.points.insert(1, (0.0, 0.0));
        sk.circles.push((1, radius));
        sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
        let mut f = Feature::new("sketch", name, at, "moProfileFeature_c");
        f.sketch = Some(sk);
        f
    };
    let extrude = |kind: &str, at, profile: &str| {
        let mut f = Feature::new(kind, kind, at, "moExtrusion_c");
        f.depth_mm = Some(5.0);
        f.profile = Some(profile.into());
        f
    };
    let mut feats = vec![sketch("Sketch1", 0, 0.02), extrude("boss", 1, "Sketch1"), sketch("Sketch2", 2, 0.004), extrude("cut", 3, "Sketch2")];
    record(feats.iter_mut().find(|f| f.kind == kind).unwrap());
    let d = design("t", &mut feats, &Choices::new(), &HashMap::new(), true, &Picks::new(), None);
    let g = d["features"].as_array().unwrap().iter().find(|f| f["name"] == kind).unwrap();
    g["extent"]["direction"].as_str().unwrap().into()
}

#[test]
fn a_boss_goes_along_its_sketchs_normal_and_a_cut_against_it_unless_reversed() {
    for (kind, reversed, side) in [("boss", false, "positive"), ("boss", true, "negative"), ("cut", false, "negative"), ("cut", true, "positive")] {
        assert_eq!(written(kind, |f| f.reverse_direction = Some(reversed)), side, "{kind} {reversed}");
    }
}

#[test]
fn the_ends_of_its_depth_settle_it() {
    for (z, side) in [(0.005, "positive"), (-0.005, "negative")] {
        assert_eq!(written("cut", |f| {
            f.reverse_direction = Some(z < 0.0);
            f.depth_end = Some(([0.0; 3], [0.0, 0.0, z]));
        }), side);
    }
}

#[test]
fn a_mid_plane_extrude_stays_symmetric() {
    assert_eq!(written("cut", |f| (f.mid_plane, f.reverse_direction) = (true, Some(false))), "symmetric");
}
