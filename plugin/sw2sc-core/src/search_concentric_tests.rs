use super::nested_circle_drops;
use crate::design::profile_loops_skip;
use crate::features::Sketch;

fn concentric() -> Sketch {
    let mut sk = Sketch::default();
    sk.points.insert(10, (0.012, -0.008));
    sk.points.insert(20, (0.012, -0.008));
    sk.circles = vec![(10, 0.009), (20, 0.004), (10, 0.006)];
    sk
}

#[test]
fn isolated_disks_keep_the_original_curve_ids() {
    let sk = concentric();
    let drops = nested_circle_drops(&sk);
    assert_eq!(drops, vec![vec!["c1".to_string(), "c3".to_string()], vec!["c1".to_string(), "c2".to_string()],
                           vec!["c2".to_string(), "c3".to_string()]]);
    assert_eq!(profile_loops_skip(&sk, &drops[0]), vec![vec!["c2".to_string()]]);
    assert_eq!(profile_loops_skip(&sk, &drops[1]), vec![vec!["c3".to_string()]]);
    assert_eq!(profile_loops_skip(&sk, &drops[2]), vec![vec!["c1".to_string()]]);
}

#[test]
fn ambiguous_or_mixed_geometry_does_not_add_disk_candidates() {
    let mut sk = concentric();
    sk.points.insert(20, (0.0121, -0.008));
    assert!(nested_circle_drops(&sk).is_empty());
    sk = concentric();
    sk.circles[1].1 = sk.circles[2].1;
    assert!(nested_circle_drops(&sk).is_empty());
    sk = concentric();
    sk.lines.push((10, 20));
    assert!(nested_circle_drops(&sk).is_empty());
    sk.construction.insert(0);
    assert_eq!(nested_circle_drops(&sk).len(), 3);
    sk.construction_circles.insert(0);
    assert_eq!(nested_circle_drops(&sk), vec![vec!["c3".to_string()]]);
    sk.points.shift_remove(&20);
    assert!(nested_circle_drops(&sk).is_empty());
    sk = concentric();
    sk.splines.push(vec![10, 20]);
    assert!(nested_circle_drops(&sk).is_empty());
}
