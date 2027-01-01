//! The rebuild search (port of `rebuild`, `_search`, `_sequential`, `_with_fillets`,
//! `_mirror_planes` and `_prefix` in `sw2sc/verify.py`).
//!
//! Python's generators become a recursive `step` that hands each complete design to a sink; the
//! sink judges it and says whether to stop.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::design::{self, design, Choices, Picks};
use crate::features::planes::{cross, dot};
use crate::features::read::ANGLE_RECORDED;
use crate::features::{same_frame, SKETCH_TRANSFORM};
use crate::features::{DraftRecord, Feature, Sketch};

use crate::features::extrudeends;
use crate::fillets::{self, Amap};
use crate::pyfmt::{g, repr, round};
use crate::verify::{fully_decoded, gap, same, same_volume_within, shape_rel, Eval, Evaluator, MAX_FILLET_CHOICES, REL, SAME, TIME_BUDGET};

pub const MAX_TRIES: usize = 120;

fn extrude_ops(f: &Feature, first: bool) -> Vec<Option<&'static str>> {
    // A conflicting name may identify the intended operation. Keep the class as a fallback.
    match (f.alt_kind.as_deref(), first) {
        (Some("boss"), false) => vec![Some("join"), None],
        (Some("cut"), false) => vec![Some("cut"), None],
        _ => vec![None],
    }
}

fn can_keep_unchanged_extrude(kind: &str, operation: Option<&str>) -> bool {
    operation == Some("join") || (operation.is_none() && kind == "boss")
}

/// Recorded frames of a profile not used by any earlier operation. Changing
/// a shared profile would invalidate the prefix already built from it.
fn profile_plane_alternatives(feats: &[Feature], f: &Feature, planes: &HashMap<String, usize>) -> Vec<usize> {
    let Some(profile) = f.profile.as_ref() else { return vec![]; };
    let Some(at) = feats.iter().position(|g| g.name == f.name) else { return vec![]; };
    if feats[..at].iter().filter(|g| g.kind != "sketch")
        .any(|g| g.profile.as_ref() == Some(profile) || g.path.as_ref() == Some(profile)) {
        return vec![];
    }
    let Some(sk) = feats.iter().find(|g| g.name == *profile && g.kind == "sketch").and_then(|g| g.sketch.as_ref()) else { return vec![]; };
    let current = planes.get(profile).copied().unwrap_or(0);
    (0..sk.planes.len()).filter(|&i| i != current).collect()
}

/// A Hole Wizard slot can lie outside the body and cut nothing. Its other ways go first: one that cuts
/// nothing may be on the wrong plane.
fn may_cut_nothing(f: &Feature, operation: Option<&str>) -> bool {
    // (and a cut through all the file records, which later features may have left nothing to take)
    f.kind == "cut" && (f.cls == "moHoleWzd_c" || f.end_type == Some(1)) && operation != Some("join")
}

fn extrude_unchanged(before: f64, after: f64, kind: &str, operation: Option<&str>) -> bool {
    // A small cut can matter in a large body. Check cuts at numerical precision.
    let tolerance = if can_keep_unchanged_extrude(kind, operation) { SAME } else { 1e-10 };
    (after - before).abs() <= tolerance * before.abs().max(1.0)
}

/// Candidate placements from distinct sketch points and their recorded flags.
fn hole_point_sets(sk: &Sketch) -> Vec<BTreeSet<u32>> {
    let distinct = |mut ids: Vec<u32>| -> BTreeSet<u32> {
        ids.sort();
        let mut uniq: Vec<((i64, i64), u32)> = Vec::new();
        for pid in ids {
            let (u, v) = sk.points[&pid];
            let key = ((round(u, 9) * 1e9).round() as i64, (round(v, 9) * 1e9).round() as i64);
            if !uniq.iter().any(|x| x.0 == key) { uniq.push((key, pid)); }
        }
        uniq.iter().map(|x| x.1).collect()
    };
    let keep = distinct(sk.points.keys().copied().collect());
    let flag = |p: &u32| sk.point_flags.get(p).copied();
    let recorded: BTreeSet<u32> = keep.iter().filter(|p| flag(p).unwrap_or(0) != 0).copied().collect();
    let away: BTreeSet<u32> = recorded.iter().filter(|p| {
        let (u, v) = sk.points[*p];
        round(u, 9) != 0.0 || round(v, 9) != 0.0
    }).copied().collect();
    // The points the record itself marks as placed by the user come before every guess.
    let mut candidates = vec![distinct(sk.placed_points.iter().copied().filter(|p| sk.points.contains_key(p)).collect())];
    // Higher flags sometimes accompany an unflagged or flagged origin. Try the
    // multiple recorded non-origin placements first and retain the other candidates.
    if away.len() >= 2 && keep.iter().any(|p| flag(p).unwrap_or(0) > 2) {
        candidates.push(away);
    }
    candidates.extend([
        keep.iter().filter(|p| flag(p) == Some(2)).copied().collect(),
        keep.iter().filter(|p| matches!(flag(p), Some(1) | Some(2))).copied().collect(),
        keep.iter().filter(|p| flag(p) == Some(1)).copied().collect(),
        keep.clone(),
        // A sketch may also contain an unflagged origin. The rebuild checks this candidate.
        recorded,
    ]);
    let mut sets = Vec::new();
    for s in candidates {
        if !s.is_empty() && !sets.contains(&s) { sets.push(s); }
    }
    sets
}

