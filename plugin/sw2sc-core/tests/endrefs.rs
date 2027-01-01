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

/// An end spec that names sketch points, and its records: `points` is (sketch, point, place).
fn end_at_points(points: &[(u32, u32, [f64; 3])], one_way: u16, older: bool) -> (Vec<u8>, Vec<Record>) {
    let mut b = vec![255u8; 40];
    b[12..36].fill(0);
    b[14..16].copy_from_slice(&one_way.to_le_bytes());
    b[28] = 3;
    b[32] = if one_way == 1 { 0 } else { 3 };
    for (sketch, point, place) in points {
        b.extend(sketch.to_le_bytes());
        b.extend([77, 0, 0, 0, 0xbc, 0x8a, 5, 0, 255, 255, 255, 255, 0, 0, 0, 0]);
        b.extend(point.to_le_bytes());
        b.extend([1, 0, 0, 0, 0, 0, 0, 0]);
        b.extend(vec![255; if older { 40 } else { 52 }]);
        place.iter().for_each(|x| b.extend(x.to_le_bytes()));
        b.extend([255; 30]);
    }
    let record = |offset: usize, number: i64, cls: &str| Record { offset, number, cls: cls.into(), new_class: false };
    (b, vec![record(0, 0, "feature"), record(10, 1, "moEndSpec_c")])
}

#[test]
fn points_named_by_an_end_spec_are_read_with_their_places() {
    let read = |b: &[u8], r: &[Record], sketch: u32| endrefs::read_end_points(b, r, 0, b.len(), &[sketch].into());
    let (up, down) = ([0., 0.004, 0.01], [0., -0.004, -0.02]);
    for older in [false, true] {
        let (b, r) = end_at_points(&[(12, 7, up), (12, 9, down)], 0, older);
        assert_eq!(read(&b, &r, 12), [up, down]);
        // a handle of something that isn't one of the part's sketches
        assert!(read(&b, &r, 13).is_empty());
    }
    let (b, r) = end_at_points(&[(12, 7, up)], 1, false);
    assert_eq!(read(&b, &r, 12), [up]);
    // both directions end at a point, and only one was read
    let (b, r) = end_at_points(&[(12, 7, up)], 0, false);
    assert!(read(&b, &r, 12).is_empty());
    // no place, and a record cut short
    let (b, r) = end_at_points(&[(12, 7, [f64::NAN, 0., 0.])], 1, false);
    assert!(read(&b, &r, 12).is_empty());
    assert!(read(&b[..30], &r, 12).is_empty());
}

#[test]
fn points_on_both_sides_are_two_depths() {
    let mut boss = Feature::new("boss", "boss", 0, "test");
    boss.profile = Some("profile".into());
    boss.end_type = Some(3);
    boss.end_points = vec![[0., 0.03, -0.01], [0., 0., 0.004]];
    let mut feats = vec![sketch("profile", 20, XY, [0.; 3]), boss];
    endrefs::settle_end_points(&mut feats);
    let sides: Vec<_> = feats[1].depth_sides_mm.iter().map(|(n, s, d)| (n.as_str(), *s, (d * 1e9).round() / 1e9)).collect();
    assert!(feats[1].both_ways);
    assert_eq!(sides, [("D1", -1, 10.), ("D2", 1, 4.)]);
}

#[test]
fn one_point_gives_the_depth_and_side() {
    let mut boss = Feature::new("boss", "boss", 0, "test");
    boss.profile = Some("profile".into());
    boss.end_type = Some(3);
    boss.end_points = vec![[0.5, 0.03, -0.01]];
    let mut feats = vec![sketch("profile", 20, XY, [0., 0., 0.002]), boss];
    endrefs::settle_end_points(&mut feats);
    assert!(!feats[1].both_ways);
    let spans = endrefs::target_spans(&feats[1], &feats, &HashMap::new());
    assert!(matches!(spans[..], [("negative", d)] if (d - 12.).abs() < 1e-9));
}
