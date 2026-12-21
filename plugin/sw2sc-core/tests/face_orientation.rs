use sw2sc_core::features::planes::{face_frame_at, Got};

#[test]
fn validated_face_frame_keeps_the_opposite_sketch_orientation() {
    let origin: [f64; 3] = [0.13, -0.21, 0.34];
    let axes = [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]];
    let turned = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], axes[2]];
    let shift = axes.map(|a| -(0..3).map(|i| a[i] * origin[i]).sum::<f64>());
    let mut record = Vec::new();
    for v in origin.into_iter().chain(axes[2]) { record.extend(v.to_le_bytes()); }
    record.push(1);
    for v in axes.into_iter().flatten().chain(shift) { record.extend(v.to_le_bytes()); }
    let Some(Got::Many(candidates)) = face_frame_at(&record, 0) else { panic!("expected candidates") };
    assert_eq!(candidates, vec![(axes, origin), (turned, origin)]);
    record.truncate(record.len() - 24);
    for _ in 0..3 { record.extend(0.0_f64.to_le_bytes()); }
    let Some(Got::One(frame)) = face_frame_at(&record, 0) else { panic!("expected unvalidated frame") };
    assert_eq!(frame, (axes, origin));
}