use crate::design::both_ways_spans;

/// How the search went, for the import report.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub reference: Option<Eval>,
    /// The closest candidate evaluated.
    pub closest: Option<Eval>,
    pub tries: usize,
    pub timed_out: bool,
    /// The search stopped early: a feature SolidCraft refused as not supported yet, every way it
    /// was tried (`feature: SolidCraft's message`).
    pub gave_up: Option<String>,
    /// Where the search got no further, where it found no match: the furthest feature it tried
    /// and what became of it (`feature (kind): why`).
    pub stuck: Option<String>,
    /// The feature SolidCraft refused most often as not supported yet, where the search built
    /// whole designs but none matched (`feature (kind): refused n× (message)`): a way it may
    /// have built that the part needs.
    pub refused: Option<String>,
    /// The design, as it is delivered (`Placing`), that passed the whole check against the
    /// reference: that very design needs no second check.
    pub checked: Option<Value>,
    /// The design is kept with a round that differs from the part by this volume (mm3): the user
    /// ticked the option that allows it (`verify::close_round`).
    pub close_round: Option<f64>,
    /// The design that came to `closest`, for `turn_to_faces`.
    pub closest_design: Option<Value>,
    /// The rounds and chamfers the design keeps suppressed because SolidCraft can't build them
    /// (name, SolidCraft's message): it is the part but for those (`left_out`), never a match.
    pub left_out: Vec<(String, String)>,
    /// Where nothing matched and the user asked for it (`Evaluator::keep_partial`).
    pub partial: Option<Partial>,
    /// Why the part's own solid can't be compared with any tree.
    pub not_compared: Option<String>,
}

/// The tree as far as it builds. It is not the part's shape, and is never reported as a match.
#[derive(Clone, Debug)]
pub struct Partial {
    pub design: Value,
    /// Features in the tree, suppressed (name, why).
    pub suppressed: Vec<(String, String)>,
    /// Features that couldn't be written into the tree at all (name, why).
    pub missing: Vec<(String, String)>,
    /// Rounds and chamfers that build only without one of the edges SolidWorks names.
    pub short: Vec<String>,
}

/// The share of the time the search has where a partial tree is wanted: the rest builds it.
const PARTIAL_SEARCH_SHARE: f64 = 0.65;

/// Turns a design the search made into the one that is delivered: numbered after the part's own
/// features, in its component.
pub type Placing<'a> = &'a dyn Fn(&Value, &[Feature]) -> Value;

/// How often a feature may be refused as "not supported yet", never once building, before the
/// search stops: past that, its other ways won't build either, and the part keeps its solid
/// without waiting out the whole budget.
const UNSUPPORTED_LIMIT: usize = 40;

mod timed;
use timed::*;
mod context;
use context::*;
mod turning;
use turning::*;
mod judge;
use judge::*;
mod plans;
use plans::*;
mod rebuilding;
pub use rebuilding::*;
mod placing;
use placing::*;
mod guided;
use guided::*;
mod edge_picks;
use edge_picks::*;
mod face_picks;
use face_picks::*;
mod sequential;
pub use sequential::*;
mod repeats;
use repeats::*;
mod steps;
use steps::*;

#[cfg(test)]
#[path = "search_concentric_tests.rs"]
mod concentric_tests;

