//! The sketch regions an extrude takes, read from its own record (as the Python `regions.py`,
//! which has the layout; see docs/clean-room.md, "Picked sketch regions").
//!
//! Nothing is guessed: a record that does not read whole, or names a curve the sketch does not
//! hold, is reported and leaves the feature as it was.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Value};

use super::sketch::{entities_numbered, Ent};
use super::{u16_at, u32_at, Feature, Sketch};
use crate::design;
use crate::edge_regions;

/// A region's outline: its curves, each with the side of it the region lies on where that is read.
pub type Region = Vec<(String, Option<&'static str>)>;

const CHOOSER: &[u8] = b"moContourChooser_c";
const CONTOUR: &[u8] = b"moOneContour_c";
const EDGE: &[u8] = b"moEdgeRef_c";
/// The longest a reference that spells out its document has been seen to be.
const WRITTEN_OUT: usize = 600;

#[derive(Clone, Debug, PartialEq)]
enum Class {
    Name(String),
    Number(u16),
    Unknown,
}

/// (the number of the curve before, of the curve after, its own number, its own class)
type Edge = (Option<u32>, Option<u32>, u32, Class);
/// An edge as its record has it: one of the model may have no number.
type Written = (Option<u32>, Option<u32>, Option<u32>, Class);

mod bytes;
use bytes::*;
mod picked;
use picked::*;
mod curves;
use curves::*;
mod pick;
use pick::*;
mod chain;
use chain::*;
mod bounded;
use bounded::*;
mod sketches;
pub use sketches::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_regions_box_is_read_after_four_to_sixteen_bytes() {
        for gap in [4, 6, 8, 14, 16] {
            let mut b = vec![0; gap];
            b.extend([1, 0, 0x39, 0x85, 1, 0, 0, 0]);
            b.extend([1.0, 2.0, 3.0, 4.0_f64].iter().flat_map(|v| v.to_le_bytes()));
            assert_eq!(region_bound(&b, 0).map(|x| x.1), Some([1.0, 2.0, 3.0, 4.0]), "{gap}");
        }
    }

    #[test]
    fn corner_cells_use_recorded_bounds_and_straight_supports() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (1.0, -1.0)), (3, (1.0, 1.0)), (4, (-1.0, 1.0)), (5, (-1.0, -1.0))]);
        sk.lines = vec![(2, 3), (4, 3), (2, 5), (4, 5)];
        sk.circles = vec![(1, 1.0)];
        sk.planes.push((([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0, 0.0, 2.0]), "test".into()));
        let r = |pairs: &[(&str, Option<&'static str>)]| pairs.iter().map(|(c, s)| (c.to_string(), *s)).collect::<Region>();
        let regions = vec![r(&[("c1", Some("inside"))]), r(&[("c1", Some("outside")), ("l1", Some("left")), ("?9", None)]),
            r(&[("c1", Some("outside")), ("l3", Some("right")), ("?10", None)]),
            r(&[("c1", Some("outside")), ("l4", Some("left")), ("l2", Some("right"))])];
        let q = 2.0_f64.sqrt();
        let mut bounds = [[0.0, 0.0, 2.0, 2.0*q], [0.5, 0.5, 2.0, q], [0.5, -0.5, 2.0, q], [-0.5, 0.5, 2.0, q]];
        let expected = vec![r(&[("c1", Some("inside"))]), r(&[("c1", Some("outside")), ("l1", Some("left")), ("l2", Some("right"))]),
            r(&[("c1", Some("outside")), ("l1", Some("left")), ("l3", Some("right"))]),
            r(&[("c1", Some("outside")), ("l4", Some("left")), ("l2", Some("right"))])];
        assert_eq!(round_corner_regions(&sk, &regions, &bounds), Some(expected));
        bounds[2][0] = 0.4;
        assert!(round_corner_regions(&sk, &regions, &bounds).is_none());
        bounds[2][0] = 0.5;
        sk.construction.insert(1);
        assert!(round_corner_regions(&sk, &regions, &bounds).is_none());
    }

    #[test]
    fn a_curve_no_region_names_is_set_aside_where_it_meets_one() {
        let mut sk = Sketch::default();
        for (n, p) in [(0.0, 0.0), (4.0, 0.0), (4.0, 2.0), (0.0, 2.0), (2.0, -1.0), (2.0, 3.0), (1.0, 1.0)].into_iter().enumerate() {
            sk.points.insert(n as u32 + 1, (p.0 * 1e-3, p.1 * 1e-3));
        }
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1), (5, 6)];
        sk.circles = vec![(7, 0.5e-3), (3, 0.5e-3)];
        let region: Region = ["l1", "l2", "l3", "l4"].iter().map(|c| (c.to_string(), None)).collect();
        set_aside_across(&mut sk, &[region]);
        // the line across and the circle on a corner go; the circle inside is a hole
        assert_eq!(sk.construction.clone().into_iter().collect::<Vec<_>>(), [4]);
        assert_eq!(sk.construction_circles.clone().into_iter().collect::<Vec<_>>(), [1]);
        // a circle picked whole that one of those lines runs across is no region
        let one = |c: &str| vec![(c.to_string(), None)];
        let mut picked: Vec<Region> = vec![["l1", "l2"].iter().map(|c| (c.to_string(), None)).collect(), one("c1"), one("c2")];
        sk.circles.push((1, 0.5e-3));
        picked.push(one("c3"));
        drop_crossed_circles(&sk, &mut picked);
        assert_eq!((picked.len(), picked.contains(&one("c1"))), (2, true));
        assert!(!picked.contains(&one("c2")) && !picked.contains(&one("c3")));
    }

    #[test]
    fn a_circle_cut_by_one_line_has_its_pieces_inside() {
        let item = |c: &str, s: &'static str| (c.to_string(), Some(s));
        let mut sk = Sketch::default();
        for (n, p) in [(0.0, 0.0), (4.0, 0.0), (2.0, 0.0)].into_iter().enumerate() {
            sk.points.insert(n as u32 + 1, (p.0 * 1e-3, p.1 * 1e-3));
        }
        sk.lines = vec![(1, 2)];
        sk.circles = vec![(3, 1e-3)];
        let ring = vec![item("c2", "outside"), item("c3", "inside")];
        let mut regions = vec![vec![item("c1", "outside"), item("l1", "left")], ring.clone()];
        join_cut_circles(&sk, &mut regions);
        assert_eq!(regions, [vec![item("c1", "inside"), item("l1", "left")], ring.clone()]);
        // both pieces picked: the whole circle
        regions.push(vec![item("c1", "outside"), item("l1", "right")]);
        let mut centred = regions.clone();
        join_cut_circles(&sk, &mut regions);
        assert_eq!(regions, [vec![item("c1", "inside")], ring]);
        // not where the line runs from another circle's centre
        sk.circles.push((1, 0.2e-3));
        join_cut_circles(&sk, &mut centred);
        assert_eq!(centred.len(), 3);
    }

    #[test]
    fn a_record_that_closes_no_region_is_told_from_one_that_does() {
        let mut sk = Sketch::default();
        for (n, p) in [(0.0, 0.0), (4.0, 0.0), (4.0, 2.0), (0.0, 2.0), (1.0, 1.0), (2.0, 1.0), (2.0, 1.5)].into_iter().enumerate() {
            sk.points.insert(n as u32 + 1, (p.0 * 1e-3, p.1 * 1e-3));
        }
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1), (5, 6), (6, 7)];
        let region = |ids: &[&str]| -> Region { ids.iter().map(|c| (c.to_string(), None)).collect() };
        assert!(!open_ended(&sk, &region(&["l1", "l2", "l3", "l4"])));
        // two sides of a hole whose other two the record leaves out
        assert!(open_ended(&sk, &region(&["l1", "l2", "l3", "l4", "l5", "l6"])));
    }

    #[test]
    fn a_loose_line_along_a_longer_one_is_set_aside() {
        let mut sk = Sketch::default();
        for (n, p) in [(0.0, 0.0), (4.0, 0.0), (4.0, 2.0), (1.0, 0.0), (2.0, 0.0), (1.0, 1.0), (2.0, 1.0)].into_iter().enumerate() {
            sk.points.insert(n as u32 + 1, (p.0 * 1e-3, p.1 * 1e-3));
        }
        // a corner, a stretch along its first side, and a line clear of both
        sk.lines = vec![(1, 2), (2, 3), (4, 5), (6, 7)];
        set_aside_along(&mut sk, &BTreeSet::new());
        assert_eq!(sk.construction.into_iter().collect::<Vec<_>>(), [2]);
    }

    // the side the region is on
    const LEFT: &str = "moSegmRightTrimEdgeIdRep_c";
    const RIGHT: &str = "moSegmLeftTrimEdgeIdRep_c";
    const SKETCH: u32 = 7;

    #[test]
    fn indexed_circle_edges_require_a_complete_ordered_circle() {
        let circle = |bad: bool| {
            let mut r = Record::default();
            r.b.extend(4u16.to_le_bytes());
            for index in 0..4u32 {
                r.cls("moEdgeRef_c");
                for n in [4, if bad && index == 1 { 2 } else { index }, 5] { r.b.extend(n.to_le_bytes()); }
                r.b.extend([3, 0, 0, 0]);
                r.b.extend([0; 4]);
                r.b.extend([0x11; 16]);
                r.cls("moVertexRef_c");
                r.b.extend([0x22; 60]);
                r.reference("moFaceRep_c", 0);
                for _ in 0..3 { r.reference(LEFT, 15); }
            }
            r
        };
        let mut r = circle(false);
        let p = r.b.len();
        r.b.extend([0, 0, 0, 0, 1, 0]);
        r.cls("moRegionBound_c");
        r.b.extend(1u32.to_le_bytes());
        for x in [1.0_f64, 2.0, 3.0, 4.0] { r.b.extend(x.to_le_bytes()); }
        let ids = BTreeSet::from([SKETCH]);
        let got = contour(&r.b, 0, &ids, None).unwrap();
        assert!(got.0.iter().all(|e| (e.0, e.1, e.2) == (Some(15), Some(15), 15)));
        assert_eq!(region_bound(&r.b, p).unwrap().1, [1.0, 2.0, 3.0, 4.0]);
        assert!(contour(&circle(true).b, 0, &ids, None).is_none());
    }

    fn head(number: u32, own: u32, styled: bool) -> Vec<u8> {
        let mut b = [number.to_le_bytes(), own.to_le_bytes()].concat();
        b.extend([0xff, 0xff, 1, 0, 1]);
        b.extend(if styled { [0xff, 0xff, 0xff, 0xff, 5, 0, 0xff, 0xff] } else { [0xff; 8] });
        b.extend([0, 0, 0x80, 0xbf]);
        b.extend([0; 16]);
        b.extend([0x80, 0xbf, 0, 0, 0xf0, 0x3f]);
        b
    }

    fn point(own: u32, (x, y): (f64, f64)) -> Vec<u8> {
        let mut b = head(0, own, false);
        b.extend([0x1e, 0]);
        b.extend(x.to_le_bytes());
        b.extend(y.to_le_bytes());
        b.extend([0; 12]);
        b
    }

    fn drawn(number: u32, a: u16, c: u16, centre: Option<u16>, sense: i32, styled: bool, flag: u16) -> Vec<u8> {
        let mut b = head(number, 100 + number, styled);
        for v in [a, c, flag] {
            b.extend(v.to_le_bytes());
        }
        b.extend([0; 10]);
        b.extend(sense.to_le_bytes());
        for v in centre.map_or([0u16; 6], |m| [m, 0xFFFE, 0, 0, 0, 0]) {
            b.extend(v.to_le_bytes());
        }
        b.extend([0; 8]);
        b
    }

    type Pick = (u32, u32, u32, &'static str);

    /// Writes a region choice: each class is declared once, then given by its number.
    #[derive(Default)]
    struct Record {
        seen: Vec<String>,
        b: Vec<u8>,
    }

    impl Record {
        fn cls(&mut self, name: &str) {
            if let Some(n) = self.seen.iter().position(|x| x == name) {
                self.b.extend((0x8001 + n as u16).to_le_bytes());
                return;
            }
            self.seen.push(name.into());
            self.b.extend([0xff, 0xff, 1, 0, name.len() as u8, 0]);
            self.b.extend(name.as_bytes());
        }

        fn reference(&mut self, name: &str, number: u32) {
            self.cls(name);
            self.b.extend([0, 0]);
            self.cls("moFR_c");
            self.b.extend([0, 0]);
            self.b.extend(SKETCH.to_le_bytes());
            self.b.extend(0x5A00_0001u32.to_le_bytes());
            if number == 0 {
                self.b.extend([0; 6]);
            } else {
                self.b.extend(number.to_le_bytes());
                self.b.extend([0; 4]);
            }
        }

        /// `listed`: a region the sketch lists before the choice. `vertex`: each edge carries one.
        fn choice(picked: &[Vec<Pick>], listed: &[Vec<Pick>], vertex: bool) -> Vec<u8> {
            let mut r = Record::default();
            if !listed.is_empty() {
                r.b.extend(100_001u32.to_le_bytes());
                r.regions(listed, false);
            }
            r.cls("moContourChooser_c");
            r.b.extend((picked.len() as u16).to_le_bytes());
            r.regions(picked, vertex);
            r.b
        }

        fn regions(&mut self, picked: &[Vec<Pick>], vertex: bool) {
            let r = self;
            for edges in picked {
                r.cls("moOneContour_c");
                r.b.extend((edges.len() as u16).to_le_bytes());
                for &(before, after, own, side) in edges {
                    r.cls("moEdgeRef_c");
                    r.b.extend([1, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0]);
                    r.b.extend([0x11; 16]);
                    if vertex {
                        r.cls("moVertexRef_c");
                        r.b.extend([0xff; 8]);
                        r.b.extend([0x22; 30]);
                        r.b.extend([2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                    } else if (before, after, own) == (0, 0, 0) {
                        // (a model edge can have a vertex that does not end as the others do)
                        r.cls("moVertexRef_c");
                        r.b.extend([0xff; 8]);
                        r.b.extend([0x22; 30]);
                    } else {
                        r.b.extend([0, 0]);
                    }
                    r.reference("moFaceRep_c", 0);
                    for n in [before, after, own] {
                        r.reference(side, n);
                    }
                }
            }
        }
    }

    /// The features read from a sketch with these records and a boss that picks regions of it.
    fn part(points: &[(f64, f64)], curves: &[Vec<u8>], picked: &[Vec<Pick>], draw: impl Fn(&mut Sketch), cut: usize) -> (Sketch, Feature) {
        let record = Record::choice(picked, &[], false);
        with(points, curves, &record[..record.len() - cut], draw)
    }

    fn with(points: &[(f64, f64)], curves: &[Vec<u8>], record: &[u8], draw: impl Fn(&mut Sketch)) -> (Sketch, Feature) {
        let mut b = vec![0u8; 16];
        for (n, p) in points.iter().enumerate() {
            b.extend(point(n as u32 + 1, *p));
        }
        b.extend(curves.concat());
        let mut sk = Sketch::new("Sketch1", 16);
        sk.end = b.len();
        sk.points = points.iter().enumerate().map(|(n, p)| (n as u32 + 1, *p)).collect();
        draw(&mut sk);
        let mut f = Feature::new("sketch", "Sketch1", 16, "");
        (f.fid, f.sketch) = (SKETCH, Some(sk));
        b.extend([0; 8]);
        b.extend(record);
        b.extend([0; 40]);
        let mut boss = Feature::new("boss", "Boss1", b.len(), "");
        boss.profile = Some("Sketch1".into());
        b.extend([0; 16]);
        let mut feats = vec![f, boss];
        read(&b, &mut feats);
        (feats[0].sketch.clone().unwrap(), feats.pop().unwrap())
    }

    const CROSSED: [(f64, f64); 4] = [(0.0, 0.0), (0.01, 0.0), (0.012, 0.0), (0.022, 0.0)];

    fn crossed(sense: i32) -> Vec<Vec<u8>> {
        vec![drawn(1, 1, 1, Some(0), sense, false, 1), drawn(2, 3, 3, Some(2), sense, false, 1)]
    }

    fn two(sk: &mut Sketch) {
        sk.circles = vec![(1, 0.01), (3, 0.01)];
    }

    fn region(items: &[(&str, &'static str)]) -> Option<Vec<Region>> {
        Some(vec![items.iter().map(|(c, s)| (c.to_string(), Some(*s))).collect()])
    }

    #[test]
    fn the_part_of_one_circle_outside_the_other() {
        let (sk, boss) = part(&CROSSED, &crossed(1), &[vec![(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]], two, 0);
        assert_eq!(boss.regions, region(&[("c1", "inside"), ("c2", "outside")]));
        assert_eq!(profiles(&sk, boss.regions.as_ref().unwrap(), false), json!({"type": "sided_curves", "loops": [
            [{"curve": "c1", "side": "inside"}, {"curve": "c2", "side": "outside"}]]}));
        assert_eq!(profiles(&sk, boss.regions.as_ref().unwrap(), true), json!({"type": "curves", "loops": [["c1", "c2"]]}));
    }

    #[test]
    fn a_curve_no_record_draws_is_an_edge_of_the_body() {
        let (_, boss) = part(&CROSSED, &crossed(1), &[vec![(9, 9, 1, LEFT), (1, 1, 9, RIGHT)]], two, 0);
        assert!(boss.regions.is_none() && !boss.regions_unread.is_empty());
        assert_eq!(boss.edge_regions.unwrap().1, vec![vec![("c1".to_string(), Some("inside")), ("?9".to_string(), Some("right"))]]);
    }

    #[test]
    fn model_edges_between_two_pieces_of_a_curve_are_passed_over() {
        // (a number of 0 is an edge of the model; one with no numbers at all has its own vertex)
        let mut edges = vec![(2, 0, 1, LEFT), (0, 0, 0, LEFT), (0, 2, 1, LEFT), (1, 1, 2, RIGHT)];
        for _ in 0..4 {
            let (_, boss) = part(&CROSSED, &crossed(1), &[edges.clone()], two, 0);
            let mut got = boss.regions.unwrap().remove(0);
            got.sort();
            assert_eq!(got, region(&[("c1", "inside"), ("c2", "outside")]).unwrap()[0]);
            edges.rotate_left(1);
        }
    }

    #[test]
    fn a_model_edge_between_two_curves_is_not_read() {
        let (_, boss) = part(&CROSSED, &crossed(1), &[vec![(2, 0, 1, LEFT), (0, 0, 0, LEFT), (0, 1, 2, RIGHT)]], two, 0);
        assert!(boss.regions.is_none());
        assert_eq!(boss.regions_unread, "region 1 of its record does not read");
    }

    #[test]
    fn a_clockwise_circle_has_its_inside_on_the_right() {
        let (_, boss) = part(&CROSSED, &crossed(-1), &[vec![(2, 2, 1, RIGHT), (1, 1, 2, LEFT)]], two, 0);
        assert_eq!(boss.regions, region(&[("c1", "inside"), ("c2", "outside")]));
    }

    #[test]
    fn a_whole_loop_goes_by_its_curves() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.05, 0.0), (0.06, 0.0)];
        let (sk, boss) = part(&points, &crossed(1), &[vec![(2, 2, 2, LEFT)]], two, 0);
        assert_eq!(profiles(&sk, boss.regions.as_ref().unwrap(), false), json!({"type": "curves", "loops": [["c2"]]}));
    }

    #[test]
    fn a_curve_only_the_record_has_is_added() {
        // half a disc: its arc is drawn clockwise in a line style of its own, and read as construction
        let points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0)];
        let curves = [drawn(1, 1, 2, None, 1, false, 1), drawn(2, 1, 2, Some(0), -1, true, 0)];
        let (sk, boss) = part(&points, &curves, &[vec![(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]], |sk| sk.lines = vec![(2, 3)], 0);
        assert_eq!(sk.arcs, vec![(2, 3, 1)]);
        assert_eq!(design::arc_ends_at(&sk, 0), (3, 2));
        assert_eq!(design::arc_ends(&sk, 2, 3, 1), (3, 2));
        assert!(design::short_arcs(&sk).is_empty());
        assert_eq!(boss.regions, region(&[("l1", "left"), ("a1", "inside")]));
    }

    #[test]
    fn a_line_its_records_call_construction_is_construction() {
        // a square with its diagonals: one is construction, the other is drawn over a real line
        let points = [(0.0, 0.0), (0.01, 0.0), (0.01, 0.01), (0.0, 0.01)];
        let line = |number, a, c, flag| drawn(number, a, c, None, 1, false, flag);
        let curves = [line(1, 0, 1, 1), line(2, 1, 2, 1), line(3, 2, 3, 1), line(4, 3, 0, 1), line(0, 2, 0, 0), line(0, 1, 3, 0), line(5, 3, 1, 1)];
        let (sk, _) = part(&points, &curves, &[], |sk| sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1), (1, 3), (2, 4)], 0);
        assert_eq!(sk.construction, BTreeSet::from([4]));
    }

    #[test]
    fn a_circle_only_an_arcs_record_has_is_that_arc() {
        // two circles: one is a hole, the other was taken for a circle through a wrong point
        let points = [(-0.004, 0.0), (0.004, 0.0), (0.0, 0.003), (0.05, 0.0), (0.052, 0.0)];
        let curves = [drawn(1, 0, 1, None, 1, false, 1), drawn(2, 0, 1, Some(2), 1, false, 1), drawn(3, 4, 4, Some(3), 1, false, 1)];
        let read = |radius: f64| part(&points, &curves, &[], |sk| {
            sk.lines = vec![(1, 2)];
            sk.circles = vec![(3, radius), (4, radius)];
            sk.curve_of = [(("arc".to_string(), 7), "c1".to_string()), (("arc".to_string(), 8), "c2".to_string())].into_iter().collect();
        }, 0).0;
        let sk = read(0.002);
        assert_eq!((sk.arcs.clone(), sk.circles.clone()), (vec![(1, 2, 3)], vec![(4, 0.002)]));
        assert_eq!(sk.curve_of.values().collect::<Vec<_>>(), ["a1", "c1"]);
        assert_eq!(sk.numbered, BTreeMap::from([(1, "l1".into()), (2, "a1".into()), (3, "c1".into())]));
    }

    #[test]
    fn an_arc_between_two_centres_takes_the_one_its_record_has() {
        // a chord with an arc; the handles left its centre open between (0, 3) and (0, -8)
        let points = [(-0.004, 0.0), (0.004, 0.0), (0.0, 0.003)];
        let curves = [drawn(1, 0, 1, None, 1, false, 1), drawn(2, 0, 1, Some(2), 1, false, 1)];
        let (sk, _) = part(&points, &curves, &[], |sk| {
            sk.lines = vec![(1, 2)];
            sk.points.insert(9, (0.0, -0.008));
            sk.arcs = vec![(1, 2, 9)];
            sk.alt_centres.insert(0, (0.0, 0.008));
        }, 0);
        assert_eq!((sk.arcs.clone(), sk.alt_centres.len()), (vec![(1, 2, 3)], 0));
        assert_eq!(sk.numbered, BTreeMap::from([(1, "l1".into()), (2, "a1".into())]));
    }

    #[test]
    fn a_profile_has_its_curves_by_their_records_numbers() {
        // a square and a circle; number 3 is on two records, and 5 is a line the handles did not give
        let points = [(0.0, 0.0), (0.01, 0.0), (0.01, 0.01), (0.0, 0.01), (0.05, 0.0), (0.055, 0.0)];
        let line = |number, a, c| drawn(number, a, c, None, 1, false, 1);
        let curves = [line(17, 1, 2), line(4, 0, 1), line(3, 2, 3), line(3, 3, 0), line(5, 0, 2), drawn(9, 5, 5, Some(4), 1, false, 1), line(11, 1, 0)];
        let (sk, _) = part(&points, &curves, &[], |sk| {
            sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
            sk.circles = vec![(5, 0.005)];
        }, 0);
        assert_eq!(sk.numbered, BTreeMap::from([(17, "l2".into()), (4, "l1".into()), (9, "c1".into()), (11, "l1".into())]));
        assert_eq!(sk.lines.len(), 4);
    }

    #[test]
    fn a_sweep_runs_along_the_chain_of_its_path_sketch() {
        // an L whose sketch also holds a line from the origin; the chain names two of the three
        let mut b = vec![0u8; 16];
        for (n, p) in [(0.0, 0.0), (0.0, 0.02), (0.01, 0.0), (0.01, 0.01), (0.03, 0.01)].into_iter().enumerate() {
            b.extend(point(n as u32 + 1, p));
        }
        for (number, a, c) in [(1, 0, 1), (4, 2, 3), (6, 3, 4)] {
            b.extend(drawn(number, a, c, None, 1, false, 1));
        }
        let mut sk = Sketch::new("Sketch1", 16);
        sk.end = b.len();
        sk.points = [(1, (0.0, 0.0)), (2, (0.0, 0.02)), (3, (0.01, 0.0)), (4, (0.01, 0.01)), (5, (0.03, 0.01))].into_iter().collect();
        sk.lines = vec![(1, 2), (3, 4), (4, 5)];
        b.extend([0; 40]);
        for (chain, want) in [(vec![6, 4], vec!["l3", "l2"]), (vec![4, 1], vec![]), (vec![4, 5], vec![]), (vec![], vec![])] {
            let mut f = Feature::new("sketch", "Sketch1", 16, "");
            sk.chain = chain;
            (f.fid, f.sketch) = (SKETCH, Some(sk.clone()));
            let mut sweep = Feature::new("sweep", "Sweep1", b.len(), "");
            sweep.path = Some("Sketch1".into());
            let mut feats = [f, sweep];
            read(&b, &mut feats);
            assert_eq!(feats[0].sketch.as_ref().unwrap().chain_curves, want);
        }
    }

    #[test]
    fn an_edge_with_a_vertex() {
        let record = Record::choice(&[vec![(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]], &[], true);
        let (_, boss) = with(&CROSSED, &crossed(1), &record, two);
        assert_eq!(boss.regions, region(&[("c1", "inside"), ("c2", "outside")]));
    }

    #[test]
    fn the_sketchs_own_list_of_regions_is_no_choice() {
        let listed = [vec![(1, 1, 1, LEFT)]];
        let (_, boss) = with(&CROSSED, &crossed(1), &Record::choice(&[], &listed, false), two);
        assert!(boss.regions.is_none() && boss.regions_unread.is_empty());
        let (_, boss) = with(&CROSSED, &crossed(1), &Record::choice(&[vec![(2, 2, 2, LEFT)]], &listed, false), two);
        assert_eq!(boss.regions, region(&[("c2", "inside")]));
    }

    #[test]
    fn the_box_tells_an_outline_from_a_hole_no_curve_record_has() {
        // the disc of the sketch's circle, less a hole (an edge of the body: number 9) in it
        let record = |radius: f64| {
            let mut b = Record::choice(&[vec![(1, 1, 1, LEFT), (9, 9, 9, RIGHT)]], &[], false);
            b.extend([0, 0, 0, 0, 1, 0, 0x39, 0x85, 1, 0, 0, 0]);
            b.extend([0.0, 0.0, 0.0, 2.0 * radius * 2.0_f64.sqrt()].iter().flat_map(|v| v.to_le_bytes()));
            b
        };
        let draw = |sk: &mut Sketch| {
            sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "front", false);
            sk.circles = vec![(1, 0.01)];
        };
        let read = |radius| with(&CROSSED[..2], &[drawn(1, 1, 1, Some(0), 1, false, 1)], &record(radius), draw);
        let (sk, boss) = read(0.01);
        assert_eq!((sk.circles.len(), boss.regions), (1, region(&[("c1", "inside")])), "{}", boss.regions_unread);
        let (sk, _) = read(0.004); // (the other way round: the hole's number is the outer one)
        assert_eq!(sk.circles.len(), 2);
    }

    #[test]
    fn an_outline_and_its_hole_in_one_run() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.001, 0.0), (0.003, 0.0)];
        let edges = vec![(0, 0, 1, LEFT), (0, 1, 2, RIGHT), (0, 0, 2, RIGHT), (0, 2, 1, LEFT)];
        let (_, boss) = part(&points, &crossed(1), &[edges], |sk| sk.circles = vec![(1, 0.01), (3, 0.002)], 0);
        assert_eq!(boss.regions, region(&[("c1", "inside")]));
    }

    #[test]
    fn an_outline_in_pieces_and_its_hole_in_one_run() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.001, 0.0), (0.003, 0.0)];
        let edges = vec![(0, 0, 1, LEFT), (1, 1, 1, LEFT), (0, 1, 2, RIGHT), (0, 0, 2, RIGHT), (0, 2, 1, LEFT)];
        let (_, boss) = part(&points, &crossed(1), &[edges], |sk| sk.circles = vec![(1, 0.01), (3, 0.002)], 0);
        assert_eq!(boss.regions, region(&[("c1", "inside")]));
    }

    /// Half a disc with a smaller one as its hole, a line and an arc each, and a boss that picks these edges.
    fn nested(edges: &[(u32, u32, u32, &'static str)]) -> Feature {
        let points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0), (0.0, 0.004), (0.002, 0.004), (-0.002, 0.004)];
        let curves = [drawn(1, 2, 1, None, 1, false, 1), drawn(2, 1, 2, Some(0), 1, false, 1),
                      drawn(3, 5, 4, None, 1, false, 1), drawn(4, 4, 5, Some(3), 1, false, 1)];
        part(&points, &curves, &[edges.to_vec()], |sk| {
            (sk.lines, sk.arcs) = (vec![(3, 2), (6, 5)], vec![(2, 3, 1), (5, 6, 4)]);
        }, 0).1
    }

    #[test]
    fn an_outline_and_a_hole_of_several_curves_in_one_run() {
        // (the way from one to the other leaves each partway along its line)
        let boss = nested(&[(0, 2, 1, LEFT), (1, 1, 2, LEFT), (2, 0, 1, LEFT), (0, 1, 3, RIGHT),
                            (0, 4, 3, RIGHT), (3, 3, 4, RIGHT), (4, 0, 3, RIGHT), (0, 3, 1, LEFT)]);
        assert_eq!(boss.regions, region(&[("l1", "left"), ("a1", "inside")]), "{}", boss.regions_unread);
    }

    #[test]
    fn a_way_to_a_hole_from_where_two_curves_meet() {
        let boss = nested(&[(0, 2, 1, LEFT), (1, 0, 2, LEFT), (0, 2, 4, RIGHT), (0, 3, 4, RIGHT), (4, 0, 3, RIGHT), (0, 3, 1, LEFT)]);
        assert_eq!(boss.regions, region(&[("l1", "left"), ("a1", "inside")]), "{}", boss.regions_unread);
    }

    #[test]
    fn an_outline_in_one_run_that_does_not_close_is_not_read() {
        let boss = nested(&[(0, 2, 1, LEFT), (1, 1, 2, LEFT), (2, 0, 1, LEFT), (0, 1, 3, RIGHT),
                            (0, 4, 3, RIGHT), (3, 3, 4, RIGHT), (0, 3, 1, LEFT)]);
        assert!(boss.regions.is_none() && boss.regions_unread == "a region's edges do not close");
    }

    #[test]
    fn an_outline_without_its_last_piece() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.0, 0.01)];
        let curves = [drawn(1, 0, 1, None, 1, false, 1), drawn(2, 1, 2, None, 1, false, 1), drawn(3, 2, 0, None, 1, false, 1)];
        let read = |edges: Vec<_>| part(&points, &curves, &[edges], |sk| sk.lines = vec![(1, 2), (2, 3), (3, 1)], 0).1;
        for after in [0, 3] {
            let boss = read(vec![(3, 2, 1, LEFT), (1, after, 2, LEFT)]);
            assert_eq!(boss.regions, Some(vec![vec![("l1".into(), Some("left")), ("l2".into(), Some("left")), ("l3".into(), None)]]));
        }
        assert_eq!(read(vec![(0, 2, 1, LEFT), (1, 3, 2, LEFT)]).regions_unread, "a region's edges do not close");
    }

    #[test]
    fn a_hole_under_an_arc() {
        // half a disc, with a hole above both ends of its arc
        let points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0), (0.0, 0.005), (0.002, 0.005)];
        let curves = [drawn(1, 2, 1, None, 1, false, 1), drawn(2, 1, 2, Some(0), 1, false, 1), drawn(3, 4, 4, Some(3), 1, false, 1)];
        let edges = vec![(2, 2, 1, LEFT), (1, 1, 2, LEFT), (3, 3, 3, RIGHT)];
        let (_, boss) = part(&points, &curves, &[edges], |sk| {
            (sk.lines, sk.arcs, sk.circles) = (vec![(3, 2)], vec![(2, 3, 1)], vec![(4, 0.002)]);
        }, 0);
        assert_eq!(boss.regions, region(&[("l1", "left"), ("a1", "inside")]));
    }

    #[test]
    fn the_two_halves_of_one_circle() {
        // two arcs with the same ends and centre: their records say which is which
        let points = [(0.0, 0.0), (0.01, 0.0), (-0.01, 0.0)];
        let curves = [drawn(1, 2, 1, None, 1, false, 1), drawn(2, 1, 2, Some(0), 1, false, 1), drawn(3, 2, 1, Some(0), 1, false, 1)];
        for (number, side, want) in [(2, LEFT, [("l1", "left"), ("a1", "inside")]), (3, RIGHT, [("l1", "right"), ("a2", "inside")])] {
            let edges = vec![(number, number, 1, side), (1, 1, number, LEFT)];
            let (sk, boss) = part(&points, &curves, &[edges], |sk| (sk.lines, sk.arcs) = (vec![(3, 2)], vec![(2, 3, 1); 2]), 0);
            assert_eq!(boss.regions, region(&want));
            assert_eq!((sk.arc_starts.get(&0), sk.arc_starts.get(&1)), (Some(&2), Some(&3)));
        }
    }

    #[test]
    fn a_circle_stored_twice_with_no_face_is_marked() {
        for (numbers, want) in [(&[0u32, 0][..], vec![1]), (&[0, 2], vec![]), (&[0], vec![])] {
            let mut curves = vec![drawn(1, 1, 1, Some(0), 1, false, 1)];
            curves.extend(numbers.iter().map(|&n| drawn(n, 3, 3, Some(2), 1, false, 1)));
            let (sk, _) = part(&CROSSED, &curves, &[], two, 0);
            assert_eq!(sk.twice_circles.into_iter().collect::<Vec<_>>(), want);
        }
    }

    #[test]
    fn a_number_on_two_records_is_an_edge_to_look_for() {
        let curves = [crossed(1), vec![drawn(2, 0, 2, None, 1, false, 1)]].concat();
        let (_, boss) = part(&CROSSED, &curves, &[vec![(2, 2, 1, LEFT), (1, 1, 2, RIGHT)]], two, 0);
        assert_eq!(boss.edge_regions.unwrap().1, vec![vec![("c1".to_string(), Some("inside")), ("?2".to_string(), Some("right"))]]);
    }

    #[test]
    fn a_copy_of_a_sketch_has_its_own_choice_after_the_boss() {
        for record in [Record::choice(&[vec![(2, 2, 2, LEFT)]], &[], false), [Record::choice(&[], &[], false), outlines(&[&[2]])].concat()] {
            let mut b = vec![0u8; 16];
            for (n, p) in CROSSED.iter().enumerate() {
                b.extend(point(n as u32 + 1, *p));
            }
            b.extend(crossed(1).concat());
            let mut sk = Sketch::new("Sketch1", 16);
            sk.end = b.len();
            sk.points = CROSSED.iter().enumerate().map(|(n, p)| (n as u32 + 1, *p)).collect();
            sk.circles = vec![(1, 0.01), (3, 0.01)];
            let mut sketch = Feature::new("sketch", "Sketch1", 16, "");
            let mut again = Feature::new("sketch", "Sketch1<2>", sk.end + 4, "");
            let mut boss = Feature::new("boss", "Boss1", sk.end + 2, "");
            boss.profile = Some("Sketch1<2>".into());
            (sketch.fid, again.fid) = (SKETCH, SKETCH + 9);
            (sketch.sketch, again.sketch) = (Some(sk.clone()), Some(sk));
            b.extend([0; 8]);
            b.extend(record);
            b.extend([0; 56]);
            let mut feats = vec![sketch, again, boss];
            read(&b, &mut feats);
            assert_eq!(feats[2].regions, Some(vec![vec![("c2".to_string(), Some("inside"))]]));
        }
    }

    #[test]
    fn a_sketch_read_again_has_the_construction_of_the_first() {
        let mut first = Sketch::new("Sketch1", 0);
        first.points = [(1, (0.0, 0.0)), (2, (0.01, 0.0)), (3, (0.0, 0.01))].into_iter().collect();
        first.lines = vec![(1, 2), (2, 3), (3, 1)];
        let mut again = first.clone();
        (first.construction, again.construction) = (BTreeSet::from([1, 2]), BTreeSet::from([1]));
        assert_eq!(with_construction_of(&again, &first).unwrap().construction, BTreeSet::from([1, 2]));
        again.points.insert(3, (0.0, 0.02));
        assert!(with_construction_of(&again, &first).is_none());
    }

    fn outlines(picked: &[&[u32]]) -> Vec<u8> {
        let mut b = Vec::new();
        for (n, numbers) in picked.iter().enumerate() {
            b.extend([0x10, 0x90]);
            b.extend((numbers.len() as u16).to_le_bytes());
            b.extend(numbers.iter().flat_map(|x| x.to_le_bytes()));
            b.extend([1, 0]);
            b.extend((n as u32).to_le_bytes());
            b.extend([1, 0, 0, 0]);
            b.extend([0xff; 12]);
            b.extend([5, 0, 0, 0, 5, 0, 0, 0]);
        }
        b
    }

    #[test]
    fn outline_positions_can_be_written_out_of_order() {
        let b = outlines(&[&[12], &[27]]);
        let (first, second) = b.split_at(b.len() / 2);
        let reversed = [second, first].concat();
        assert_eq!(picked_outlines(&reversed, 0, reversed.len()), vec![vec![12], vec![27]]);
        // A missing first position does not turn a later outline into the first one.
        assert!(picked_outlines(second, 0, second.len()).is_empty());
    }

    #[test]
    fn outlines_picked_by_a_curve_go_with_the_regions() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.05, 0.0), (0.06, 0.0)];
        let record = [Record::choice(&[vec![(2, 2, 2, LEFT)]], &[], false), outlines(&[&[1], &[9]])].concat();
        let (_, boss) = with(&points, &crossed(1), &record, two);     // curve 9 is no longer in the sketch
        let one = |c: &str| vec![(c.to_string(), Some("inside"))];
        assert_eq!(boss.regions, Some(vec![one("c2"), one("c1")]));
        let (_, boss) = with(&points, &crossed(1), &outlines(&[&[1]]), two);
        assert_eq!(boss.regions, Some(vec![one("c1")]));
        let (_, boss) = with(&points, &crossed(1), &outlines(&[&[9]]), two);
        assert!(boss.regions.is_none() && !boss.regions_unread.is_empty());
        let (_, boss) = with(&points, &crossed(1), &outlines(&[&[1], &[2]]), two);      // all there is: no choice
        assert!(boss.regions.is_none() && boss.regions_unread.is_empty());
    }

    #[test]
    fn a_list_of_outlines_can_pick_the_whole_sketch() {
        let points = [(0.0, 0.0), (0.01, 0.0), (0.05, 0.0), (0.06, 0.0)];
        let declared = [&b"\xff\xff\x01\0\x09\0suObArray\x01\0\xff\xff\x01\0\x0f\0moSketchChain_c"[..], &b"\x10\x91\x01\0"[..]];
        for class in declared {
            let class = if class.len() > 4 { class.to_vec() } else { [class, &[0x12, 0x91]].concat() };
            for (kind, want) in [(1u8, region(&[("c1", "")])), (2, None)] {
                let mut list = outlines(&[&[1]]);
                list.splice(..2, [&[kind, 0], &class[..]].concat()); // (its class goes where the outline's was)
                let (_, boss) = with(&points, &crossed(1), &list, two);
                assert_eq!(boss.regions.map(|r| r.len()), want.map(|r| r.len()), "{kind}");
            }
            let mut list = outlines(&[&[1]]);
            list.splice(..2, [&[2, 0], &class[..]].concat());
            let picked = [Record::choice(&[vec![(2, 2, 2, LEFT)]], &[], false), list].concat();
            assert_eq!(with(&points, &crossed(1), &picked, two).1.regions, region(&[("c2", "inside")]));
        }
    }

    #[test]
    fn an_outline_picked_by_all_its_curves() {
        // two triangles; one is picked as a region, the other by its three curves
        let points = [(0.0, 0.0), (0.01, 0.0), (0.0, 0.01), (0.02, 0.0), (0.03, 0.0), (0.02, 0.01)];
        let curves: Vec<Vec<u8>> = [(1, 0, 1), (2, 1, 2), (3, 2, 0), (4, 3, 4), (5, 4, 5), (6, 5, 3)].iter()
            .map(|&(n, a, c)| drawn(n, a, c, None, 1, false, 1)).collect();
        let draw = |sk: &mut Sketch| sk.lines = vec![(1, 2), (2, 3), (3, 1), (4, 5), (5, 6), (6, 4)];
        let ring = |n: u32| vec![(n + 2, n + 1, n, LEFT), (n, n + 2, n + 1, LEFT), (n + 1, n, n + 2, LEFT)];
        let of = |regions: &Option<Vec<Region>>| regions.as_ref().map(|x| x.iter().map(|r| r.iter().map(|(c, _)| c.clone()).collect::<BTreeSet<_>>()).collect::<Vec<_>>());
        let set = |x: [&str; 3]| x.iter().map(|c| c.to_string()).collect::<BTreeSet<_>>();
        let (first, second) = (set(["l1", "l2", "l3"]), set(["l4", "l5", "l6"]));
        for (regions, picked, want) in [
            (vec![ring(1)], vec![5, 4, 6], Some(vec![first, second.clone()])),
            (vec![], vec![5, 4, 6], Some(vec![second])),
            (vec![ring(1)], vec![5, 4, 9], None),       // one of its curves is gone: not known what is left
        ] {
            let mut record = if regions.is_empty() { Vec::new() } else { Record::choice(&regions, &[], false) };
            record.extend(outlines(&[&picked]));
            let (_, boss) = with(&points, &curves, &record, draw);
            assert_eq!(of(&boss.regions), want);
            assert_eq!(boss.regions_unread.is_empty(), want.is_some());
        }
    }

    #[test]
    fn what_does_not_read_leaves_the_feature_as_it_was() {
        for (picked, cut) in [(vec![(9, 9, 9, LEFT)], 0), (vec![(1, 1, 1, LEFT)], 30), (vec![(2, 2, 1, LEFT)], 0)] {
            let (sk, boss) = part(&CROSSED, &crossed(1), &[picked], two, cut);
            assert!(boss.regions.is_none() && !boss.regions_unread.is_empty());
            assert!(sk.circles == vec![(1, 0.01), (3, 0.01)] && sk.problems.is_empty());
        }
        let (_, boss) = part(&CROSSED, &crossed(1), &[], two, 0);
        assert!(boss.regions.is_none() && boss.regions_unread.is_empty());
    }
}
