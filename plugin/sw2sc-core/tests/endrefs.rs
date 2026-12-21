//! Reference projections are independent of feature names and document axes.
use std::collections::HashMap;
use sw2sc_core::archive::Record;
use sw2sc_core::features::{endrefs, Feature, Sketch};

const XY: [[f64; 3]; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
const XZ: [[f64; 3]; 3] = [[1., 0., 0.], [0., 0., -1.], [0., 1., 0.]];

#[test]
fn curved_surface_picks_are_bounded_and_only_for_surface_ends() {
    use serde_json::json;
    let mut cut = Feature::new("cut", "cut", 0, "test");
    cut.end_type = Some(4);
    let mut faces = vec![
        json!({"surface_type":"plane", "point":[0,0,0]}),
        json!({"surface_type":"spline", "point":[1,0,0]}),
        json!({"surface_type":"cylinder", "point":[1,0,0]}),
        json!({"surface_type":"cone", "point":[1,0,0]}),
        json!({"surface_type":"sphere", "point":[null,0,0]}),
    ];
    faces.extend((0..12).map(|i| json!({"surface_type":"torus", "point":[i,2,3]})));
    let picks = endrefs::curved_face_points(&cut, &faces);
    assert_eq!(picks[0], json!([1,0,0]));
    assert_eq!(picks.len(), 8);
    cut.end_type = Some(2);
    assert!(endrefs::curved_face_points(&cut, &faces).is_empty());
}

fn sketch(name: &str, fid: u32, axes: [[f64; 3]; 3], origin: [f64; 3]) -> Feature {
    let mut sk = Sketch::new(name, 0);
    sk.planes.push(((axes, origin), "test".into()));
    let mut f = Feature::new("sketch", name, 0, "test");
    f.fid = fid;
    f.sketch = Some(sk);
    f
}

#[test]
fn projects_a_point_from_its_own_sketch() {
    let mut source = sketch("reference", 12, XY, [0., 0., 0.]);
    source.sketch.as_mut().unwrap().points.insert(7, (0., 0.03));
    let profile = sketch("profile", 20, XZ, [0., 0.01, 0.]);
    let mut boss = Feature::new("boss", "boss", 0, "test");
    boss.profile = Some("profile".into());
    boss.end_type = Some(3);
    boss.end_point = Some((12, 7));
    let feats = vec![source, profile, boss.clone()];
    let spans = endrefs::target_spans(&boss, &feats, &HashMap::new());
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].0, "positive");
    assert!((spans[0].1 - 20.).abs() < 1e-8);
    boss.end_point = Some((12, 8));
    assert!(endrefs::target_spans(&boss, &feats, &HashMap::new()).is_empty());
}

#[test]
fn projects_parallel_planes_and_offsets() {
    let profile = sketch("profile", 20, XZ, [0., 0.01, 0.]);
    let mut boss = Feature::new("boss", "boss", 0, "test");
    boss.profile = Some("profile".into());
    boss.end_type = Some(5);
    boss.depth_mm = Some(5.);
    boss.end_plane = Some((
        [[1., 0., 0.], [0., 0., 1.], [0., -1., 0.]],
        [0., 0., -0.035],
    ));
    let feats = vec![profile, boss.clone()];
    let spans = endrefs::target_spans(&boss, &feats, &HashMap::new());
    assert!(spans
        .iter()
        .any(|(d, s)| *d == "positive" && (s - 20.).abs() < 1e-8));
    assert!(spans
        .iter()
        .any(|(d, s)| *d == "positive" && (s - 30.).abs() < 1e-8));
    boss.end_plane = Some((XY, [0., 0., 0.035]));
    assert!(endrefs::target_spans(&boss, &feats, &HashMap::new()).is_empty());
}