#[cfg(test)]
#[path = "search_named_end_tests.rs"]
mod named_end_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn sketch_point_grid_uses_the_selected_sketch_frame_for_rectangular_pattern() {
        use super::{sketch_pattern_candidate, IndexMap};
        use crate::features::{Sketch, FRONT};
        use serde_json::json;

        let mut sk = Sketch::new("Sketch21", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "front", false);
        let turned = [[0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]];
        sk.add_plane(&(turned, [0.0; 3]), "turned", false);
        let pt = IndexMap::from([
            ("dir1_local".into(), json!([1.0, 0.0])),
            ("count1".into(), json!(2)),
            ("spacing1".into(), json!(32.0)),
            ("dir2_local".into(), json!([0.0, -1.0])),
            ("count2".into(), json!(2)),
            ("spacing2".into(), json!(31.8)),
        ]);
        let p = sketch_pattern_candidate(&pt, &sk, 1).unwrap();
        assert_eq!(p["type"], json!("rectangular"));
        assert_eq!(p["dir1"], json!([0.0, 0.0, -1.0]));
        assert_eq!(p["dir2"], json!([0.0, -1.0, 0.0]));
        assert_eq!(p["count1"], json!("2"));
        assert_eq!(p["spacing1"], json!("32.0"));
        assert_eq!(p["count2"], json!("2"));
        assert_eq!(p["spacing2"], json!("31.8"));
    }

    #[test]
    fn profile_retry_never_moves_a_previously_used_sketch() {
        use super::{profile_plane_alternatives, Feature, HashMap};
        use crate::features::{Sketch, FRONT};
        let mut sk = Sketch::new("Profile", 0);
        sk.add_plane(&(FRONT, [0.0; 3]), "record", false);
        sk.add_plane(&(FRONT, [0.0, 0.0, 0.01]), "record", false);
        let mut profile = Feature::new("sketch", "Profile", 0, "");
        profile.sketch = Some(sk);
        let mut boss = Feature::new("boss", "Base", 1, "");
        boss.profile = Some("Other".into());
        let mut cut = Feature::new("cut", "Cut", 2, "");
        cut.profile = Some("Profile".into());
        let mut fs = vec![profile, boss, cut];
        assert_eq!(profile_plane_alternatives(&fs, &fs[2], &HashMap::new()), vec![1]);
        fs[1].profile = Some("Profile".into());
        assert!(profile_plane_alternatives(&fs, &fs[2], &HashMap::new()).is_empty());
        fs[1].profile = None;
        fs[1].path = Some("Profile".into());
        assert!(profile_plane_alternatives(&fs, &fs[2], &HashMap::new()).is_empty());
    }

    #[test]
    fn body_mirror_precedes_feature_guesses() {
        use super::{mirror_targets, Feature};
        use serde_json::json;
        let built = vec![Feature::new("boss", "Base", 0, ""), Feature::new("cut", "Cut", 1, "")];
        let body = Feature::new("mirror", "Mirror", 2, "moMirrorSolid_c");
        let feature = Feature::new("mirror", "Mirror", 2, "moMirrorPattern_c");
        let body_targets = mirror_targets(&body, &built);
        let feature_targets = mirror_targets(&feature, &built);
        assert_eq!(body_targets[0], json!("body"));
        assert_eq!(feature_targets[0], json!(["Cut"]));
        assert!(body_targets.contains(&json!(["Cut"])));
        assert!(feature_targets.contains(&json!("body")));
    }

    use super::{on_edges, Product};

    #[test]
    fn from_offset_pairs_keep_recorded_direction_ahead_of_edge_score() {
        use super::from_pair_rank;
        let expected = Some("positive");
        let mut ways = [("negative", 875_i64), ("positive", 1183_i64)];
        ways.sort_by_key(|(direction, edges)| from_pair_rank(expected, direction, *edges));
        assert_eq!(ways[0].0, "positive");
        assert_eq!(from_pair_rank(None, "negative", 875), (false, 875));
    }

    /// The whole product at once, in itertools.product's order (what `Product` replaced).
    fn product(sizes: &[usize]) -> Vec<Vec<usize>> {
        let mut out = vec![vec![]];
        for &n in sizes {
            out = out.iter().flat_map(|p: &Vec<usize>| (0..n).map(move |i| [p.clone(), vec![i]].concat())).collect();
        }
        out
    }

    #[test]
    fn how_much_of_an_edge_the_part_has() {
        let part = [([0.0; 3], [10.0, 0.0, 0.0], [5.0, 0.0, 0.0]), ([20.0, 0.0, 0.0], [40.0, 0.0, 0.0], [30.0, 10.0, 0.0])];
        // a straight edge over all of one and on past it, one beside it
        assert!((on_edges(&([-4.0, 0.0, 0.0], [16.0, 0.0, 0.0], [6.0, 0.0, 0.0]), 20.0, &part) - 10.0).abs() < 1e-9);
        assert_eq!(on_edges(&([0.0, 1.0, 0.0], [10.0, 1.0, 0.0], [5.0, 1.0, 0.0]), 10.0, &part), 0.0);
        // an arc where it has the same middle, its chord not
        assert_eq!(on_edges(&([20.0, 0.0, 0.0], [40.0, 0.0, 0.0], [30.0, 10.0, 0.0]), 31.4, &part), 31.4);
        assert_eq!(on_edges(&([20.0, 0.0, 0.0], [40.0, 0.0, 0.0], [30.0, 0.0, 0.0]), 20.0, &part), 0.0);
    }

    #[test]
    fn passing_over_keeps_the_order_of_the_rest() {
        let sizes = vec![2, 3, 2, 2];
        let dead = |pc: &[usize]| pc[1] == 1 || pc[..2] == [0, 0];
        let mut p = Product::new(sizes.clone());
        let mut got = Vec::new();
        while let Some(pc) = p.next() {
            if dead(&pc) { p.skip_past(Some(1)); } else { got.push(pc); }
        }
        assert_eq!(got, product(&sizes).into_iter().filter(|pc| !dead(pc)).collect::<Vec<_>>());
    }

    #[test]
    fn product_one_at_a_time_matches_the_whole_product() {
        for sizes in [vec![], vec![3], vec![2, 3, 1], vec![4, 0, 2], vec![2, 2, 2, 3]] {
            assert_eq!(Product::new(sizes.clone()).collect::<Vec<_>>(), product(&sizes));
        }
        // far more combinations than could be held: only the first few are made
        assert_eq!(Product::new(vec![8; 20]).take(3).collect::<Vec<_>>().len(), 3);
    }
}

