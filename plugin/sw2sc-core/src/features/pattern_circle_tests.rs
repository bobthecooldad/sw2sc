use super::*;

fn pattern() -> (Sketch, IndexMap<(String, u16), Vec<u32>>, (f64, f64), f64) {
    let mut sk = Sketch::new("Sketch", 0);
    let centres = [(0.05, 0.02), (0.08, 0.04), (0.02, 0.08)];
    let offset = (0.002_f64, 0.001_f64);
    let radius = offset.0.hypot(offset.1);
    let motion = |p: (f64, f64)| (0.2 - p.1, 0.3 + p.0);
    let mut curves = IndexMap::new();
    for i in 0..6 {
        let base = centres[i % 3];
        let marker = (base.0 + offset.0, base.1 + offset.1);
        let (centre, marker) = if i < 3 { (base, marker) } else { (motion(base), motion(marker)) };
        let (c, m) = (2*i as u32 + 1, 2*i as u32 + 2);
        sk.points.insert(c, centre);
        sk.points.insert(m, marker);
        sk.circles.push((c, radius));
        sk.curve_of.insert(("arc".into(), i as u16), format!("c{}", i + 1));
        curves.insert((ARC.into(), i as u16), vec![m]);
    }
    sk.points.insert(9, (0.0, 0.0));
    sk.circles[4] = (9, hypot(sk.points[&9], sk.points[&10]));
    for i in 0..3 {
        sk.relations.push(Relation { kind: 57, groups: vec![vec![
            Handle { cls: "arc".into(), id: i }, Handle { cls: "arc".into(), id: i + 3 },
        ]] });
    }
    (sk, curves, motion(centres[1]), radius)
}

#[test]
fn recovers_only_with_two_independent_pattern_witnesses() {
    let (mut sk, curves, centre, radius) = pattern();
    recover_pattern_circles(&mut sk, &curves);
    let (id, r) = sk.circles[4];
    assert!(hypot(sk.points[&id], centre) < 1e-9);
    assert!((r - radius).abs() < 1e-9);
    assert_eq!(sk.points[&9], (0.0, 0.0));

    let (mut sk, curves, _, _) = pattern();
    sk.relations.pop();
    let old = sk.circles.clone();
    recover_pattern_circles(&mut sk, &curves);
    assert_eq!(sk.circles, old);
}

#[test]
fn inconsistent_circumference_evidence_is_preserved() {
    let (mut sk, curves, _, _) = pattern();
    sk.points.get_mut(&12).unwrap().0 += 0.0005;
    sk.circles[5].1 = hypot(sk.points[&11], sk.points[&12]);
    let old = sk.circles.clone();
    recover_pattern_circles(&mut sk, &curves);
    assert_eq!(sk.circles, old);
}
