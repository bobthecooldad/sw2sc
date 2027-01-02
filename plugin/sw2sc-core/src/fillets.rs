//! A fillet's edges in the rebuilt SolidCraft design (port of `sw2sc/fillets.py`).
//!
//! SolidWorks names a fillet's edges by the faces meeting there: a face swept by a sketch entity
//! of a feature, or a feature's end face (0 start, 1 end). SolidCraft names an edge the same way
//! (`F5:side:l3|F5:top`, `model.edges`). Which of our sketch curves an entity number is, and which
//! end face is SolidCraft's start or top, are solved for: an assignment is kept when every edge
//! SolidWorks names is an edge of the rebuilt body.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::features::{Edge, FaceRef, Feature};
use crate::verify::Evaluator;

pub const MAX_SOLUTIONS: usize = 40;
pub const BUDGET: usize = 200_000;
/// How many steps of the edge search go by before it asks the clock again.
const STEPS_PER_LOOK: usize = 32;

/// A SolidCraft face: (side | end | blend, design feature id, curve / start|top|bottom|end / edge).
pub type ScFace = (&'static str, i64, String);
pub type ScPair = (ScFace, ScFace);
/// An edge of the body: its two faces, its mid point, its name.
pub type ScEdge = (ScPair, Value, String);
/// SolidWorks face -> SolidCraft face.
pub type Amap = HashMap<FaceRef, ScFace>;

mod edge_names;
pub use edge_names::*;
mod body;
pub use body::*;
mod solve;
pub use solve::*;
mod candidates;
pub use candidates::*;
mod rounding;
pub use rounding::*;
mod rank;
use rank::*;
mod gather;
use gather::*;

#[cfg(test)]
mod tests {
    #[test]
    fn edges_a_later_round_names_were_not_rounded() {
        use super::{Edge, FaceRef, Feature};
        let face = |v| FaceRef { side: true, fid: 1, v };
        let edges: Vec<Edge> = vec![(face(1), face(2)), (face(3), face(4))];
        let round = |fid, edges: &[Edge]| {
            let mut f = Feature::new("fillet", "F", 0, "");
            f.fid = fid;
            f.edges = edges.to_vec();
            f.edge_ends = edges.to_vec();
            f
        };
        let feats = [round(5, &edges), round(6, &edges[1..])];
        assert_eq!(super::not_named_later(&feats[0], &feats).expect("fewer").edges, edges[..1]);
        assert!(super::not_named_later(&feats[1], &feats).is_none());
    }

    #[test]
    fn thin_walls_are_sides() {
        let (a, b) = super::faces("F12:wall:l6:left|F12:start").expect("two faces");
        assert_eq!(a, ("side", 12, "wall:l6:left".to_string()));
        assert_eq!(b, ("end", 12, "start".to_string()));
    }

    #[test]
    fn picks_by_names_two_bodies_share_say_their_body() {
        let record = |body, name, x| serde_json::json!({"body": body, "name": name, "mid": [x, 0, 0]});
        let records = [record("A", "a|b", 1), record("B", "a|b", 1), record("B", "a|c", 2)];
        let pick = |name: &str, x| (serde_json::json!([x, 0, 0]), name.to_string());
        let (body, mids) = super::body_of(&[pick("a|b", 1), pick("a|c", 2)], &records).expect("one body");
        assert_eq!((body.as_str(), mids), ("B", vec![serde_json::json!([1, 0, 0]), serde_json::json!([2, 0, 0])]));
        assert!(super::body_of(&[pick("a|c", 2)], &records).is_none());
        let mut d = serde_json::json!({"features": [{"edge_names": ["a|b\u{a7}B"]}]});
        super::name_bodies(&mut d);
        assert_eq!(d["features"][0], serde_json::json!({"edge_names": ["a|b"], "body": "B"}));
    }

    #[test]
    fn a_round_on_a_shells_faces_is_offered_each_inside_loop_of_as_many_edges() {
        let mut shell = crate::features::Feature::new("shell", "Shell1", 0, "");
        shell.fid = 48;
        let face = super::FaceRef { side: true, fid: 48, v: 7 };
        let mut fillet = crate::features::Feature::new("fillet", "Fillet1", 0, "");
        fillet.edges = vec![(face, face); 3];
        // a three sided tub: the floor's three edges, and each wall's two beside its neighbours
        let edge = |a: &str, b: &str| ((("side", 3, format!("inner({a})")), ("side", 3, format!("inner({b})"))), serde_json::json!([0, 0, 0]), format!("{a}|{b}"));
        let every: Vec<_> = [("w1", "floor"), ("w2", "floor"), ("w3", "floor"), ("w1", "w2"), ("w2", "w3")].iter().map(|(a, b)| edge(a, b)).collect();
        let out = super::shell_loops(&fillet, &[shell, fillet.clone()], &every);
        assert_eq!(out.len(), 2); // the floor, and the middle wall's loop
        assert!(out.iter().any(|s| s.0.iter().all(|x| x.1.ends_with("|floor"))));
        assert!(super::shell_loops(&fillet, &[fillet.clone()], &every).is_empty());
    }

    #[test]
    fn a_full_rounds_radius_is_half_the_distance_between_its_edges() {
        let line = |name: &str, y: f64| json!({"name": name, "start": [0.0, y, 20.0], "end": [40.0, y, 20.0], "mid": [20.0, y, 20.0], "length": 40.0});
        let circle = |r: f64, z: f64| json!({"name": "A|B", "start": [r, 0.0, z], "end": [r, 0.0, z], "mid": [-r, 0.0, z], "length": 2.0 * std::f64::consts::PI * r});
        let left = json!({"name": "L", "plane_normal": [0.0, -1.0, 0.0]});
        let flat = [left.clone(), json!({"name": "R", "plane_normal": [0.0, 1.0, 0.0]})];
        let slanted = [left.clone(), json!({"name": "R", "plane_normal": [0.0, 0.8, 0.6]})];
        let (a, b) = (line("L|T", 0.0), line("R|T", 10.0));
        assert_eq!(round_between(&a, &b, &flat), Some(5.0));
        assert_eq!(round_between(&a, &b, &slanted), None);
        assert_eq!(round_between(&a, &b, &[left]), None); // a curved side
        let mut askew = b.clone();
        askew["end"][1] = json!(11.0);
        assert_eq!(round_between(&a, &askew, &flat), None);
        assert_eq!(round_between(&circle(20.0, 0.0), &circle(20.0, 6.0), &[]), Some(3.0)); // a disc's rim
        assert_eq!(round_between(&circle(20.0, 6.0), &circle(12.0, 6.0), &[]), Some(4.0)); // a tube's end
        assert_eq!(round_between(&circle(20.0, 0.0), &circle(12.0, 6.0), &[]), None);
    }

    #[test]
    fn a_start_that_found_nothing_stands_for_those_that_differ_elsewhere() {
        use super::{Amap, FaceRef, ScEdge, ScFace, Solution};
        let side = |fid, v| FaceRef { side: true, fid, v };
        let face = |c: &str| -> ScFace { ("side", 2, c.to_string()) };
        let corners: Vec<ScEdge> = [("l1", "l2"), ("l2", "l3"), ("l3", "l4"), ("l4", "l1")].iter()
            .map(|(a, b)| ((face(a), face(b)), json!([0, 0, 0]), format!("F2:side:{a}|F2:side:{b}"))).collect();
        let curves = [(2, ["l1", "l2", "l3", "l4"].map(String::from).to_vec())].into();
        let solve = |known: &[&Amap]| -> Vec<Solution> {
            let known: Vec<Amap> = known.iter().map(|k| (*k).clone()).collect();
            super::solve(&[(side(50, 7), side(50, 8))], &corners, &[(50, vec![2])].into(), &curves, Some(&known), &Default::default(), &[], &[])
        };
        let with = |binds: &[(FaceRef, ScFace)]| -> Amap { binds.iter().cloned().collect() };
        let elsewhere = (side(60, 1), ("side", 9, "l1".to_string()));
        let apart = with(&[(side(50, 7), face("l1")), (side(50, 8), face("l3"))]); // two faces that don't meet
        let apart_too = with(&[(side(50, 7), face("l1")), (side(50, 8), face("l3")), elsewhere.clone()]);
        assert!(solve(&[&apart, &apart_too]).is_empty());
        // one that differs in a face the edge asks for is searched, and keeps all it had bound
        let good = with(&[(side(50, 7), face("l1")), (side(50, 8), face("l2")), elsewhere]);
        assert_eq!(solve(&[&apart, &apart_too, &good]), solve(&[&good]));
        assert_eq!(solve(&[&good])[0].1, [good.clone()]);
        // so is one where only another entity on one of the edge's faces differs
        let held = with(&[(side(50, 7), face("l1")), (side(50, 9), face("l2")), (side(50, 10), face("l4"))]);
        let free = with(&[(side(50, 7), face("l1")), (side(50, 9), face("l2"))]);
        assert!(solve(&[&held]).is_empty());
        assert_eq!(solve(&[&held, &free]), solve(&[&free]));
        assert!(!solve(&[&free]).is_empty());
    }

    /// A round can name the faces a mirror or pattern copied, each a side of that mirror or pattern.
    #[test]
    fn a_round_on_copied_faces_is_offered_their_edges() {
        use super::FaceRef;
        let pair = |n: &str| super::faces(n).unwrap();
        assert_eq!(pair("F4:start|F8:side:l4#[F2:top]@F9.1#[F4:top]"), (("end", 4, "start".into()), ("side", 9, "F8:side:l4#[F2:top]@1".into())));
        assert_eq!(pair("F8:start@F9.2|F31:point:p1:bore:side:1@F8.1@F9.2~2").1, ("side", 9, "F31:point:p1:bore:side:1@F8.1@2".into()));
        // (a face beside a copied one is its own)
        assert_eq!(pair("F4:start#[F13:side:c2@F15.1]|F4:side:l1").0, ("end", 4, "start".into()));
        let feat = |kind: &str, name: &str, fid| { let mut f = crate::features::Feature::new(kind, name, 0, ""); f.fid = fid; f };
        let mut round = feat("fillet", "Fillet1", 70);
        // (one number for every face copied)
        let (cap, copy, own) = (FaceRef { side: false, fid: 40, v: 1 }, FaceRef { side: true, fid: 50, v: 33333 }, FaceRef { side: true, fid: 45, v: 1 });
        round.edges = vec![(copy, copy), (own, copy), (cap, copy)];
        round.edge_ends = vec![(cap, cap), (cap, cap), (copy, copy)];
        let edge = |name: &str| json!({"name": name, "mid": [0, 0, 0], "start": [0, 0, 0], "end": [0, 0, 1]});
        let mut body = Edges(vec![edge("F4:top|F4:side:l1"), edge("F4:top|F8:side:l1@F9.1"), edge("F4:top|F8:side:l2@F9.1"), edge("F8:side:l1@F9.1|F8:side:l2@F9.1"), edge("F8:side:l1@F9.1|F8:side:l3@F9.1")]);
        let prefix = json!({"features": [{"id": 4, "name": "Boss", "type": "extrude"}, {"id": 8, "name": "Cut", "type": "extrude"}, {"id": 9, "name": "Mirror", "type": "mirror", "features": [8]}]});
        let found = super::candidates(&prefix, &round, &[feat("boss", "Boss", 40), feat("cut", "Cut", 45), feat("mirror", "Mirror", 50)], &mut body, None, &[]);
        let names: BTreeSet<BTreeSet<&str>> = found.iter().map(|s| s.0.iter().map(|e| e.1.as_str()).collect()).collect();
        let with = |rim| BTreeSet::from([rim, "F8:side:l1@F9.1|F8:side:l2@F9.1", "F8:side:l1@F9.1|F8:side:l3@F9.1"]);
        assert_eq!(names, BTreeSet::from([with("F4:top|F8:side:l1@F9.1"), with("F4:top|F8:side:l2@F9.1")]));
    }

    #[test]
    fn a_circles_rim_in_pieces_is_picked_whole() {
        let edge = |n: &str| (json!([0.0, 0.0, 0.0]), n.to_string());
        let all: Vec<_> = ["F2:side:c5|F2:start~1", "F2:side:c5|F2:start~2", "F2:side:l1|F2:start~1", "F2:side:l1|F2:start~2", "F2:side:c6|F2:start~1"]
            .iter().map(|n| edge(n)).collect();
        let got: Vec<String> = super::with_pieces(&[all[1].clone(), all[2].clone()], &all).into_iter().map(|e| e.1).collect();
        // the circle's other half; not a line's other piece, nor another circle's
        assert_eq!(got, ["F2:side:c5|F2:start~2", "F2:side:l1|F2:start~1", "F2:side:c5|F2:start~1"]);
    }

    /// SolidWorks has a rim in two pieces between the same faces where SolidCraft has it whole.
    #[test]
    fn an_edge_in_two_pieces_can_be_one_whole_edge() {
        use super::{FaceRef, ScEdge};
        let (cap, side) = (FaceRef { side: false, fid: 50, v: 1 }, FaceRef { side: true, fid: 50, v: 3 });
        let rim = |n: u8| -> ScEdge { ((("end", 2, "top".into()), ("side", 2, "l1".into())), json!([n, 0, 0]), format!("F2:side:l1|F2:top~{n}")) };
        let curves = [(2, vec!["l1".to_string()])].into();
        let solve = |body: &[ScEdge]| -> Vec<String> {
            let found = super::solve(&[(cap, side), (side, cap)], body, &[(50, vec![2])].into(), &curves, None, &Default::default(), &[], &[]);
            found[0].0.iter().map(|e| e.1.clone()).collect()
        };
        assert_eq!(solve(&[rim(1)]), ["F2:side:l1|F2:top~1", "F2:side:l1|F2:top~1"]);
        assert_eq!(solve(&[rim(1), rim(2)]), ["F2:side:l1|F2:top~1", "F2:side:l1|F2:top~2"]); // both where there are two
    }

    /// What earlier rounds took the faces for, and what the sketch draws smooth, are given up where
    /// they leave no edge for this one.
    #[test]
    fn a_round_is_searched_again_without_the_earlier_faces() {
        use super::{Amap, FaceRef};
        let feat = |kind: &str, name: &str, fid| { let mut f = crate::features::Feature::new(kind, name, 0, ""); f.fid = fid; f };
        let side = |v| FaceRef { side: true, fid: 40, v };
        let mut round = feat("fillet", "Fillet1", 70);
        round.edges = vec![(side(0), side(1))];
        let names = ["F4:side:l1|F4:side:l2", "F4:side:l2|F4:side:l3"];
        // points along one line are smooth where the lines meet
        let found = |points: [[f64; 2]; 4], known: Option<&[Amap]>| -> BTreeSet<String> {
            let mut body = Edges(names.iter().map(|n| json!({"name": n, "mid": [0, 0, 0], "start": [0, 0, 0], "end": [0, 0, 1]})).collect());
            let prefix = json!({"features": [{"id": 3, "type": "sketch", "name": "S", "sketch": {"points": points.map(|p| json!({"pos": p})),
                "curves": [{"id": "l1", "type": "line", "a": 0, "b": 1}, {"id": "l2", "type": "line", "a": 1, "b": 2}, {"id": "l3", "type": "line", "a": 2, "b": 3}]}},
                {"id": 4, "name": "Boss", "type": "extrude", "sketch": 3}]});
            super::candidates(&prefix, &round, &[feat("boss", "Boss", 40)], &mut body, known, &[]).into_iter().flat_map(|s| s.0).map(|e| e.1).collect()
        };
        let (bent, straight) = ([[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [2.0, 1.0]], [[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [3.0, 0.0]]);
        let wrong: Amap = [(side(0), ("side", 4, "l1".to_string())), (side(1), ("side", 4, "l3".to_string()))].into();
        assert_eq!(found(bent, None), BTreeSet::from([names[1].to_string()]));
        assert_eq!(found(bent, Some(&[wrong])), BTreeSet::from([names[1].to_string()]));
        assert_eq!(found(straight, None), names.map(String::from).into());
    }

    /// A plate's outline, its slots and its holes, all rounded at once: the holes are found among the
    /// closed curves and the slots among the outlines of four, not tried on the plate's outline first.
    #[test]
    fn a_plates_holes_and_slots_are_matched_with_their_like() {
        use super::{Edge, FaceRef, ScEdge, ScFace};
        let (cap, side) = (|v| FaceRef { side: false, fid: 50, v }, |v| FaceRef { side: true, fid: 50, v });
        let loops: [&[u32]; 6] = [&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], &[11, 12, 13, 14], &[15, 16, 17, 18], &[19], &[20], &[21]];
        let (mut asked, mut ends, mut body): (Vec<Edge>, Vec<Edge>, Vec<ScEdge>) = (vec![], vec![], vec![]);
        for (v, name) in [(0, "top"), (1, "bottom")] {
            // (the holes come first in SolidWorks' list, and last in the body's)
            for l in loops.iter().rev() {
                for (i, s) in l.iter().enumerate() {
                    asked.push((cap(v), side(*s)));
                    ends.push((side(l[(i + l.len() - 1) % l.len()]), side(l[(i + 1) % l.len()])));
                }
            }
            let end: ScFace = ("end", 2, name.to_string());
            for s in 1..22 { body.push(((end.clone(), ("side", 2, format!("l{s}"))), json!([0, 0, 0]), format!("F2:{name}|F2:side:l{s}"))); }
        }
        let mut all = body.clone();
        for l in loops.iter().filter(|l| l.len() > 1) {
            for (i, s) in l.iter().enumerate() {
                let n = l[(i + 1) % l.len()];
                all.push(((("side", 2, format!("l{s}")), ("side", 2, format!("l{n}"))), json!([0, 0, 0]), format!("F2:side:l{s}|F2:side:l{n}")));
            }
        }
        let curves = [(2, (1..22).map(|k| format!("l{k}")).collect())].into();
        // (the clock is asked every so many steps: this one gives it no more than a few looks)
        let n = std::cell::Cell::new(0);
        let late = || { n.set(n.get() + 1); n.get() > 40 };
        let found = super::solve_skipping(&asked, &body, &[(50, vec![2])].into(), &curves, None, &Default::default(), &ends, &all, 0, false, &late);
        assert_eq!(found.first().map(|s| s.0.len()), Some(42));
    }

    /// A search over many edges stops as soon as the clock says the time is up.
    #[test]
    fn the_edge_search_stops_when_the_time_is_up() {
        use super::{FaceRef, ScEdge, ScFace};
        let face = |k: usize| -> ScFace { ("side", 2, format!("l{k}")) };
        // nine faces that all meet, and twelve entities that need a face each
        let edges: Vec<ScEdge> = (1..10).flat_map(|a| (a + 1..10).map(move |b| (a, b)))
            .map(|(a, b)| ((face(a), face(b)), json!([0, 0, 0]), format!("F2:side:l{a}|F2:side:l{b}"))).collect();
        let curves = [(2, (1..10).map(|k| format!("l{k}")).collect())].into();
        let side = |v| FaceRef { side: true, fid: 50, v };
        let asked: Vec<_> = (0..12).map(|v| (side(v), side(v + 1))).collect();
        let looks = |after: usize| {
            let n = std::cell::Cell::new(0);
            let late = || { n.set(n.get() + 1); n.get() > after };
            let found = super::solve_skipping(&asked, &edges, &[(50, vec![2])].into(), &curves, None, &Default::default(), &[], &[], 0, false, &late);
            assert!(found.is_empty());
            n.get()
        };
        assert_eq!(looks(0), 1);
        assert_eq!(looks(5), 6); // it doesn't go on after the clock said so
        // nor start where more edges can be none of the body's than may be left out
        let with_one_unbuilt = [&asked[..1], &[(FaceRef { side: true, fid: 99, v: 1 }, side(0))]].concat();
        let looked = |max_skip: usize| {
            let n = std::cell::Cell::new(0);
            let late = || { n.set(n.get() + 1); false };
            let found = super::solve_skipping(&with_one_unbuilt, &edges, &[(50, vec![2])].into(), &curves, None, &Default::default(), &[], &[], max_skip, false, &late);
            (n.get(), found.is_empty())
        };
        assert_eq!(looked(0), (1, true));
        assert!(!looked(1).1);
        // the evaluator's clock is the one it asks
        struct Late;
        impl crate::verify::Evaluator for Late {
            fn evaluate(&mut self, _: &serde_json::Value) -> Option<crate::verify::Eval> { None }
            fn edges(&mut self, _: &serde_json::Value) -> Option<serde_json::Value> {
                Some(json!([{"name": "F1:face:0|F1:face:1", "mid": [0, 0, 0], "start": [0, 0, 0], "end": [0, 1, 0]}]))
            }
            fn faces(&mut self, _: &serde_json::Value) -> Option<serde_json::Value> { None }
            fn difference_volume(&mut self, _: &serde_json::Value, _: &serde_json::Value) -> Option<f64> { None }
            fn now(&self) -> f64 { 0.0 }
            fn out_of_time(&self) -> bool { true }
        }
        let mut body = crate::features::Feature::new("import", "Body", 0, "");
        body.fid = 24;
        let mut chamfer = crate::features::Feature::new("chamfer", "Chamfer", 0, "");
        chamfer.edges = vec![(FaceRef { side: true, fid: 24, v: 1 }, FaceRef { side: true, fid: 24, v: 0 })];
        let prefix = json!({"features": [{"id": 1, "name": "Body", "type": "import"}]});
        assert!(super::candidates(&prefix, &chamfer, &[body], &mut Late, None, &[]).is_empty());
    }

    struct Edges(Vec<serde_json::Value>);
    impl crate::verify::Evaluator for Edges {
        fn evaluate(&mut self, _: &serde_json::Value) -> Option<crate::verify::Eval> { None }
        fn edges(&mut self, _: &serde_json::Value) -> Option<serde_json::Value> { Some(json!(self.0)) }
        fn faces(&mut self, _: &serde_json::Value) -> Option<serde_json::Value> { None }
        fn difference_volume(&mut self, _: &serde_json::Value, _: &serde_json::Value) -> Option<f64> { None }
        fn now(&self) -> f64 { 0.0 }
    }

    /// Seven like holes: their rims on the wrong end alone are more answers than are kept.
    #[test]
    fn the_search_starts_from_edges_the_part_no_longer_has() {
        use crate::features::{FaceRef, Feature};
        let mut ev = Edges([("start", 0.0), ("top", 5.0)].iter().flat_map(|(end, z)| (1..8).map(move |k|
            json!({"name": format!("F2:side:c{k}|F2:{end}"), "mid": [10.0 * k as f64 + 1.0, 0.0, z]}))).collect());
        let curves: Vec<_> = (1..8).map(|k| json!({"id": format!("c{k}"), "type": "circle", "center": 0})).collect();
        let prefix = json!({"features": [{"id": 1, "name": "Sketch", "type": "sketch", "sketch": {"points": [], "curves": curves}},
            {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new_body"}]});
        let mut boss = Feature::new("boss", "Boss", 0, "");
        boss.fid = 40;
        let mut round = Feature::new("fillet", "Round", 0, "");
        round.edges = (1..4).map(|v| (FaceRef { side: true, fid: 40, v }, FaceRef { side: false, fid: 40, v: 1 })).collect();
        let part: Vec<PartEdge> = (1..8).map(|k| 10.0 * k as f64).map(|x| ([x, 1.0, 0.0], [x, 1.0, 0.0], [x, -1.0, 0.0])).collect();
        let mut on = |part: &[PartEdge], end: &str| {
            let found = super::candidates(&prefix, &round, &[boss.clone()], &mut ev, None, part);
            found[0].0.len() == 3 && found[0].0.iter().all(|e| e.1.ends_with(end))
        };
        assert!(on(&[], ":start") && on(&part, ":top"));
    }

    /// The four corners of a square are alike; the numbers of the lines' records say which one.
    #[test]
    fn a_side_face_is_the_curve_with_its_number() {
        use crate::features::{FaceRef, Feature, Sketch};
        let mut ev = Edges((1..5).map(|k| json!({"name": format!("F2:side:l{k}|F2:side:l{}", k % 4 + 1), "mid": [k as f64, 0.0, 5.0]})).collect());
        let curves: Vec<_> = (1..5).map(|k| json!({"id": format!("l{k}"), "type": "line", "a": k - 1, "b": k % 4})).collect();
        let points: Vec<_> = [[0, 0], [9, 0], [9, 9], [0, 9]].iter().map(|p| json!({"id": "p", "pos": p})).collect();
        let prefix = json!({"features": [{"id": 1, "name": "Sketch", "type": "sketch", "sketch": {"points": points, "curves": curves}},
            {"id": 2, "name": "Boss", "type": "extrude", "sketch": 1, "operation": "new_body"}]});
        let mut boss = Feature::new("boss", "Boss", 0, "");
        (boss.fid, boss.profile) = (40, Some("Sketch".into()));
        let mut round = Feature::new("fillet", "Round", 0, "");
        round.edges = vec![(FaceRef { side: true, fid: 40, v: 17 }, FaceRef { side: true, fid: 40, v: 4 })];
        let mut corners = |numbered: &[(u32, &str)]| -> Vec<String> {
            let mut sketch = Feature::new("sketch", "Sketch", 0, "");
            let mut sk = Sketch::new("Sketch", 0);
            sk.numbered = numbered.iter().map(|(n, c)| (*n, c.to_string())).collect();
            sketch.sketch = Some(sk);
            super::candidates(&prefix, &round, &[sketch, boss.clone()], &mut ev, None, &[]).into_iter().map(|s| s.0[0].1.clone()).collect()
        };
        assert_eq!(corners(&[]).len(), 4);
        assert_eq!(corners(&[(17, "l3"), (4, "l2")]), ["F2:side:l2|F2:side:l3"]);
        assert_eq!(corners(&[(17, "l3"), (4, "l1")]).len(), 4); // (they do not meet: every corner again)
    }

    /// A round or chamfer can name two faces of an imported body, which come from no sketch curve.
    /// Two numbered faces of a built body are still a seam.
    #[test]
    fn an_edge_between_two_imported_faces_is_offered() {
        use crate::features::{FaceRef, Feature};
        let side = |fid, v| FaceRef { side: true, fid, v };
        let feature = |kind: &str, name: &str, fid| { let mut f = Feature::new(kind, name, 0, ""); f.fid = fid; f };
        let feats = [feature("import", "Body", 24), feature("cut", "Cut", 31)];
        let imported = (side(24, 1), side(24, 0));
        let cut = (FaceRef { side: false, fid: 31, v: 1 }, side(31, 2));
        let names = ["F1:face:0|F1:face:1", "F1:face:1|F1:face:2~1", "F1:face:2|F1:face:2", "F3:side:c1|F3:top"];
        let offered = |kind: &str, edges: Vec<(FaceRef, FaceRef)>| -> Vec<Vec<String>> {
            let prefix = json!({"features": [{"id": 1, "name": "Body", "type": kind},
                {"id": 2, "name": "Sketch", "type": "sketch", "sketch": {"points": [], "curves": [{"id": "c1", "type": "circle", "center": 0}]}},
                {"id": 3, "name": "Cut", "type": "extrude", "sketch": 2}]});
            let mut chamfer = feature("chamfer", "Chamfer", 34);
            chamfer.edges = edges;
            let mut ev = Edges(names.iter().enumerate().map(|(k, n)| json!({"name": n, "mid": [k, 0, 0], "start": [k, 0, 0], "end": [k, 1, 0]})).collect());
            super::candidates(&prefix, &chamfer, &feats, &mut ev, None, &[]).iter().map(|s| s.0.iter().map(|e| e.1.clone()).collect()).collect()
        };
        assert_eq!(offered("import", vec![cut, imported]), [["F3:side:c1|F3:top", "F1:face:0|F1:face:1"], ["F3:side:c1|F3:top", "F1:face:1|F1:face:2~1"]]);
        assert!(offered("sheet_plate", vec![imported]).is_empty());
        assert!(offered("extrude", vec![imported]).is_empty());
    }

    #[test]
    fn split_edges_and_cut_up_rounds_keep_their_faces() {
        use super::faces_in;
        let design = json!({"features": [{"id": 2, "type": "extrude"}, {"id": 9, "type": "extrude"}]});
        let faces = |name: &str| faces_in(name, &design);
        let pair = Some((("side", 9, "l5".to_string()), ("end", 9, "top".to_string())));
        assert_eq!(faces("F9:side:l5|F9:top~1"), pair);
        assert_eq!(faces("F9:side:l5|F9:top~12"), pair);
        assert_eq!(faces("F9:side:l5#[F15:side:l2,F51:blend(F2:top#[F2:side:l1]|F9:side:l5)]|F9:top"), pair);
        assert_eq!(faces("F54:blend(F17:side:l7|F17:side:l8)#[F17:side:l7,F17:side:l8,F9:top]|F9:top"),
            Some((("blend", 54, "F17:side:l7|F17:side:l8".to_string()), ("end", 9, "top".to_string()))));
        assert_eq!(faces("F53:blend(F11:side:l2|F9:top~2)#[F53:blend(F11:side:l1|F11:side:l2),F2:top]|F9:side:l1"),
            Some((("blend", 53, "F11:side:l2|F9:top~2".to_string()), ("side", 9, "l1".to_string()))));
    }

    #[test]
    fn mapped_endpoint_faces_distinguish_sides_of_the_same_feature() {
        use super::{rank_by_edge_ends, Amap, ScEdge, Solution};
        use crate::features::{FaceRef, Feature};
        let side = |fid, v| FaceRef { side: true, fid, v };
        let end = |fid, v| FaceRef { side: false, fid, v };
        let mut f = Feature::new("fillet", "Round", 0, "");
        f.edges = vec![(side(10, 1), end(10, 1))];
        f.edge_ends = vec![(side(20, 1), side(30, 1))];
        let base = (("side", 2, "l1".into()), ("end", 2, "top".into()));
        let side1 = (("side", 4, "l1".into()), ("end", 2, "top".into()));
        let side2 = (("side", 4, "l2".into()), ("end", 2, "top".into()));
        let side3 = (("side", 6, "l1".into()), ("end", 2, "top".into()));
        let edges: Vec<ScEdge> = vec![
            (base.clone(), json!([5,0,0]), "other".into()),
            (base, json!([25,0,0]), "matching".into()),
            (side2, json!([0,1,0]), "other_start".into()),
            (side3.clone(), json!([10,1,0]), "other_end".into()),
            (side1, json!([20,1,0]), "matching_end".into()),
            (side3, json!([30,1,0]), "matching_start".into()),
        ];
        let records = vec![
            json!({"name":"other","start":[0,0,0],"end":[10,0,0]}),
            json!({"name":"matching","start":[30,0,0],"end":[20,0,0]}),
            json!({"name":"other_start","start":[0,0,0],"end":[0,2,0]}),
            json!({"name":"other_end","start":[10,0,0],"end":[10,2,0]}),
            json!({"name":"matching_end","start":[20,0,0],"end":[20,2,0]}),
            json!({"name":"matching_start","start":[30,0,0],"end":[30,2,0]}),
        ];
        let map = Amap::from([(side(20, 1), ("side", 4, "l1".into())),
                              (side(30, 1), ("side", 6, "l1".into()))]);
        let sols: Vec<Solution> = ["other", "matching"].into_iter()
            .map(|n| (vec![(json!([0,0,0]), n.to_string())], vec![map.clone()])).collect();
        let ranked = rank_by_edge_ends(sols, &f, &HashMap::from([(10, vec![2]), (20, vec![4]), (30, vec![6])]), &edges, &records);
        assert_eq!(ranked.iter().map(|s| s.0[0].1.as_str()).collect::<Vec<_>>(), ["matching", "other"]);
    }

    #[test]
    fn endpoint_faces_rank_split_edges_without_removing_alternatives() {
        use super::{rank_by_edge_ends, ScEdge, Solution};
        use crate::features::{FaceRef, Feature};
        let side = |fid, v| FaceRef { side: true, fid, v };
        let end = |fid, v| FaceRef { side: false, fid, v };
        let mut f = Feature::new("fillet", "Round", 0, "");
        f.edges = vec![(side(10, 1), end(10, 1))];
        f.edge_ends = vec![(side(20, 1), side(30, 1))];
        let base = (("side", 2, "l1".into()), ("end", 2, "top".into()));
        let cut1 = (("side", 4, "l1".into()), ("end", 2, "top".into()));
        let cut2 = (("side", 6, "l1".into()), ("end", 2, "top".into()));
        let edges: Vec<ScEdge> = vec![
            (base.clone(), json!([5,0,10]), "left".into()),
            (base.clone(), json!([20,0,10]), "middle".into()),
            (base, json!([35,0,10]), "right".into()),
            (cut1.clone(), json!([10,1,10]), "cut1a".into()),
            (cut1, json!([15,1,10]), "cut1b".into()),
            (cut2.clone(), json!([25,1,10]), "cut2a".into()),
            (cut2, json!([30,1,10]), "cut2b".into()),
        ];
        let records = vec![
            json!({"name":"left","start":[0,0,10],"end":[10,0,10]}),
            json!({"name":"middle","start":[25,0,10],"end":[15,0,10]}),
            json!({"name":"right","start":[30,0,10],"end":[40,0,10]}),
            json!({"name":"cut1a","start":[10,0,10],"end":[10,2,10]}),
            json!({"name":"cut1b","start":[15,0,10],"end":[15,2,10]}),
            json!({"name":"cut2a","start":[25,0,10],"end":[25,2,10]}),
            json!({"name":"cut2b","start":[30,0,10],"end":[30,2,10]}),
        ];
        let sols: Vec<Solution> = ["left", "right", "middle"].into_iter()
            .map(|n| (vec![(json!([0,0,0]), n.to_string())], vec![])).collect();
        let ranked = rank_by_edge_ends(sols, &f, &HashMap::from([(10, vec![2]), (20, vec![4]), (30, vec![6])]), &edges, &records);
        assert_eq!(ranked.iter().map(|s| s.0[0].1.as_str()).collect::<Vec<_>>(), ["middle", "left", "right"]);

        // A collapsed selection can satisfy more endpoint hints by reusing the
        // same edge. The distinct selection must still be tried first.
        f.edges.push((side(10, 2), end(10, 1)));
        f.edge_ends.push((side(20, 1), side(30, 1)));
        let collapsed = (vec![(json!([0,0,0]), "middle".into()), (json!([0,0,0]), "middle".into())], vec![]);
        let distinct = (vec![(json!([0,0,0]), "left".into()), (json!([0,0,0]), "middle".into())], vec![]);
        let ranked = rank_by_edge_ends(vec![collapsed, distinct], &f,
            &HashMap::from([(10, vec![2]), (20, vec![4]), (30, vec![6])]), &edges, &records);
        assert_eq!(ranked[0].0[0].1, "left");
        assert_eq!(ranked[1].0[0].1, "middle");
    }

    #[test]
    fn merged_side_overlap_is_bounded_and_has_positive_length() {
        let (origin, line, normal, side) = ([30., 0., 0.], [10., 0., 0.], [0., 0., 1.], [0., 1., 0.]);
        let overlaps = |a, b| super::sweep_overlap(a, b, origin, line, normal, side, 0., 10.);
        assert!(overlaps([0., 0., 10.], [40., 0., 10.]));
        assert!(overlaps([40., 0., 10.], [0., 0., 10.]));
        assert!(!overlaps([0., 0., 10.], [30., 0., 10.]));
        assert!(!overlaps([0., 1., 10.], [40., 1., 10.]));
        assert!(!overlaps([30., 0., 11.], [40., 0., 11.]));
        assert!(overlaps([35., 0., -5.], [35., 0., 15.]));
        let edge = serde_json::json!({"start":[0,0,10],"end":[40,0,10],"mid":[20,0,10],"length":40});
        assert!(super::straight_edge(&edge).is_some());
        let curved = serde_json::json!({"start":[0,0,10],"end":[40,0,10],"mid":[20,0,10],"length":41});
        assert!(super::straight_edge(&curved).is_none());
    }

    #[test]
    fn merged_cap_overlap_clips_to_convex_polygon() {
        let poly = [[30., 0., 10.], [40., 0., 10.], [40., 10., 10.], [30., 10., 10.]];
        let overlaps = |a, b| super::cap_overlap(a, b, &poly, [0., 0., 1.], [30., 0., 10.]);
        assert!(overlaps([0., 0., 10.], [40., 0., 10.]));
        assert!(overlaps([40., 0., 10.], [0., 0., 10.]));
        assert!(!overlaps([0., 0., 10.], [30., 0., 10.]));
        assert!(!overlaps([0., 11., 10.], [40., 11., 10.]));
        assert!(!overlaps([30., 0., 11.], [40., 0., 11.]));
        assert!(overlaps([35., -5., 10.], [35., 15., 10.]));
    }

    #[test]
    fn merged_edge_can_reach_a_later_pad_without_its_midpoint_in_that_pad() {
        let design = json!({"features": [
            {"id":2,"name":"First","type":"extrude"},
            {"id":3,"name":"Profile","type":"sketch",
             "plane":{"type":"custom","plane":{"origin":[30,0,0],"x_dir":[1,0,0],"y_dir":[0,1,0]}},
             "sketch":{"points":[{"pos":[0,0]},{"pos":[10,0]},{"pos":[10,10]},{"pos":[0,10]}],
             "curves":[{"id":"l1","type":"line","a":0,"b":1},{"id":"l2","type":"line","a":1,"b":2},
                       {"id":"l3","type":"line","a":2,"b":3},{"id":"l4","type":"line","a":3,"b":0}]}},
            {"id":4,"name":"Pad","type":"extrude","operation":"join","sketch":3,
             "profiles":{"type":"curves","loops":[["l1","l2","l3","l4"]]},
             "extent":{"convention":"total_distance","direction":"positive","distance":"10"}}]});
        let mut f = Feature::new("boss", "Pad", 0, ""); f.fid = 40;
        let sc: Vec<ScEdge> = vec![((("side", 2, "l1".into()), ("end", 2, "top".into())),
                                   json!([20,0,10]), "edge".into())];
        let faces = vec![json!({"name":"F2:side:l1","plane_normal":[0,-1,0],"point":[5,0,5]}),
                         json!({"name":"F2:top","plane_normal":[0,0,1],"point":[5,5,10]})];
        let records = vec![json!({"name":"edge","start":[0,0,10],"end":[40,0,10],"mid":[20,0,10],"length":40})];
        let aliases = merged_face_edges(&design, &[f], &sc, &faces, &HashSet::from([40]), &records);
        assert!(aliases.iter().any(|e| e.0 == (("side", 4, "l1".into()), ("end", 4, "top".into()))));
    }

    #[test]
    fn extrude_top_is_an_end_face() {
        // an extrude's top face is an end face, an edge flange's sheet face too (its start or end)
        let d = serde_json::json!({"features": [{"id": 2, "type": "extrude"}, {"id": 11, "type": "sheet_flange"}]});
        let (a, b) = super::faces_in("F2:side:l9|F2:top", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 2, "l9"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("end", 2, "top"));
        let (_a, b) = super::faces_in("F2:side:l9|F11:top", &d).unwrap();
        assert_eq!((b.0, b.1, b.2.as_str()), ("end", 11, "top"));
        // an edge flange's far face and its ends are sides, its sheet faces ends, one for all panels
        let d = serde_json::json!({"features": [{"id": 3, "type": "sheet_base"}, {"id": 10, "type": "sheet_flange"}, {"id": 15, "type": "sheet_flange"}]});
        let (a, b) = super::faces_in("F10:far:F5:end0:F4:side:l2|F10:top:F5:end0:F4:side:l2", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 10, "far"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("end", 10, "top"));
        let (a, _b) = super::faces_in("F15:end1|F15:far", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 15, "end1"));
        // a base plate's faces keep their own names
        let (a, b) = super::faces_in("F3:top|F3:far", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 3, "top:"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("side", 3, "far:"));
    }

    #[test]
    fn a_tab_past_a_flange_end_has_its_own_sides() {
        // the tab's face past the end, and the flange's end it carries on: two sides of the tab
        let d = serde_json::json!({"features": [{"id": 10, "type": "sheet_flange"}, {"id": 20, "type": "sheet_tab"}]});
        let (a, b) = super::faces_in("F10:end1:F5:end0:F4:side:l2#[F20:past1:F10:bend.end1:F5:end0:F4:side:l2]|F20:past1:F10:bend.end1:F5:end0:F4:side:l2", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("side", 20, "end1"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("side", 20, "past1"));
    }

    #[test]
    fn a_chamfer_face_is_its_chamfers() {
        // named after its edge's two faces, the one it was cut from first
        let d = serde_json::json!({"features": [{"id": 5, "type": "sheet_flange"},
            {"id": 25, "type": "chamfer", "edge_names": ["F5:end1:F4:side:l2|F5:far:F4:side:l2"]}]});
        let (a, b) = super::faces_in("F5:end1:F4:side:l2#[F5:far:F4:side:l2]|F5:far:F4:side:l2", &d).unwrap();
        assert_eq!((a.0, a.1, a.2.as_str()), ("blend", 25, "F5:end1:F4:side:l2|F5:far:F4:side:l2"));
        assert_eq!((b.0, b.1, b.2.as_str()), ("side", 5, "far"));
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn grouped_fallback_follows_original_choices_and_is_bounded() {
        let choice = |name: String| (vec![(json!([0]), name)], Vec::<Amap>::new());
        let mut original: Vec<Solution> = (0..10).map(|n| choice(format!("original-{n}"))).collect();
        let alternatives = std::iter::once(choice("original-0".into()))
            .chain((0..15).map(|n| choice(format!("grouped-{n}")))).collect();
        append_alternatives(&mut original, alternatives);
        assert_eq!(original.len(), 20);
        assert_eq!(original[9].0[0].1, "original-9");
        assert_eq!(original[10].0[0].1, "grouped-0");
        assert_eq!(original[19].0[0].1, "grouped-9");
        let mut f = Feature::new("fillet", "Round", 0, "");
        assert_eq!(choice_limit(&f), 10);
        f.edge_alternatives.push((vec![], vec![]));
        assert_eq!(choice_limit(&f), 20);
    }

    #[test]
    fn a_reading_names_an_edge_twice_only_with_the_same_ends() {
        let face = |side, v| FaceRef { side, fid: 5, v };
        let (a, c, top, bottom) = (face(true, 1), face(true, 2), face(false, 1), face(false, 0));
        let mut f = Feature::new("fillet", "Round", 0, "");
        f.edges = vec![(a, c), (a, top), (c, a)];
        f.edge_ends = vec![(top, bottom), (c, c), (bottom, top)];
        assert!(repeats_an_edge(&f));
        f.edge_ends[2] = (bottom, bottom); // another edge between the same faces
        assert!(!repeats_an_edge(&f));
    }

    /// An edge the finished part still has was not the one rounded.
    #[test]
    fn edge_sets_the_part_no_longer_has_come_first() {
        let set = |v: &[(f64, &str)]| -> Solution { (v.iter().map(|(x, n)| (json!([x, 0.0, 5.0]), n.to_string())).collect(), vec![]) };
        let names = |v: &[Solution]| v.iter().map(|s| s.0[0].1.clone()).collect::<Vec<_>>();
        let all = vec![set(&[(1.0, "both"), (2.0, "x")]), set(&[(3.0, "short")]), set(&[(2.0, "one"), (4.0, "x")]), set(&[(3.0, "none"), (4.0, "x")])];
        let mut got = all.clone();
        let edge = |m: [f64; 3]| ([m[0], 9.0, m[2]], [m[0], -9.0, m[2]], m);
        rounded_first(&mut got, &[edge([1.0, 0.0, 5.0]), edge([2.0004, 0.0, 5.0]), edge([3.0, 0.0, 9.0])]);
        assert_eq!(names(&got), ["none", "short", "one", "both"]);
        let mut unchanged = all.clone();
        rounded_first(&mut unchanged, &[]);
        assert_eq!(names(&unchanged), names(&all));
        // a whole circle, started a quarter turn from where the design's is
        let mut pair = vec![set(&[(1.0, "there")]), set(&[(4.0, "gone")])];
        let start = [0.0, 1.0, 5.0];
        rounded_first(&mut pair, &[(start, start, [0.0, -1.0, 5.0])]);
        assert_eq!(names(&pair), ["gone", "there"]);
        // one of two sets names an edge three times
        let mut pair = vec![set(&[(1.0, "there"), (3.0, "x"), (3.0, "x"), (3.0, "x")]), set(&[(3.0, "x")])];
        rounded_first(&mut pair, &[edge([1.0, 0.0, 5.0]), edge([7.0, 0.0, 5.0])]);
        assert_eq!(names(&pair), ["there", "x"]); // (one there, one short: as they came)
        pair.reverse();
        rounded_first(&mut pair, &[edge([1.0, 0.0, 5.0]), edge([7.0, 0.0, 5.0])]);
        assert_eq!(names(&pair), ["x", "there"]);
        // a straight edge, shortened by a round at one end
        let mut pair = vec![set(&[(1.0, "there")]), set(&[(4.0, "gone")])];
        rounded_first(&mut pair, &[([-2.0, 0.0, 5.0], [3.0, 0.0, 5.0], [0.5, 0.0, 5.0])]);
        assert_eq!(names(&pair), ["gone", "there"]);
    }

    #[test]
    fn merged_cap_requires_a_bounded_convex_loop_and_overlapping_edge() {
        let mut design = json!({"features": [
            {"id":2,"name":"First","type":"extrude"},
            {"id":3,"name":"Profile","type":"sketch","plane":{"type":"custom","plane":{"origin":[10,0,0],"x_dir":[1,0,0],"y_dir":[0,1,0]}},
             "sketch":{"points":[{"pos":[0,0]},{"pos":[10,0]},{"pos":[10,10]},{"pos":[0,10]}],
             "curves":[{"id":"l1","type":"line","a":0,"b":1},{"id":"l2","type":"line","a":1,"b":2},
                       {"id":"l3","type":"line","a":2,"b":3},{"id":"l4","type":"line","a":3,"b":0}]}},
            {"id":4,"name":"Pad","type":"extrude","operation":"join","sketch":3,
             "profiles":{"type":"curves","loops":[["l1","l2","l3","l4"]]},
             "extent":{"convention":"total_distance","direction":"positive","distance":"10"}}]});
        let mut f = Feature::new("boss", "Pad", 0, ""); f.fid = 40;
        let side = ("side", 4, "l2".into());
        let sc = vec![((("end", 2, "top".into()), side.clone()), json!([20,5,10]), "edge".into())];
        let face = json!({"name":"F2:top","plane_normal":[0,0,1],"point":[5,5,10]});
        let records = vec![json!({"name":"edge","start":[20,0,10],"end":[20,10,10],"mid":[20,5,10],"length":10})];
        let wanted = HashSet::from([40]);
        let aliases = merged_face_edges(&design, &[f.clone()], &sc, &[face.clone()], &wanted, &records);
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].0, (("end", 4, "top".into()), side));
        let bad = vec![json!({"name":"edge","start":[20,10,10],"end":[20,11,10],"mid":[20,10.5,10],"length":1})];
        assert!(merged_face_edges(&design, &[f.clone()], &sc, &[face.clone()], &wanted, &bad).is_empty());
        design["features"][2]["profiles"]["loops"] = json!([["l1","l2","l3","l4"],["l1","l2","l3","l4"]]);
        assert!(merged_face_edges(&design, &[f], &sc, &[face], &wanted, &records).is_empty());
    }

    /// A pad of two outlines side by side has two bounded caps; one within the other is a hole.
    #[test]
    fn a_pad_of_two_outlines_has_a_cap_on_each() {
        let made = |at: f64, size: f64| {
            let points: Vec<_> = [0.0, at].iter().zip([10.0, size]).flat_map(|(x, s)| [[*x, *x / 10.0], [x + s, *x / 10.0], [x + s, x / 10.0 + s], [*x, x / 10.0 + s]]).map(|p| json!({"pos": p})).collect();
            let curves: Vec<_> = (0..8).map(|i| json!({"id": format!("l{}", i + 1), "type": "line", "a": i, "b": i / 4 * 4 + (i + 1) % 4})).collect();
            let design = json!({"features": [{"id": 2, "name": "First", "type": "extrude"},
                {"id": 3, "name": "Profile", "type": "sketch", "plane": {"type": "custom", "plane": {"origin": [0, 0, 0], "x_dir": [1, 0, 0], "y_dir": [0, 1, 0]}}, "sketch": {"points": points, "curves": curves}},
                {"id": 4, "name": "Pad", "type": "extrude", "operation": "join", "sketch": 3, "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"], ["l5", "l6", "l7", "l8"]]},
                 "extent": {"convention": "total_distance", "direction": "positive", "distance": "10"}}]});
            let mut f = Feature::new("boss", "Pad", 0, ""); f.fid = 40;
            let sc = vec![((("end", 2, "top".into()), ("side", 4, "l2".into())), json!([10, 5, 10]), "edge".into())];
            let records = [json!({"name": "edge", "start": [10, 0, 10], "end": [10, 10, 10], "mid": [10, 5, 10], "length": 10})];
            merged_face_edges(&design, &[f], &sc, &[json!({"name": "F2:top", "plane_normal": [0, 0, 1], "point": [5, 5, 10]})], &HashSet::from([40]), &records).len()
        };
        assert_eq!(made(20.0, 10.0), 1);
        assert_eq!(made(2.0, 5.0), 0);
    }

    #[test]
    fn merged_side_requires_a_coplanar_face_and_bounded_sweep() {
        let design = json!({"features": [
            {"id":3,"name":"Profile","type":"sketch",
             "plane":{"type":"custom","plane":{"origin":[0,0,10],"x_dir":[1,0,0],"y_dir":[0,1,0]}},
             "sketch":{"points":[{"pos":[10,0]},{"pos":[30,0]}],"curves":[{"id":"l1","type":"line","a":0,"b":1}]}},
            {"id":4,"name":"Pad","type":"extrude","operation":"join","sketch":3,
             "profiles":{"type":"curves","loops":[["l1"]]},
             "extent":{"convention":"total_distance","direction":"positive","distance":"Pad_D1"}}],
             "params":[{"name":"Pad_D1","expr":"5"}]});
        let mut f = Feature::new("boss", "Pad", 0, "");
        f.fid = 40;
        let face = json!({"name":"F2:side:l1","plane_normal":[0,-1,0],"point":[10,0,5]});
        let old = ("side", 2, "l1".to_string());
        let top = ("end", 4, "top".to_string());
        let sc: Vec<ScEdge> = vec![
            ((old.clone(), top.clone()), json!([20,0,15]), "merged".into()),
            ((old.clone(), top.clone()), json!([40,0,15]), "outside".into()),
            ((old, top.clone()), json!([20,0,16]), "above".into())];
        let wanted = HashSet::from([40]);
        let aliases = merged_face_edges(&design, &[f.clone()], &sc, &[face.clone()], &wanted, &[]);
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].0.0, ("side", 4, "l1".to_string()));
        assert_eq!(aliases[0].2, "merged");
        let selected = [(FaceRef { side: true, fid: 40, v: 7 }, FaceRef { side: false, fid: 40, v: 1 })];
        let found = solve(&selected, &aliases, &HashMap::from([(40, vec![4])]),
            &HashMap::from([(4, vec!["l1".to_string()])]), None, &HashMap::new(), &[], &aliases);
        assert_eq!(found[0].0[0].1, "merged");
        let mut displaced = face.clone();
        displaced["point"] = json!([10,1,5]);
        assert!(merged_face_edges(&design, &[f.clone()], &sc, &[displaced], &wanted, &[]).is_empty());
        let mut unused = design;
        unused["features"][1]["profiles"]["loops"] = json!([["other"]]);
        assert!(merged_face_edges(&unused, &[f], &sc, &[face], &wanted, &[]).is_empty());
    }

    #[test]
    fn inherited_edges_need_an_older_feature_and_touching_vertices() {
        let end = FaceRef { side: false, fid: 30, v: 1 };
        let side = FaceRef { side: true, fid: 30, v: 3 };
        let old = FaceRef { side: true, fid: 10, v: 4 };
        let mut f = Feature::new("fillet", "round", 0, "test");
        f.edges = vec![(end, side), (end, side)];
        f.edge_ends = vec![(old, FaceRef { v: 5, ..old }), (side, old)];
        let target = ("end", 3, "bottom".to_string());
        let sc = vec![
            ((target.clone(), ("side", 3, "l1".into())), json!([0, 0, 0]), "regular".into()),
            ((target.clone(), ("side", 1, "l2".into())), json!([1, 0, 0]), "inherited".into()),
            ((target, ("side", 1, "l3".into())), json!([5, 0, 0]), "unrelated".into()),
        ];
        let records = vec![json!({"name":"regular", "start":[0,0,0], "end":[1,0,0]}),
                           json!({"name":"inherited", "start":[1,0,0], "end":[2,0,0], "length":1}),
                           json!({"name":"unrelated", "start":[5,0,0], "end":[6,0,0], "length":1})];
        let selected = vec![(json!([0,0,0]), "regular".into()); 2];
        let ids = HashMap::from([(30, 3), (10, 1)]);
        let got = inherited_edge_sets(&f, &ids, &sc, &records, &selected);
        assert_eq!(got[0].0.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["inherited", "regular"]);
        assert!(inherited_edge_sets(&f, &HashMap::from([(30, 3), (10, 4)]), &sc, &records, &selected).is_empty());

    }
}