#[cfg(test)]
mod kept_plane_order_tests {
    use super::*;

    #[test]
    fn stored_transform_is_preferred_only_when_existing_frames_miss_the_box() {
        let mut sk = Sketch::default();
        sk.points.insert(1, (0.0, 0.030));
        sk.circles.push((1, 0.006));
        let face = ([[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]], [-0.006, 0.0, 0.0]);
        let kept = ([[0.0, -1.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]], [-0.006, 0.0, 0.0]);
        sk.planes.push((face, "face".into()));
        sk.kept_plane = Some(kept);
        let lo = [-9.0, -14.0, -30.0];
        let hi = [9.0, 14.0, 12.0];
        assert!(kept_plane_worth_trying(&sk, lo, hi));
        sk.planes.push((kept, "already fits".into()));
        assert!(!kept_plane_worth_trying(&sk, lo, hi));
        sk.planes.pop();
        sk.kept_plane = Some(face);
        assert!(!kept_plane_worth_trying(&sk, lo, hi));
        sk.kept_plane = None;
        assert!(!kept_plane_worth_trying(&sk, lo, hi));
    }
}

#[cfg(test)]
mod curve_pattern_path_tests {
    use super::curve_pattern_paths;

    #[test]
    fn construction_lines_come_first_with_their_copies_spread_from_end_to_end() {
        let mut sk = crate::features::Sketch::default();
        sk.points = [(1, (0.0, 0.0)), (2, (0.001, 0.0)), (3, (0.0, 0.002)), (4, (0.007, 0.002)), (5, (0.0, 0.015))].into_iter().collect();
        sk.lines = vec![(1, 2), (3, 4), (3, 5)];
        sk.construction = [1, 2].into_iter().collect();
        let paths = curve_pattern_paths(&sk, 3.0, 10.0);
        assert_eq!(paths.iter().map(|p| p.0[0].as_str()).collect::<Vec<_>>(), ["l3", "l2", "l1"]);
        assert!((paths[0].1 - 6.5).abs() < 1e-9 && (paths[1].1 - 3.5).abs() < 1e-9);
        assert_eq!(paths[2].1, 10.0);
    }
}
