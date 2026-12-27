use super::{first_extrude_directions, first_extrude_plane_matches, named_end_faces};
use crate::features::{FaceRef, Feature};
use serde_json::json;

fn named_end_points(f: &Feature, feats: &[Feature], d: &serde_json::Value, faces: &[serde_json::Value]) -> Vec<serde_json::Value> {
    named_end_faces(f, feats, d, faces).into_iter().map(|face| face["point"].clone()).collect()
}

fn source() -> Feature {
    Feature { name: "Source".into(), kind: "boss".into(), fid: 12, ..Feature::default() }
}

#[test]
fn end_reference_prefers_the_named_feature_and_end() {
    let f = Feature { end_type: Some(4), end_face: Some(FaceRef { side: false, fid: 12, v: 1 }), ..Feature::default() };
    let d = json!({"features": [{"id": 7, "name": "Source", "type": "extrude"}]});
    let faces = vec![json!({"name":"F7:start", "point":[0,0,0]}), json!({"name":"F7:top", "point":[0,0,5]}),
                     json!({"name":"F8:top", "point":[0,0,9]})];
    assert_eq!(named_end_points(&f, &[source()], &d, &faces), vec![json!([0,0,5])]);
}

#[test]
fn side_references_try_distinct_source_faces_and_reject_ambiguous_sources() {
    let f = Feature { end_type: Some(5), end_face: Some(FaceRef { side: true, fid: 12, v: 6 }), ..Feature::default() };
    let d = json!({"features": [{"id": 7, "name": "Source", "type": "extrude"}]});
    let faces = vec![json!({"name":"F7:side:l1", "point":[1,0,0]}), json!({"name":"F7:side:l2", "point":[2,0,0]}),
                     json!({"name":"F7:side:l1", "point":[1,0,0]}), json!({"name":"F7:side:l3", "point":[null,0,0]})];
    assert_eq!(named_end_points(&f, &[source()], &d, &faces), vec![json!([1,0,0]), json!([2,0,0])]);
    assert!(named_end_points(&f, &[source(), source()], &d, &faces).is_empty());
}

#[test]
fn first_blind_extrusion_box_center_orders_planes_without_excluding_them() {
    let sk = Feature { name: "Profile".into(), kind: "sketch".into(), ..Feature::default() };
    let mut boss = Feature { kind: "boss".into(), profile: Some("Profile".into()), depth_mm: Some(12.0),
                             bbox_center_mm: Some([0.0, 6.0, 0.0]), ..Feature::default() };
    let y_normal = ([[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]], [0.0; 3]);
    let z_normal = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);
    assert!(first_extrude_plane_matches(&[sk.clone(), boss.clone()], "Profile", &y_normal));
    assert!(!first_extrude_plane_matches(&[sk.clone(), boss.clone()], "Profile", &z_normal));
    let h = 0.5_f64.sqrt();
    let oblique = ([[-h, h, 0.0], [0.0, 0.0, 1.0], [h, h, 0.0]], [0.0; 3]);
    let mut oblique_boss = boss.clone();
    oblique_boss.bbox_center_mm = Some([6.0*h, 6.0*h, 0.0]);
    assert!(!first_extrude_plane_matches(&[sk.clone(), oblique_boss], "Profile", &oblique));
    boss.bbox_center_mm = Some([0.0, -6.0, 0.0]);
    assert_eq!(first_extrude_directions(&[sk.clone(), boss.clone()], "Profile", &y_normal)[0], "negative");
    boss.both_ways = true;
    assert!(!first_extrude_plane_matches(&[sk.clone(), boss.clone()], "Profile", &y_normal));
    boss.both_ways = false;
    boss.through_all = true;
    assert!(!first_extrude_plane_matches(&[sk, boss], "Profile", &y_normal));
}