#[test]
fn rejects_inconsistent_point_handles() {
    let mut bytes = vec![0u8; 260];
    let records: Vec<Record> = [
        (0, "feature"),
        (10, "moEndSpec_c"),
        (20, "moPointRef_w"),
        (30, "moCompSketchEntHandle_c"),
        (120, "sgPointHandle"),
    ]
    .iter()
    .enumerate()
    .map(|(i, (offset, cls))| Record {
        offset: *offset,
        number: i as i64,
        cls: cls.to_string(),
        new_class: false,
    })
    .collect();
    bytes[34..36].copy_from_slice(&2u16.to_le_bytes());
    bytes[113..117].copy_from_slice(&12u32.to_le_bytes());
    bytes[122..128].copy_from_slice(&[0, 0, 255, 255, 255, 255]);
    bytes[132..136].copy_from_slice(&7u32.to_le_bytes());
    bytes[136..140].copy_from_slice(&7u32.to_le_bytes());
    assert_eq!(
        endrefs::read_end_reference(&bytes, &records, 0, 260, &HashMap::new()).1,
        Some((12, 7))
    );
    bytes[136] = 8;
    assert_eq!(
        endrefs::read_end_reference(&bytes, &records, 0, 260, &HashMap::new()).1,
        None
    );
}

#[test]
fn up_to_next_projects_parallel_faces_in_both_directions() {
    let profile = sketch("profile", 20, XY, [0., 0., 0.01]);
    let mut cut = Feature::new("cut", "cut", 0, "test");
    cut.profile = Some("profile".into());
    cut.end_type = Some(2);
    let faces = vec![
        serde_json::json!({"plane_normal":[0,0,1],"point":[1,2,30]}),
        serde_json::json!({"plane_normal":[0,0,-1],"point":[0,0,-5]}),
        serde_json::json!({"plane_normal":[1,0,0],"point":[0,0,40]}),
        serde_json::json!({"plane_normal":[0,0,1],"point":[0,0,30]}),
    ];
    assert_eq!(
        endrefs::next_spans(&cut, &[profile, cut.clone()], &HashMap::new(), &faces),
        vec![("negative", 15.), ("positive", 20.)]
    );
}

#[test]
fn selected_face_uses_its_first_surface_and_checks_the_source() {
    fn record(offset: usize, cls: &str) -> Record {
        Record { offset, number: offset as i64, cls: cls.into(), new_class: false }
    }
    let mut bytes = vec![0u8; 256];
    let signature = [0x12, 0x81, 0x34, 0x82, 2, 0];
    bytes[4..10].copy_from_slice(&signature);
    bytes[112..118].copy_from_slice(&signature);
    bytes[123..127].copy_from_slice(&9u32.to_le_bytes());
    bytes[127..131].copy_from_slice(&9u32.to_le_bytes());
    bytes[192..194].copy_from_slice(&[0x27, 0x01]);
    bytes[194..198].copy_from_slice(&42u32.to_le_bytes());
    bytes[202..206].copy_from_slice(&6u32.to_le_bytes());
    bytes[206..210].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut records = vec![
        record(2, "moSingleFaceRef_w"),
        record(100, "moEndSpec_c"),
        record(114, "pre43"),
        record(184, "moFaceRef_c"),
        record(186, "moFromSktEnt3IntSurfIdRep_c"),
        record(190, "moFR_c"),
        record(214, "moEndFace3IntSurfIdRep_c"),
        record(218, "moFR_c"),
    ];
    let mut source = Feature::new("cut", "source", 0, "test");
    source.fid = 42;
    let face = endrefs::read_end_face(&bytes, &records, 0, 256, &[source.clone()]).unwrap();
    assert!(face.side && face.fid == 42 && face.v == 6);
    assert!(endrefs::read_end_face(&bytes, &records, 0, 256, &[]).is_none());
    assert!(endrefs::read_end_face(&bytes, &records, 0, 190, &[source.clone()]).is_none());
    records[4].cls = "moEndFace3IntSurfIdRep_c".into();
    assert!(endrefs::read_end_face(&bytes, &records, 0, 256, &[source.clone()]).is_none());
    bytes[202..206].copy_from_slice(&1u32.to_le_bytes());
    bytes[206..210].copy_from_slice(&0u32.to_le_bytes());
    let face = endrefs::read_end_face(&bytes, &records, 0, 256, &[source.clone()]).unwrap();
    assert!(!face.side && face.fid == 42 && face.v == 1);
    bytes[127] = 8;
    assert!(endrefs::read_end_face(&bytes, &records, 0, 256, &[source]).is_none());
}
