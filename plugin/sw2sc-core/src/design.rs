//! SolidCraft designs from the features read (port of the writer half of `sw2sc/features.py`:
//! `sketch_feature`, the constraints, loops, `extrude_feature`, `design` and `design_tail`).
//!
//! The rebuild check's choices travel as JSON values keyed like the Python's dicts: `choices`
//! holds each extrude's `[direction, operation]`, a revolve's `[axis index, sign]` and
//! `arcs:<sketch>` flips; `picks` (the Python's `fillets`) holds the rest (`flip:`, `hole:`,
//! `mirror:` … and a fillet's edges under its name).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use indexmap::IndexMap;
use serde_json::{json, Map, Value};

use crate::features::sketch::{select_sketch_loops, with_centres};
use crate::features::{ribs, Feature, Handle, Sketch, V3};
use crate::pyfmt::{g, repr, round};

#[path = "rounded_boss.rs"]
mod rounded_boss;
#[path = "imported_anchors.rs"]
pub(crate) mod imported_anchors;

pub type Choices = HashMap<String, Value>;

/// The rebuild check's picks: JSON values by key (as the Python's `fillets` dict), and the
/// assignments of SolidWorks faces earlier fillets left open (the Python's `fillets[""]`).
#[derive(Clone, Debug, Default)]
pub struct Picks {
    pub v: IndexMap<String, Value>,
    pub known: Option<std::rc::Rc<Vec<crate::fillets::Amap>>>,
}

impl Picks {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, k: &str) -> Option<&Value> {
        self.v.get(k)
    }

    /// A copy with `k` set.
    pub fn with(&self, k: &str, v: Value) -> Self {
        let mut p = self.clone();
        p.v.insert(k.to_string(), v);
        p
    }
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn key9(p: (f64, f64)) -> (i64, i64) {
    // Python's (round(x, 9), round(y, 9)) as a hashable key
    ((round(p.0, 9) * 1e9).round() as i64, (round(p.1, 9) * 1e9).round() as i64)
}

/// A SolidCraft parameter name for SolidWorks' `D1@Sketch2`: `Sketch2_D1`.
pub fn param_name(sketch: &str, dim: &str) -> String {
    let name: String = format!("{sketch}_{dim}").chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
    // (a name starting with a digit, a chamfer's `30x45°`, reads in an expression as a number
    // and a name after it)
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{name}")
    } else {
        name
    }
}

#[cfg(test)]
mod external_origin_tests {
    use super::*;
    use crate::features::sketch_text::{Segment, Text};

    #[test]
    fn stored_text_requires_a_unique_saved_placement_and_writes_a_frozen_link() {
        let text = Text {
            words: "R".into(), display_position: [0.5, 0.0, 0.0], mode: 1,
            font: Some("Example font".into()), height: Some(0.008), size_hint: Some(0),
            contours: vec![vec![Segment { kind: 1, points: vec![[0.0,0.0,0.0],[1.0,0.0,0.0]] }]],
        };
        let frame = (crate::features::FRONT, [0.0; 3]);
        let vertices = [[0.5,0.0,0.0], [1.5,0.0,0.0]];
        let mut sk = Sketch::new("S", 0);
        sk.planes = vec![(frame, "first".into()), (frame, "duplicate".into())];
        sk.texts = vec![text.clone()];
        let written = sketch_feature_with_saved_text(&mut sk, 1, false, &vertices);
        assert_eq!(written["sketch"]["links"][0]["kind"], "text");
        assert_eq!(written["sketch"]["links"][0]["frozen"], true);
        assert_eq!(written["sketch"]["curves"][0]["link"], "j1");

        let shifted = (crate::features::FRONT, [0.0, 1.0, 0.0]);
        sk.planes.push((shifted, "second placement".into()));
        let ambiguous_vertices = [vertices.as_slice(), &[[0.5,1.0,0.0],[1.5,1.0,0.0]]].concat();
        let fallback = sketch_feature_with_saved_text(&mut sk, 1, false, &ambiguous_vertices);
        assert!(fallback["sketch"].get("links").is_none());
    }

    #[test]
    fn external_origin_coincidence_uses_the_fixed_origin_and_omits_circle_radius_records() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(2, (0.0, 0.0)), (1, (0.003, 0.004)), (3, (0.0, 0.0))]);
        sk.point_order = vec![2, 1, 3];
        sk.raw_point_ids = vec![Some(2), Some(1), Some(3)];
        sk.point_flags.extend([(2, 1), (1, 0)]);
        sk.circles.push((2, 0.005));
        sk.circle_markers.insert(1);
        sk.origin_external = true;
        sk.relations.push(crate::features::Relation { kind: 9, groups: vec![vec![
            Handle { cls: "point".into(), id: 0 }, Handle { cls: "point".into(), id: 2 }
        ]] });
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        let sketch = &written["sketch"];
        assert_eq!(sketch["points"].as_array().unwrap().len(), 2);
        assert_eq!(sketch["curves"][0]["c"], 1);
        assert!(sketch["constraints"].as_array().unwrap().iter().any(|c|
            c["type"] == "coincident" && c["p"] == 1 && c["q"] == 0));

        sk.origin_external = false;
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(written["sketch"]["points"].as_array().unwrap().len(), 3);
        assert!(!written["sketch"]["constraints"].as_array().unwrap().iter().any(|c|
            c["type"] == "coincident" && (c["p"] == 0 || c["q"] == 0)));
        sk.origin_external = true;
        sk.point_flags.insert(3, 1);
        assert_eq!(external_origin_alias(&sk), None);
        sk.point_flags.shift_remove(&3);
        sk.point_flags.insert(1, 1);
        assert_eq!(sketch_feature(&mut sk, 1, true)["sketch"]["points"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn spline_points_are_remapped_and_referenced_samples_are_preserved() {
        let mut points = vec![json!({}); 7];
        let mut curves = vec![json!({"type":"spline","pts":[2,4,6]}), json!({"type":"line","a":3,"b":6})];
        let mut constraints = vec![json!({"type":"coincident","p":5,"q":2})];
        prune_circle_markers(&mut points, &mut curves, &mut constraints, &[1, 3, 5].into_iter().collect());
        assert_eq!(points.len(), 6);
        assert_eq!(curves[0]["pts"], json!([1,3,5]));
        assert_eq!(curves[1]["a"], 2);
        assert_eq!(curves[1]["b"], 5);
        assert_eq!(constraints[0]["p"], 4);
        assert_eq!(constraints[0]["q"], 1);

        let mut invalid = vec![json!({"type":"spline","pts":[1,99]})];
        let before = points.clone();
        prune_circle_markers(&mut points, &mut invalid, &mut [], &[1].into_iter().collect());
        assert_eq!(points, before);
        assert_eq!(invalid[0]["pts"], json!([1,99]));
    }

    #[test]
    fn pruning_radius_records_preserves_and_renumbers_referenced_points() {
        let mut points = vec![json!({}), json!({}), json!({}), json!({})];
        let mut curves = vec![json!({"type":"circle","c":3})];
        let mut constraints = vec![json!({"type":"coincident","p":2,"q":3})];
        prune_circle_markers(&mut points, &mut curves, &mut constraints, &[1, 2].into_iter().collect());
        assert_eq!(points.len(), 3);
        assert_eq!(curves[0]["c"], 2);
        assert_eq!(constraints[0]["p"], 1);
        assert_eq!(constraints[0]["q"], 2);
    }
}

#[cfg(test)]
mod record_position_tests {
    use super::*;
    use crate::features::{Dim, Relation};

    fn sketch(points: &[(u32, (f64, f64))], raw: &[Option<u32>], flagged: &[u32]) -> Sketch {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend(points.iter().copied());
        sk.raw_point_ids = raw.to_vec();
        sk.point_flags.extend(flagged.iter().map(|&p| (p, 0)));
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        sk
    }

    fn dim(name: &str, cls: &str, value: f64, handles: &[(&str, u32)]) -> Dim {
        Dim { name: name.into(), cls: cls.into(), value, handles: handles.iter().map(|&(c, id)| Handle { cls: c.into(), id }).collect() }
    }

    fn relation(kind: u32, handles: &[(&str, u32)]) -> Relation {
        Relation { kind, groups: vec![handles.iter().map(|&(c, id)| Handle { cls: c.into(), id }).collect()] }
    }

    /// param -> "type point... line"
    fn written(sk: &mut Sketch) -> (Value, BTreeMap<String, String>) {
        let doc = sketch_feature(sk, 1, true)["sketch"].clone();
        let mut by = BTreeMap::new();
        for c in doc["constraints"].as_array().unwrap() {
            let Some(param) = c["param"].as_str() else { continue };
            let mut text = c["type"].as_str().unwrap().to_string();
            for (k, table) in [("p", "points"), ("q", "points"), ("l", "curves")] {
                if let Some(n) = c[k].as_u64() { text += &format!(" {}", doc[table][n as usize]["id"].as_str().unwrap()); }
            }
            by.insert(param.to_string(), text);
        }
        (doc, by)
    }

    fn types(doc: &Value) -> Vec<&str> {
        doc["constraints"].as_array().unwrap().iter().map(|c| c["type"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_point_on_a_recorded_model_circle_keeps_its_incidence() {
        let mut sk = sketch(&[(1, (0.02, 0.01)), (2, (0.026, 0.01)), (3, (0.02, 0.016))],
                            &[Some(1), Some(2), Some(3)], &[1, 2, 3]);
        sk.record_circles = vec![Some((1, 2, true))];
        sk.relations = vec![relation(9, &[("point", 2), ("arc", 0)])];
        let (doc, _) = written(&mut sk);
        let circle = doc["curves"].as_array().unwrap().iter().position(|c| c["id"] == "c1").unwrap();
        assert_eq!(doc["curves"][circle]["construction"], true);
        assert!((doc["curves"][circle]["r"].as_f64().unwrap() - 6.0).abs() < 1e-9);
        let on: Vec<_> = doc["constraints"].as_array().unwrap().iter().filter(|c| c["type"] == "point_on_curve").collect();
        assert_eq!(on.len(), 2);
        assert!(on.iter().all(|c| c["c"] == circle));
        for id in ["p1", "p2"] {
            assert!(doc["points"].as_array().unwrap().iter().any(|p| p["id"] == id && p["fixed"] == true));
        }
        assert!(doc["points"].as_array().unwrap().iter().any(|p| p["id"] == "p3" && p["fixed"] == false));
        assert!(loops(&sk).is_empty());

        let grp = vec![Handle { cls: "point".into(), id: 2 }, Handle { cls: "arc".into(), id: 0 }];
        let index = [(1, 1), (2, 2), (3, 3)].into_iter().collect();
        let mut curves = doc["curves"].as_array().unwrap().clone();
        let count = curves.len();
        assert!(recorded_edge_circle_point(&mut sk, &index, &mut curves, &grp).is_some());
        assert_eq!(curves.len(), count); // reuse the same construction circle
        sk.points.insert(3, (0.02, 0.017));
        assert!(recorded_edge_circle_point(&mut sk, &index, &mut curves, &grp).is_none());
        sk.points.insert(3, (0.02, 0.016));
        sk.record_circles[0] = Some((1, 2, false));
        assert!(recorded_edge_circle_point(&mut sk, &index, &mut curves, &grp).is_none());
        sk.record_circles[0] = Some((1, 2, true));
        sk.curve_of.insert(("arc".into(), 0), "a1".into());
        assert!(recorded_edge_circle_point(&mut sk, &index, &mut curves, &grp).is_none());
    }

    /// A line and three free points; the records in between are not points of the sketch.
    fn row(first: f64, second: f64) -> Sketch {
        let mut sk = sketch(&[(1, (0.0, 0.0)), (2, (0.1, 0.0)), (3, (0.01, 0.03)), (4, (0.03, 0.03)), (5, (0.06, 0.08))],
                            &[None, Some(1), None, Some(2), None, Some(3), None, Some(4), None, Some(5)], &[1, 2, 3, 4, 5]);
        sk.lines = vec![(1, 2)];
        sk.curve_of.insert(("line".into(), 1), "l1".into());
        sk.dims = vec![dim("D1", "sgPntPntHorDist", first, &[("sgPointHandle", 5), ("sgPointHandle", 7)]),
                       dim("D2", "sgPntPntHorDist", second, &[("sgPointHandle", 5), ("sgPointHandle", 9)]),
                       dim("D3", "sgPntLineDist", 0.08, &[("sgPointHandle", 9), ("sgLineHandle", 0)])];
        sk
    }

    #[test]
    fn points_are_named_by_record_position_and_the_value_decides_the_axis() {
        let mut sk = row(0.02, 0.05);
        let (_, by) = written(&mut sk);
        assert!(sk.dims_skipped.is_empty());
        assert_eq!(by["S_D1"], "distance_x p3 p4");
        assert_eq!(by["S_D2"], "distance_x p3 p5");
        assert_eq!(by["S_D3"], "point_line_distance p5 l1");
        // .05 up, stored as a horizontal one
        let mut sk = row(0.02, 0.05);
        sk.points.insert(5, (0.09, 0.08));
        assert_eq!(written(&mut sk).1["S_D2"], "distance_y p3 p5");
        // .05 along and .05 up, stored as neither: not written
        let mut sk = row(0.02, 0.05);
        sk.dims[1].cls = "sgPntPntDist".into();
        assert!(!written(&mut sk).1.contains_key("S_D2"));
    }

    /// A plate's outline over a model edge, record 0, that ends in points no curve was read through.
    fn on_an_edge() -> Sketch {
        let mut sk = sketch(&[(1, (0.0, 0.02)), (2, (0.05, 0.02)), (3, (0.05, 0.04)), (4, (0.0, 0.04)), (5, (-0.03, 0.0)), (6, (0.08, 0.0))],
                            &[Some(5), Some(1), Some(2), Some(3), Some(4), Some(6)], &[1, 2, 3, 4, 5, 6]);
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
        for n in 1..5u16 { sk.curve_of.insert(("line".into(), n), format!("l{n}")); }
        sk.record_lines = std::iter::once(Some((5, 6, true, true))).chain(sk.lines.iter().map(|l| Some((l.0, l.1, false, false)))).collect();
        sk.relations = vec![relation(4, &[("line", 1)])];
        sk
    }

    #[test]
    fn a_distance_from_a_model_edge_is_measured_to_that_edge() {
        let fixed = |doc: &Value| doc["points"].as_array().unwrap().iter().filter(|p| p["fixed"] == true).map(|p| p["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        // both lines at .02 from the point named, or the line named: the record says which
        for d in [dim("D1", "sgPntLineDist", 0.02, &[("sgPointHandle", 1), ("sgLineHandle", 0)]),
                  dim("D1", "sgLLDist", 0.02, &[("sgLineHandle", 1), ("sgLineHandle", 0)])] {
            let mut sk = on_an_edge();
            sk.dims = vec![d];
            let (doc, by) = written(&mut sk);
            assert_eq!(by["S_D1"], "point_line_distance p1 l5");
            assert_eq!(fixed(&doc), ["origin", "p5", "p6"]);
            assert_eq!(doc["curves"][4]["construction"], true);
        }
        // a value it does not measure is not given to the neighbour a relation names
        let mut sk = on_an_edge();
        sk.points.insert(6, (0.08, 0.001));
        sk.dims = vec![dim("D1", "sgPntLineDist", 0.02, &[("sgPointHandle", 4), ("sgLineHandle", 0)])];
        let (doc, by) = written(&mut sk);
        assert!(by.is_empty());
        assert_eq!(fixed(&doc), ["origin"]);
        // where no relation names it, the shifted reading stands
        sk.relations.clear();
        assert_eq!(written(&mut sk).1["S_D1"], "point_line_distance p5 l1");
    }

    #[test]
    fn twice_the_distance_to_an_axis_is_a_diameter() {
        // a turned profile on its axis, which is record 0 as construction and record 4 as an outline
        let turned = |value: f64, axis: bool, cls: &str, first: (&str, u32)| {
            let mut sk = sketch(&[(1, (0.0, 0.0)), (2, (0.1, 0.0)), (3, (0.1, 0.04)), (4, (0.0, 0.04))], &[Some(1), Some(2), Some(3), Some(4)], &[1, 2, 3, 4]);
            sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
            for (n, l) in [(1u16, "l2"), (2, "l3"), (3, "l4"), (4, "l1")] { sk.curve_of.insert(("line".into(), n), l.into()); }
            sk.record_lines = [(1, 2, false, axis), (2, 3, false, false), (3, 4, false, false), (4, 1, false, false), (1, 2, false, false)].map(Some).to_vec();
            sk.relations = vec![relation(4, &[("line", 2)])];
            sk.dims = vec![dim("D1", cls, value, &[first, ("sgLineHandle", 0)])];
            sk
        };
        for (cls, first, point) in [("sgLLDist", ("sgLineHandle", 2), "p3"), ("sgPntLineDist", ("sgPointHandle", 3), "p4")] {
            let to_axis = format!("point_line_distance {point} l1");
            let mut sk = turned(0.08, true, cls, first);
            let (doc, by) = written(&mut sk);
            assert_eq!((by.len(), by["S_D1_radial"].as_str()), (1, to_axis.as_str()));
            assert_eq!(doc["constraints"].as_array().unwrap().iter().find(|c| c.get("param").is_some()).unwrap()["value"], 40.0);
            assert_eq!(sk.params.iter().map(|p| p["expr"].as_str().unwrap()).collect::<Vec<_>>(), ["80.0", "S_D1 / 2"]);
            // once the distance is no diameter
            let by = written(&mut turned(0.04, true, cls, first)).1;
            assert_eq!((by.len(), by["S_D1"].as_str()), (1, to_axis.as_str()));
            // twice it is nothing where the line is no axis
            assert!(written(&mut turned(0.08, false, cls, first)).1.is_empty());
        }
    }

    #[test]
    fn a_reading_its_last_record_proves_comes_before_any_search() {
        let mut sk = row(0.02, 0.05);
        sk.measured = vec![sk.dims[1].clone()];
        sk.dims[1].cls = "sgPntPntDist".into();      // .05 along and .05 up, stored as neither
        assert_eq!(written(&mut sk).1["S_D2"], "distance_x p3 p5");
        assert!(sk.dims_skipped.is_empty());
        // a distance to a line, among more that measure something else
        let mut sk = on_an_edge();
        let d = |name, value| dim(name, "sgLLDist", value, &[("sgLineHandle", 1), ("sgLineHandle", 0)]);
        sk.dims = vec![d("D1", 0.02), d("D2", 0.07), d("D3", 0.07)];
        assert_eq!(written(&mut sk).1["S_D1"], "point_line_distance p1 l3");      // another as far off
        sk.measured = vec![sk.dims[0].clone()];
        let by = written(&mut sk).1;
        assert_eq!((by.len(), by["S_D1"].as_str()), (1, "point_line_distance p1 l5"));
        assert_eq!(sk.dims_skipped, ["D2 (sgLLDist)", "D3 (sgLLDist)"]);
    }

    #[test]
    fn a_dimension_its_own_curve_record_does_not_fit_is_still_read() {
        let mut sk = row(0.02, 0.05);
        sk.srec_geom.insert(("line".into(), 0), (1, 3, None));
        assert_eq!(written(&mut sk).1["S_D3"], "point_line_distance p5 l1");
        assert!(sk.dims_skipped.is_empty());
    }

    #[test]
    fn equal_distances_count_where_every_other_step_measures_wrong() {
        // after a first upright line, rungs 45 apart with a slanted line between each two
        let points: Vec<_> = (0..6).flat_map(|i| {
            let y = 0.045 * i as f64;
            [(2 * i + 1, (0.0, y)), (2 * i + 2, (0.1, y))]
        }).collect();
        let ids: Vec<u32> = points.iter().map(|p| p.0).collect();
        let raw: Vec<_> = ids.iter().copied().map(Some).collect();
        let mut sk = sketch(&points, &raw, &ids);
        sk.lines = vec![(1, 3), (2, 3), (3, 4), (4, 5), (5, 6), (6, 7), (7, 8)];
        sk.curve_of.extend((1..=7u16).map(|i| (("line".to_string(), i), format!("l{i}"))));
        sk.dims = vec![dim("D1", "sgLLDist", 0.045, &[("sgLineHandle", 2), ("sgLineHandle", 4)]),
                       dim("D2", "sgLLDist", 0.045, &[("sgLineHandle", 4), ("sgLineHandle", 6)])];
        assert_eq!(written(&mut sk).1.len(), 2);
        // the first line level too, so that one step back fits as well, or only one of them
        sk.lines[0] = (1, 2);
        assert!(written(&mut sk).1.is_empty());
        sk.lines[0] = (1, 3);
        sk.dims.pop();
        assert!(written(&mut sk).1.is_empty());
    }

    #[test]
    fn a_reference_point_kept_elsewhere_is_the_origin_its_distances_measure_from() {
        let make = || {
            let mut sk = sketch(&[(1, (0.04, 0.01)), (2, (0.04, 0.09)), (3, (0.04, 0.07)), (4, (0.09, 0.07)), (5, (-0.017, 0.083))],
                                &[Some(1), Some(2), Some(3), Some(4), Some(5)], &[1, 2, 3, 4]);
            sk.lines = vec![(1, 2), (3, 4)];
            sk.curve_of.extend([(("line".to_string(), 0), "l1".to_string()), (("line".to_string(), 1), "l2".to_string())]);
            sk.origin_external = true;
            sk.dims = vec![dim("D1", "sgPntLineDist", 0.04, &[("sgPointHandle", 4), ("sgLineHandle", 0)]),
                           dim("D2", "sgPntLineDist", 0.07, &[("sgPointHandle", 4), ("sgLineHandle", 1)])];
            sk
        };
        let mut sk = make();
        let (_, by) = written(&mut sk);
        assert_eq!((by["S_D1"].as_str(), by["S_D2"].as_str()), ("point_line_distance origin l1", "point_line_distance origin l2"));
        let place = |sk: &mut Sketch| { written(sk); sk.points[&5] };
        // one distance, one that contradicts, no declared origin: its place stands
        let mut sk = make();
        sk.dims.pop();
        assert_eq!(place(&mut sk), (-0.017, 0.083));
        let mut sk = make();
        sk.dims[1].value = 0.0701;
        assert_eq!(place(&mut sk), (-0.017, 0.083));
        let mut sk = make();
        sk.origin_external = false;
        assert_eq!(place(&mut sk), (-0.017, 0.083));
    }

    #[test]
    fn the_numbering_needs_two_values_and_no_contradiction() {
        let mut sk = row(0.02, 0.0512);
        written(&mut sk);
        assert_eq!(sk.dims_skipped, ["D2 (sgPntPntHorDist)", "D3 (sgPntLineDist)"]);
        let mut sk = row(0.02, 0.05);
        sk.dims.drain(..2);
        assert!(written(&mut sk).1.is_empty());
        assert_eq!(sk.dims_skipped, ["D3 (sgPntLineDist)"]);
    }

    #[test]
    fn a_reference_point_is_held_and_at_the_origin_is_the_origin() {
        let ids = |sk: &mut Sketch| -> Vec<(String, bool)> {
            written(sk).0["points"].as_array().unwrap().iter()
                .map(|p| (p["id"].as_str().unwrap().to_string(), p["fixed"].as_bool().unwrap())).collect()
        };
        let raw = [Some(1), Some(2), Some(3)];
        let mut sk = sketch(&[(1, (0.01, 0.02)), (2, (0.03, 0.02)), (3, (0.05, -0.04))], &raw, &[1, 2]);
        assert_eq!(ids(&mut sk)[1..], [("p1".into(), false), ("p2".into(), false), ("p3".into(), true)]);
        sk.raw_point_ids.pop();
        assert_eq!(ids(&mut sk)[3], ("p3".into(), false));
        let mut sk = sketch(&[(1, (0.01, 0.02)), (2, (0.03, 0.02)), (3, (0.0, 0.0))], &raw, &[1, 2]);
        assert_eq!(ids(&mut sk).len(), 4);
        sk.origin_external = true;
        assert_eq!(ids(&mut sk).len(), 3);
    }

    #[test]
    fn an_angle_stored_under_a_distance_class_is_an_angle() {
        let a = 35f64.to_radians();
        let mut sk = sketch(&[(1, (0.0, 0.0)), (2, (0.1, 0.0)), (3, (0.1 * a.cos(), 0.1 * a.sin()))], &[Some(1), Some(2), Some(3)], &[1, 2, 3]);
        sk.lines = vec![(1, 2), (1, 3)];
        sk.curve_of.extend([(("line".to_string(), 1), "l1".to_string()), (("line".to_string(), 2), "l2".to_string())]);
        sk.dims = vec![dim("D1", "sgLLDist", a, &[("sgLineHandle", 1), ("sgLineHandle", 2)])];
        assert_eq!(types(&written(&mut sk).0), ["angle"]);
        assert_eq!(sk.params[0]["expr"], "35.0 deg");
        sk.dims[0].value = a + 1e-6;
        assert!(types(&written(&mut sk).0).is_empty());
    }

    #[test]
    fn a_relation_follows_the_established_point_numbering() {
        let mut sk = row(0.02, 0.03);
        sk.points.insert(3, (0.01, 0.0));
        sk.points.insert(5, (0.06, 0.0));
        sk.dims = vec![dim("D1", "sgPntPntHorDist", 0.02, &[("sgPointHandle", 5), ("sgPointHandle", 7)]),
                       dim("D2", "sgPntPntHorDist", 0.03, &[("sgPointHandle", 7), ("sgPointHandle", 9)])];
        sk.relations = vec![relation(9, &[("point", 5), ("line", 1)])];
        let doc = written(&mut sk).0;
        let on: Vec<_> = doc["constraints"].as_array().unwrap().iter().filter(|c| c["type"] == "point_on_curve")
            .map(|c| doc["points"][c["p"].as_u64().unwrap() as usize]["id"].clone()).collect();
        assert_eq!(on, ["p3"]);
    }

    #[test]
    fn a_handle_naming_no_curve_read_is_not_given_the_next_one() {
        // line 19 was not read; line 20 happens to be vertical
        let level = |n: u32| {
            let mut points = Vec::new();
            for i in 0..n {
                let y = 0.01 * i as f64;
                points.extend([(2 * i + 1, (0.0, y)), (2 * i + 2, (0.02 + 0.001 * i as f64, y))]);
            }
            points.extend([(21, (0.5, 0.0)), (22, (0.5, 0.1))]);
            let ids: Vec<u32> = points.iter().map(|p| p.0).collect();
            let raw: Vec<Option<u32>> = ids.iter().copied().map(Some).collect();
            let mut sk = sketch(&points, &raw, &ids);
            for i in 0..n {
                sk.lines.push((2 * i + 1, 2 * i + 2));
                sk.curve_of.insert(("line".into(), i as u16 + 1), format!("l{}", i + 1));
                sk.relations.push(relation(4, &[("line", i + 1)]));
            }
            sk.lines.push((21, 22));
            sk.curve_of.insert(("line".into(), 20), format!("l{}", n + 1));
            sk.relations.push(relation(5, &[("line", 19)]));
            sk
        };
        let mut sk = level(6);
        assert_eq!(types(&written(&mut sk).0), ["horizontal"; 6]);
        assert_eq!((sk.relations_written, sk.relations_skipped), (6, 1));
        let mut sk = level(2);
        assert_eq!(types(&written(&mut sk).0), ["horizontal", "horizontal", "vertical"]);
    }

    #[test]
    fn the_gap_between_two_circles_holds_the_one_on_a_model_edge() {
        for edge in [true, false] {
            let points = [(1, (0.02, 0.01)), (2, (0.06, 0.01)), (3, (0.02, 0.01)), (4, (0.02, 0.06))];
            let mut sk = sketch(&points, &[Some(1), Some(2), Some(3), Some(4)], &[1, 2, 3, 4]);
            sk.circles = vec![(1, 0.04)];
            if !edge { sk.circles.push((3, 0.05)); }
            sk.record_circles = vec![Some((1, 2, false)), Some((3, 4, edge))];
            sk.dims = vec![dim("D1", "sgPntPntDist", 0.01, &[("sgArcHandle", 0), ("sgArcHandle", 1)])];
            sk.measured = sk.dims.clone();
            let doc = written(&mut sk).0;
            assert!(sk.dims_skipped.is_empty());
            let gap = doc["constraints"].as_array().unwrap().iter().find(|c| c["param"] == "S_D1").unwrap();
            assert_eq!(gap["type"], "circle_circle_distance");
            assert_eq!((&gap["a"], &gap["b"], &gap["circles"], &gap["value"]), (&json!(0), &json!(1), &json!("nested"), &json!(10.0)));
            let fixed: Vec<&str> = doc["points"].as_array().unwrap().iter().filter(|p| p["fixed"] == true).map(|p| p["id"].as_str().unwrap()).collect();
            let on = types(&doc).iter().filter(|t| **t == "point_on_curve").count();
            assert_eq!((fixed, on), if edge { (vec!["origin", "p3", "p4"], 1) } else { (vec!["origin"], 0) });
            assert_eq!(doc["curves"][1]["construction"], edge);
            // written again, no second circle on the edge
            assert_eq!(written(&mut sk).0["curves"].as_array().unwrap().len(), 2);
        }
    }

    /// Two seeds, a big and a small circle, and their copies about a point of the sketch.
    fn around(count: u32, turn: f64) -> Sketch {
        let mut points = vec![(1, (0.01, 0.02))];
        let mut circles = Vec::new();
        for i in 0..count {
            for (k, r, at, radius) in [(0, 0.06f64, 0.3f64, 0.004), (1, 0.05, 0.7, 0.002)] {
                let (id, t) = (2 * i + k + 2, at + i as f64 * turn);
                points.push((id, (0.01 + r * t.cos(), 0.02 + r * t.sin())));
                circles.push((id, radius));
            }
        }
        let mut sk = sketch(&points, &[], &points.iter().map(|p| p.0).collect::<Vec<_>>());
        sk.circles = circles;
        for n in 0..2 * count { sk.curve_of.insert(("arc".into(), n as u16), format!("c{}", n + 1)); }
        for i in 1..count { for k in 0..2 { sk.relations.push(relation(57, &[("arc", k), ("arc", 2 * i + k)])); } }
        for k in 0..2 { sk.relations.push(relation(57, &[("arc", 2 * count - 2 + k), ("arc", 2 + k)])); }
        sk.counts.insert("D2".into(), count);
        sk
    }

    #[test]
    fn a_sketch_pattern_keeps_its_number_of_copies() {
        let turn = std::f64::consts::PI / 3.0;
        for reversed in [false, true] {
            let mut sk = around(6, if reversed { -turn } else { turn });
            let doc = written(&mut sk).0;
            let pattern = &doc["patterns"][0];
            assert_eq!(pattern["entities"], json!(["c1", "c2"]));
            assert_eq!(pattern["kind"], json!({"type": "circular", "center": "p1", "count": 6, "angle": 360.0, "alignment": "right", "reversed": reversed}));
            let instances = pattern["instances"].as_array().unwrap();
            assert_eq!(instances.iter().map(|i| i["curves"].clone()).collect::<Vec<_>>(),
                       (1..6).map(|i| json!([format!("c{}", 2 * i + 1), format!("c{}", 2 * i + 2)])).collect::<Vec<_>>());
            assert_eq!(instances[0]["points"], json!([["p2", "p4"], ["p3", "p5"]]));
            let kinds = types(&doc);
            assert_eq!(["equal", "pattern_point", "pattern_radius"].map(|t| kinds.iter().filter(|k| **k == t).count()), [0, 10, 10]);
            assert!(doc["constraints"].as_array().unwrap().iter().enumerate().all(|(n, c)| c["id"] == format!("k{}", n + 1)));
            assert_eq!(sk.params, [json!({"name": "S_D2", "expr": "6", "model": true, "unit": ""})]);
            assert_eq!((&pattern["count_expression"], &doc["counters"]["pat"]), (&json!("S_D2"), &json!(1)));
        }
        // nothing the records do not bear out: uneven steps, another number, another size, no centre
        let mut cases = vec![around(6, 0.9), around(6, turn), around(6, turn), around(6, turn)];
        cases[1].counts.insert("D2".into(), 7);
        cases[2].circles[5].1 = 0.003;
        cases[3].points.shift_remove(&1);
        for sk in &mut cases {
            let doc = written(sk).0;
            assert!(doc.get("patterns").is_none() && sk.params.is_empty());
        }
    }

    /// Spokes about one point, with the file numbering its lines from 0 and the sketch from 1.
    #[test]
    fn a_sketch_pattern_of_spokes_keeps_its_number_of_copies() {
        let turn = std::f64::consts::PI / 3.0;
        let mut points = vec![(1, (0.0, 0.0))];
        points.extend((0..6).map(|i| (i + 2, (0.02 * (i as f64 * turn).cos(), 0.02 * (i as f64 * turn).sin()))));
        let mut sk = sketch(&points, &[], &points.iter().map(|p| p.0).collect::<Vec<_>>());
        sk.lines = (0..6).map(|i| (1, i + 2)).collect();
        sk.construction = (0..6).collect();
        for n in 1..=6u16 { sk.curve_of.insert(("line".into(), n), format!("l{n}")); }
        for i in 1..6 { sk.relations.push(relation(57, &[("line", 0), ("line", i)])); }
        sk.counts.insert("D2".into(), 6);
        let doc = written(&mut sk).0;
        assert_eq!(doc["patterns"][0]["kind"]["count"], 6);
        assert_eq!(doc["patterns"][0]["instances"].as_array().unwrap().len(), 5);
        assert_eq!(types(&doc).iter().filter(|t| **t == "pattern_point").count(), 5);
    }

    /// Two curves that share no point, each with a number of its own, make two patterns.
    #[test]
    fn patterns_with_the_same_number_are_told_apart_by_their_curves() {
        let mut sk = around(6, std::f64::consts::PI / 3.0);
        sk.counts.insert("D3".into(), 6);
        let doc = written(&mut sk).0;
        let got: Vec<_> = doc["patterns"].as_array().unwrap().iter().map(|p| (p["entities"].clone(), p["count_expression"].clone())).collect();
        assert_eq!(got, [(json!(["c1"]), json!("S_D2")), (json!(["c2"]), json!("S_D3"))]);
        for p in doc["patterns"].as_array().unwrap() {
            for i in p["instances"].as_array().unwrap() {
                for k in i["constraints"].as_array().unwrap() {
                    let c = doc["constraints"].as_array().unwrap().iter().find(|c| c["id"] == *k).unwrap();
                    assert!(c["type"].as_str().unwrap().starts_with("pattern_"));
                }
            }
        }
    }

    /// Two rows of circles 10 mm apart, each with a number and a spacing dimension.
    #[test]
    fn a_straight_sketch_pattern_keeps_its_number_and_spacing() {
        let mut points = Vec::new();
        for (row, x) in [(0u32, 0.02f64), (1, 0.05)] {
            for i in 0..4u32 {
                points.push((4 * row + i + 1, (x, if row == 0 { 0.01 } else { -0.01 } * (i + 1) as f64)));
            }
        }
        let ids: Vec<u32> = points.iter().map(|p| p.0).collect();
        let raw: Vec<Option<u32>> = ids.iter().copied().map(Some).collect();
        let mut sk = sketch(&points, &raw, &ids);
        sk.circles = ids.iter().map(|&i| (i, 0.002)).collect();
        for n in 0..8 { sk.curve_of.insert(("arc".into(), n as u16), format!("c{}", n + 1)); }
        // the copies listed out of order
        for k in [0, 4] { for i in [2, 1, 3] { sk.relations.push(relation(57, &[("arc", k), ("arc", k + i)])); } }
        sk.counts.extend([("D1".into(), 4), ("D3".into(), 4)]);
        sk.dims = vec![dim("D2", "sgPntPntDist", 0.01, &[("sgPointHandle", 0), ("sgPointHandle", 1)]),
                       dim("D4", "sgPntPntDist", 0.01, &[("sgPointHandle", 4), ("sgPointHandle", 5)])];
        sk.measured = sk.dims.clone();
        let doc = written(&mut sk).0;
        let patterns = doc["patterns"].as_array().unwrap();
        assert_eq!(patterns.len(), 2);
        for (p, (seed, name, dir)) in patterns.iter().zip([("c1", "S_D1", 1.0), ("c5", "S_D3", -1.0)]) {
            assert_eq!((&p["entities"], &p["expressions"]["count"]), (&json!([seed]), &json!(name)));
            assert_eq!((&p["kind"]["type"], &p["kind"]["count"], &p["kind"]["spacing"], &p["kind"]["dir"]),
                       (&json!("rectangular"), &json!(4), &json!(10.0), &json!([0.0, dir])));
        }
        let cons = doc["constraints"].as_array().unwrap();
        let spacing: Vec<_> = cons.iter().filter(|c| c["type"] == "pattern_spacing").map(|c| (c["pattern"].clone(), c["param"].clone())).collect();
        assert_eq!(spacing, [(json!("pat1"), json!("S_D2")), (json!("pat2"), json!("S_D4"))]);
        assert!(cons.iter().all(|c| c["type"] != "distance"));
        assert_eq!(cons.iter().filter(|c| c["type"] == "pattern_point").count(), 6);
    }

    #[test]
    fn a_whole_pattern_is_extruded_as_the_area_drawn() {
        let profile = |mut sk: Sketch, from: usize| {
            let mut out = vec![sketch_feature(&mut sk, 1, true), json!({"id": 2, "type": "extrude", "sketch": 1,
                "profiles": {"type": "curves", "loops": (from..13).map(|n| vec![format!("c{n}")]).collect::<Vec<_>>()}})];
            patterned_profiles(&mut out);
            out[1]["profiles"]["type"].as_str().unwrap().to_string()
        };
        let whole = || around(6, std::f64::consts::PI / 3.0);
        assert_eq!(profile(whole(), 1), "drawn_material");
        assert_eq!(profile(whole(), 2), "curves");      // not all of it
        let mut sk = whole();
        for c in &mut sk.circles { c.1 *= 10.0; }       // they overlap
        assert_eq!(profile(sk, 1), "curves");
        let mut sk = whole();
        sk.counts.clear();                              // no pattern
        assert_eq!(profile(sk, 1), "curves");
    }
}

#[cfg(test)]
mod rib_wall_tests {
    use super::*;

    #[test]
    fn a_rib_of_separate_lines_is_a_web_of_walls() {
        let mut prof = Feature::new("sketch", "Sketch1", 0, "test");
        let mut sk = Sketch::new("Sketch1", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.04, 0.0)), (3, (0.0, 0.02)), (4, (0.04, 0.02))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        prof.sketch = Some(sk);
        let mut rib = Feature::new("rib", "Rib1", 0, "moRib_c");
        rib.profile = Some("Sketch1".into());
        rib.thin_mm = Some(6.0);
        let write = |rib: &Feature| {
            let d = design("part", &mut [prof.clone(), rib.clone()], &Choices::new(), &HashMap::new(), true, &Picks::new(), None);
            d["features"].as_array().unwrap().iter().find(|g| g["type"] == "rib").unwrap().clone()
        };
        let plain = write(&rib);
        assert!(plain.get("web").is_none());
        rib.rib_walls = vec!["l1".into(), "l2".into()];
        let web = write(&rib);
        assert_eq!((&web["curves"], &web["web"]), (&json!(["l1", "l2"]), &json!(true)));
        // nothing else differs
        let mut rest = web.clone();
        rest.as_object_mut().unwrap().remove("web");
        rest["curves"] = plain["curves"].clone();
        assert_eq!(rest, plain);
    }
}

#[cfg(test)]
mod param_name_tests {
    #[test]
    fn a_name_starting_with_a_digit_is_still_a_name() {
        assert_eq!(super::param_name("30x45°", "D1"), "_30x45__D1");
        assert_eq!(super::param_name("Sketch1", "D2"), "Sketch1_D2");
    }
}

/// A JSON [x, y, z] (0 where missing).
fn v3_of(v: &Value) -> [f64; 3] {
    [0, 1, 2].map(|k| v.get(k).and_then(Value::as_f64).unwrap_or(0.0))
}

/// Whether arc `n` is construction (marked as read, or added as construction from a curve
/// record).
fn construction_arc(sk: &Sketch, n: usize) -> bool {
    sk.arc_construction.contains(&n) || sk.construction_arcs.contains(&n)
}

/// The points standing for something outside the sketch (a model vertex, the origin). Such a
/// record names the other object where a point drawn in the sketch has its flags, so it is known
/// by its place among the point records and has no flag. The sketch cannot move it.
fn reference_points(sk: &Sketch) -> HashSet<u32> {
    sk.raw_point_ids.iter().flatten().copied()
        .filter(|id| sk.points.contains_key(id) && !sk.point_flags.contains_key(id)).collect()
}

/// Where the one point of outside geometry lies, when it is off the sketch's origin and a circle
/// is centred on it. (Lines ending on it are no sign: each plane tried costs the search its time.)
pub fn displaced_origin(sk: &Sketch) -> Option<(f64, f64)> {
    let refs: Vec<u32> = reference_points(sk).into_iter().collect();
    let [pid] = refs[..] else { return None };
    let (x, y) = sk.points[&pid];
    let mut drawn = sk.circles.iter().map(|&(c, _)| c);
    let on = |id: u32| id != pid && sk.points.get(&id).is_some_and(|p| (p.0 - x).abs().max((p.1 - y).abs()) < 1e-9);
    (x.abs().max(y.abs()) > 1e-9 && drawn.any(on)).then_some((x, y))
}

/// Put the point standing for the model's origin at the origin. Its record can keep another
/// place. It is the origin where the sketch declares it, no other point stands for outside
/// geometry, and two or more distances of different values that name the point by record position
/// all measure exactly from the origin and none from the place kept.
fn settle_origin(sk: &mut Sketch) {
    let refs: Vec<u32> = reference_points(sk).into_iter().collect();
    let [pid] = refs[..] else { return };
    let (x, y) = sk.points[&pid];
    let drawn = sk.lines.iter().any(|&(a, b)| a == pid || b == pid)
        || sk.arcs.iter().any(|&(a, b, c)| [a, b, c].contains(&pid))
        || sk.circles.iter().any(|&(c, _)| c == pid);
    if !sk.origin_external || drawn || x.abs().max(y.abs()) < 1e-9 { return; }
    let Some(h) = sk.raw_point_ids.iter().position(|id| *id == Some(pid)) else { return };
    let mut kept = sk.points.clone();
    kept.entry(0).or_insert((0.0, 0.0));
    let mut moved = kept.clone();
    moved.insert(pid, (0.0, 0.0));
    let mut values = HashSet::new();
    for d in &sk.dims {
        if !DISTANCES.contains(&d.cls.as_str()) || !d.value.is_finite() || d.value.abs() < 1e-9
            || !d.handles.iter().any(|t| t.cls == "sgPointHandle" && t.id as usize == h) { continue; }
        let Some(got) = record_operands(sk, &moved, d, 0, true) else { continue };
        if measured_class(sk, &moved, &d.cls, d.value, &got).is_none_or(|k| k.is_empty())
            || measured_class(sk, &kept, &d.cls, d.value, &got).is_some() { return; }
        values.insert((d.value.abs() * 1e9).round() as i64);
    }
    if values.len() > 1 { sk.points.insert(pid, (0.0, 0.0)); }
}

/// The point standing for the model's origin: the one reference point lying there, or else a
/// detached point for which the relation and both record orders agree.
fn external_origin_alias(sk: &Sketch) -> Option<u32> {
    if !sk.origin_external { return None; }
    let here: Vec<u32> = reference_points(sk).into_iter()
        .filter(|id| { let (x, y) = sk.points[id]; x.abs() < 1e-12 && y.abs() < 1e-12 }).collect();
    if let [only] = here[..] { return Some(only); }
    let mut geometry: HashSet<u32> = sk.lines.iter().flat_map(|&(a, b)| [a, b]).collect();
    geometry.extend(sk.arcs.iter().flat_map(|&(a, b, c)| [a, b, c]));
    geometry.extend(sk.circles.iter().map(|&(c, _)| c));
    geometry.extend(sk.ellipses.iter().flat_map(|&(c, m, _)| [c, m]));
    geometry.extend(sk.conics.iter().flat_map(|&(a, b, c, _)| [a, b, c]));
    geometry.extend(sk.splines.iter().flatten().copied());
    geometry.extend(sk.circle_markers.iter().copied());
    let at_origin = |id: u32| sk.points.get(&id).is_some_and(|&(x, y)| x.abs() < 1e-12 && y.abs() < 1e-12);
    let mut aliases = HashSet::new();
    for r in sk.relations.iter().filter(|r| r.kind == 9) {
        for g in &r.groups {
            if g.len() != 2 || g.iter().any(|h| h.cls != "point") { continue; }
            let ids: Option<Vec<u32>> = g.iter().map(|h| {
                let raw = sk.raw_point_ids.get(h.id as usize).copied().flatten()?;
                (sk.point_order.get(h.id as usize) == Some(&raw)).then_some(raw)
            }).collect();
            let Some(ids) = ids else { continue };
            for (a, b) in [(ids[0], ids[1]), (ids[1], ids[0])] {
                if a != b && at_origin(a) && at_origin(b) && !geometry.contains(&a)
                    && geometry.contains(&b) && sk.point_flags.get(&a).copied().unwrap_or(0) == 0 {
                    aliases.insert(a);
                }
            }
        }
    }
    (aliases.len() == 1).then(|| *aliases.iter().next().unwrap())
}

/// Radius records and spline interpolation samples are not separate sketch
/// points unless a written curve or constraint uses them.
fn prune_circle_markers(pts: &mut Vec<Value>, curves: &mut [Value], cons: &mut [Value], markers: &HashSet<usize>) {
    if markers.is_empty() { return; }
    let fields = |c: &Value| -> Option<&'static [&'static str]> {
        match c["type"].as_str()? {
            "line" => Some(&["a", "b"]),
            "arc" => Some(&["a", "b", "c"]),
            "circle" => Some(&["c"]),
            "ellipse" => Some(&["c", "m"]),
            "conic" => Some(&["a", "b", "apex"]),
            "spline" => Some(&[]),
            _ => None,
        }
    };
    let mut used = HashSet::new();
    for c in curves.iter() {
        let Some(keys) = fields(c) else { return };
        if c["type"] == "spline" {
            let Some(ids) = c["pts"].as_array() else { return };
            for id in ids {
                let Some(i) = id.as_u64() else { return };
                if i as usize >= pts.len() { return; }
                used.insert(i as usize);
            }
        }
        for &key in keys {
            let Some(i) = c[key].as_u64() else { return };
            if i as usize >= pts.len() { return; }
            used.insert(i as usize);
        }
    }
    for c in cons.iter() {
        for key in ["p", "q"] {
            if let Some(i) = c[key].as_u64() {
                if i as usize >= pts.len() { return; }
                used.insert(i as usize);
            }
        }
        if let Some(i) = c["center"].as_u64() { used.insert(i as usize); }
    }
    let remove: HashSet<usize> = markers.difference(&used).copied().filter(|i| *i != 0).collect();
    if remove.is_empty() { return; }
    let mut remap = vec![0usize; pts.len()];
    let mut next = 0;
    for (i, target) in remap.iter_mut().enumerate() {
        if !remove.contains(&i) { *target = next; next += 1; }
    }
    let mut i = 0;
    pts.retain(|_| { let keep = !remove.contains(&i); i += 1; keep });
    for c in curves {
        if c["type"] == "spline" {
            for id in c["pts"].as_array_mut().unwrap() {
                *id = json!(remap[id.as_u64().unwrap() as usize]);
            }
        }
        for &key in fields(c).unwrap() {
            let old = c[key].as_u64().unwrap() as usize;
            c[key] = json!(remap[old]);
        }
    }
    for c in cons {
        for key in ["p", "q", "center"] {
            if let Some(old) = c[key].as_u64() { c[key] = json!(remap[old as usize]); }
        }
    }
}

/// A SolidCraft sketch feature: the sketch on a custom plane (origin, x and y directions in
/// model space, mm), its points and curves. Sets the sketch's params, offsets, skips.
fn retain_sketch_dimensions(feature: &mut Value) {
    let Some(cons) = feature["sketch"]["constraints"].as_array_mut() else { return };
    cons.retain(|c| c.get("param").and_then(Value::as_str).is_some());
    for (i, c) in cons.iter_mut().enumerate() {
        c["id"] = json!(format!("k{}", i + 1));
    }
    let count = cons.len();
    feature["sketch"]["counters"]["k"] = json!(count);
}

pub fn sketch_feature(sk: &mut Sketch, fid: i64, constraints: bool) -> Value {
    if let Some(frame) = sk.saved_text_plane {
        if let Some(i) = sk.planes.iter().position(|(p, _)| crate::features::same_frame(p, &frame)) {
            sk.choice = i;
        }
    }
    sk.ensure_implicit_origin();
    settle_origin(sk);
    let ([x, y, _n], t) = sk.plane().expect("a sketch with a plane");
    let mut pts: Vec<Value> = vec![json!({"fixed": true, "id": "origin", "pos": [0.0, 0.0]})];
    let mut index: IndexMap<u32, usize> = IndexMap::new();
    let points = sk.points.clone();
    let reference = reference_points(sk);
    let fixed_points = sk.fixed_points.clone();
    let origin_pid = sk.origin_point();
    let origin_alias = external_origin_alias(sk);
    let pt = |pid: u32, pts: &mut Vec<Value>, index: &mut IndexMap<u32, usize>| -> usize {
        if let Some(&i) = index.get(&pid) {
            return i;
        }
        let (u, v) = points[&pid];
        if (pid == 0 || Some(pid) == origin_pid || Some(pid) == origin_alias) && u.abs() < 1e-12 && v.abs() < 1e-12 {
            // the sketch origin (SolidWorks' point 1, or 2 where its ids start later; 0 where
            // recovery names it without a record): SolidCraft's fixed origin
            index.insert(pid, 0);
            return 0;
        }
        let i = pts.len();
        index.insert(pid, i);
        pts.push(json!({"fixed": fixed_points.contains(&pid) || reference.contains(&pid), "id": format!("p{pid}"), "pos": [u * 1000.0, v * 1000.0]}));
        i
    };
    let mut curves: Vec<Value> = Vec::new();
    for (n, &(a, c)) in sk.lines.iter().enumerate() {
        let (ia, ic) = (pt(a, &mut pts, &mut index), pt(c, &mut pts, &mut index));
        curves.push(json!({"a": ia, "b": ic, "construction": sk.construction.contains(&n), "id": format!("l{}", n + 1), "type": "line"}));
    }
    for (n, &(_, _, ctr)) in sk.arcs.iter().enumerate() {
        let (a, c) = arc_ends_at(sk, n);
        let (ia, ic, ictr) = (pt(a, &mut pts, &mut index), pt(c, &mut pts, &mut index), pt(ctr, &mut pts, &mut index));
        curves.push(json!({"a": ia, "b": ic, "c": ictr, "construction": construction_arc(sk, n), "id": format!("a{}", n + 1), "type": "arc"}));
    }
    for (n, &(ctr, r)) in sk.circles.iter().enumerate() {
        let ic = pt(ctr, &mut pts, &mut index);
        curves.push(json!({"c": ic, "construction": sk.construction_circles.contains(&n), "id": format!("c{}", n + 1), "r": r * 1000.0, "type": "circle"}));
    }
    for (n, &(ctr, maj, r)) in sk.ellipses.iter().enumerate() {
        let (ic, im) = (pt(ctr, &mut pts, &mut index), pt(maj, &mut pts, &mut index));
        curves.push(json!({"c": ic, "m": im, "construction": false, "id": format!("e{}", n + 1), "r": r * 1000.0, "type": "ellipse"}));
    }
    for (n, &(a, b, apex, rho)) in sk.conics.iter().enumerate() {
        let (ia, ib, ix) = (pt(a, &mut pts, &mut index), pt(b, &mut pts, &mut index), pt(apex, &mut pts, &mut index));
        curves.push(json!({"a": ia, "b": ib, "apex": ix, "rho": rho, "construction": false, "id": format!("n{}", n + 1), "type": "conic"}));
    }
    let mut spline_samples = Vec::new();
    for (n, fit) in sk.splines.iter().enumerate() {
        let Some((degree, knots, controls)) = crate::features::splines::curve(sk, n) else { continue };
        if crate::features::splines::closed_fit(sk, n) {
            let ids: Vec<usize> = fit.iter().map(|&p| pt(p, &mut pts, &mut index)).collect();
            let mut curve = json!({"id": format!("s{}", n+1), "type": "spline", "pts": ids, "degree": 3, "periodic": true});
            if sk.construction_splines.contains(&n) {
                curve["construction"] = json!(true);
            }
            curves.push(curve);
            continue;
        }
        spline_samples.extend(fit.iter().skip(1).take(fit.len()-2).copied());
        let mut ids = vec![pt(fit[0], &mut pts, &mut index)];
        for (k, &(x, y)) in controls.iter().enumerate().skip(1).take(controls.len()-2) {
            ids.push(pts.len());
            pts.push(json!({"id": format!("sp{}_{}", n+1, k), "pos": [x*1000.0, y*1000.0], "fixed": true}));
        }
        ids.push(pt(*fit.last().unwrap(), &mut pts, &mut index));
        let mut curve = json!({"id": format!("s{}", n+1), "type": "spline", "pts": ids, "degree": degree,
                               "control": true, "nurbs": {"knots": knots}});
        if sk.construction_splines.contains(&n) {
            curve["construction"] = json!(true);
        }
        curves.push(curve);
    }
    let mut ids: Vec<u32> = sk.points.keys().copied().collect();
    ids.sort();
    for pid in ids {
        pt(pid, &mut pts, &mut index);
    }
    let plane = json!({"type": "custom", "plane": {"origin": [t[0] * 1000.0, t[1] * 1000.0, t[2] * 1000.0], "x_dir": x, "y_dir": y}});
    let (mut cons, params) = if constraints { sketch_constraints(sk, &index, &mut curves, &mut pts) } else { (vec![], vec![]) };
    let mut markers: HashSet<usize> = sk.circle_markers.iter()
        .filter(|id| sk.point_flags.get(*id) == Some(&0))
        .filter_map(|id| index.get(id).copied()).collect();
    markers.extend(spline_samples.iter().filter_map(|id| index.get(id).copied()));
    // where two curves meet (a virtual sharp) moves with them, unless its record refers to a vertex
    let met: HashSet<u64> = cons.iter_mut().filter_map(|c| {
        let own = c.as_object_mut()?.remove("meet").is_some();
        c["p"].as_u64().filter(|p| own && *p > 0)
    }).collect();
    for pid in sk.unattached.difference(&sk.fixed_points.iter().copied().collect()) {
        if let Some(i) = index.get(pid).filter(|i| met.contains(&(**i as u64))) {
            pts[*i]["fixed"] = json!(false);
        }
    }
    for pid in &sk.outside_points {     // the sketch cannot move another feature's edge
        pts[index[pid]]["fixed"] = json!(true);
    }
    prune_circle_markers(&mut pts, &mut curves, &mut cons, &markers);
    sk.params = params;
    for pattern in &mut sk.patterns {   // by the points' own names
        let at = &mut pattern["kind"]["center"];
        *at = json!(if *at == 0 { "origin".to_string() } else { format!("p{at}") });
    }
    let k = cons.len();
    let mut result = json!({"id": fid, "name": sk.name, "plane": plane, "suppressed": false, "type": "sketch",
           "sketch": {"constraints": cons, "curves": curves, "points": pts,
                      "counters": {"a": sk.arcs.len(), "c": sk.circles.len(), "e": sk.ellipses.len(), "k": k, "l": sk.lines.len(), "n": sk.conics.len(), "s": sk.splines.len()}}});
    if !sk.patterns.is_empty() {
        result["sketch"]["patterns"] = json!(sk.patterns);
        result["sketch"]["counters"]["pat"] = json!(sk.patterns.len());
    }
    if !sk.spatial_lines.is_empty() {
        let wires: Vec<Value> = sk.spatial_lines.iter().map(|(id, a, b)| {
            let points = [a.map(|v| v * 1000.0), b.map(|v| v * 1000.0)];
            json!({"id": format!("w{}", *id as u32 + 1), "space": "component", "pts": points, "fit": points})
        }).collect();
        result["sketch"]["wires"] = json!(wires);
        result["sketch"]["counters"]["w"] = json!(sk.spatial_lines.iter().map(|l| l.0).max().unwrap() as usize + 1);
    }
    if !sk.spatial_points.is_empty() {
        if result["sketch"].get("wires").is_none() { result["sketch"]["wires"] = json!([]); }
        let wires = result["sketch"]["wires"].as_array_mut().unwrap();
        for (pid, p) in &sk.spatial_points {
            let points = [p.map(|v| v * 1000.0)];
            wires.push(json!({"id": format!("q{}", pid + 1), "space": "component", "pts": points, "fit": points}));
        }
        result["sketch"]["counters"]["q"] = json!(sk.spatial_points.iter().map(|p| p.0).max().unwrap() + 1);
    }
    if !sk.spatial_points.is_empty() || !sk.spatial_dims.is_empty() {
        result["sketch"]["view"] = json!({"three_d": true});
    }
    if !sk.spatial_dims.is_empty() {
        // held on the points themselves; a run to a model plane keeps the side it is on
        use crate::features::spatial::Hold;
        let wire = |(hold, i): (Hold, usize)| match hold {
            Hold::Start => json!({"wire": format!("w{}", i + 1), "index": 0}),
            Hold::End => json!({"wire": format!("w{}", i + 1), "index": 1}),
            _ => json!({"wire": format!("q{}", i + 1), "index": 0}),
        };
        let mut held = Vec::new();
        for (nm, value, [a, b]) in &sk.spatial_dims {
            let mut con = if matches!(b.0, Hold::Plane | Hold::Behind) {
                json!({"type": "plane_distance", "p": wire(*a), "plane": (["yz", "xz", "xy"][b.1])})
            } else {
                json!({"type": "distance", "a": wire(*a), "b": wire(*b)})
            };
            if b.0 == Hold::Behind { con["reversed"] = json!(true); }
            let mm = crate::pyfmt::round(value * 1000.0, 9);
            let pname = param_name(&sk.name, nm);
            con["id"] = json!(format!("k{}", k + held.len() + 1));
            con["param"] = json!(pname);
            con["value"] = json!(mm);
            held.push(con);
            sk.params.push(json!({"name": pname, "expr": crate::pyfmt::repr(mm), "model": true, "unit": "mm"}));
        }
        result["sketch"]["counters"]["k"] = json!(k + held.len());
        result["sketch"]["wire_constraints"] = json!(held);
    }
    if sk.saved_text_plane.is_some_and(|p| sk.plane().is_some_and(|q| crate::features::same_frame(&p, &q))) {
        if let Some(text) = sk.texts.first() {
            write_stored_text(&mut result, text);
        }
    }
    result
}

/// Write stored straight text only where its recorded outline has one corroborated placement on
/// the saved solid. Otherwise leave the ordinary sketch writer's fallback intact.
pub fn sketch_feature_with_saved_text(sk: &mut Sketch, fid: i64, constraints: bool, vertices: &[V3]) -> Value {
    let Some(plane) = unique_saved_text_plane(sk, vertices) else {
        sk.saved_text_plane = None;
        return sketch_feature(sk, fid, constraints);
    };
    sk.choice = plane;
    sk.saved_text_plane = sk.plane();
    sketch_feature(sk, fid, constraints)
}

pub(crate) fn unique_saved_text_plane(sk: &Sketch, vertices: &[V3]) -> Option<usize> {
    const TOL: f64 = 1e-8;
    if sk.texts.len() != 1 || vertices.is_empty() {
        return None;
    }
    let text = &sk.texts[0];
    if text.mode != 1 || text.font.as_deref().is_none_or(str::is_empty)
        || !text.height.is_some_and(|h| h.is_finite() && h > 0.0) || text.contours.is_empty()
    {
        return None;
    }
    let mut local = Vec::new();
    for contour in &text.contours {
        for segment in contour {
            let Some(first) = segment.points.first() else { return None };
            let Some(last) = segment.points.last() else { return None };
            local.push([first[0] + text.display_position[0], first[1] + text.display_position[1]]);
            local.push([last[0] + text.display_position[0], last[1] + text.display_position[1]]);
        }
    }
    if local.is_empty() {
        return None;
    }
    let dist = |a: V3, b: V3| ((a[0]-b[0]).powi(2) + (a[1]-b[1]).powi(2) + (a[2]-b[2]).powi(2)).sqrt();
    let mut placements: Vec<(Vec<V3>, usize)> = Vec::new();
    for (index, (axes, origin)) in sk.planes.iter().map(|(frame, _)| frame).enumerate() {
        let world: Vec<V3> = local.iter().map(|p| [
            origin[0] + p[0] * axes[0][0] + p[1] * axes[1][0],
            origin[1] + p[0] * axes[0][1] + p[1] * axes[1][1],
            origin[2] + p[0] * axes[0][2] + p[1] * axes[1][2],
        ]).collect();
        if world.iter().any(|p| vertices.iter().map(|v| dist(*p, *v)).fold(f64::INFINITY, f64::min) > TOL) {
            continue;
        }
        if placements.iter().any(|(candidate, _)| {
            candidate.iter().zip(&world).all(|(a, b)| dist(*a, *b) <= TOL)
        }) {
            continue;
        }
        placements.push((world, index));
    }
    if placements.len() == 1 { Some(placements[0].1) } else { None }
}

fn write_stored_text(feature: &mut Value, text: &crate::features::sketch_text::Text) {
    let (Some(font), Some(height)) = (text.font.as_ref(), text.height) else { return };
    if text.mode != 1 || font.is_empty() || !height.is_finite() || height <= 0.0 {
        return;
    }
    let mut sketch = feature["sketch"].clone();
    let Some(points) = sketch["points"].as_array_mut() else { return };
    let mut points = std::mem::take(points);
    let Some(curves) = sketch["curves"].as_array_mut() else { return };
    let mut curves = std::mem::take(curves);
    let Some(counters) = sketch["counters"].as_object() else { return };
    let mut line_no = counters.get("l").and_then(Value::as_u64).unwrap_or(0) as usize;
    let point = |p: [f64; 3], points: &mut Vec<Value>| {
        let id = points.len();
        points.push(json!({"id": format!("text_p{id}"), "pos": [1000.0*(p[0]+text.display_position[0]), 1000.0*(p[1]+text.display_position[1])], "fixed": true, "link": "j1"}));
        id
    };
    for contour in &text.contours {
        let starts: Vec<usize> = contour.iter().map(|segment| point(segment.points[0], &mut points)).collect();
        for (i, segment) in contour.iter().enumerate() {
            let mut path = vec![starts[i]];
            if segment.kind == 2 {
                for &sample in segment.points.iter().skip(1).take(segment.points.len().saturating_sub(2)) {
                    path.push(point(sample, &mut points));
                }
            }
            path.push(starts[(i + 1) % starts.len()]);
            for pair in path.windows(2) {
                line_no += 1;
                curves.push(json!({"id": format!("l{line_no}"), "type": "line", "a": pair[0], "b": pair[1], "link": "j1"}));
            }
        }
    }
    sketch["points"] = json!(points);
    sketch["curves"] = json!(curves);
    sketch["counters"]["l"] = json!(line_no);
    sketch["counters"]["j"] = json!(1);
    feature["sketch"] = sketch;
    feature["sketch"]["links"] = json!([{"id":"j1", "kind":"text", "frozen":true,
        "source":{"type":"text", "text":text.words, "at":[1000.0*text.display_position[0],1000.0*text.display_position[1]], "font":font, "height":1000.0*height}}]);
}

fn curve_key(kind: &str, h: u32) -> (String, u16) {
    (kind.to_string(), h as u16)
}

fn dimension_point_options(handles: &[Handle], p: &IndexMap<u32, (f64, f64)>, order: &[u32], shift: u32, mode: &str) -> Vec<Vec<u32>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for h in handles {
        if h.cls != "sgPointHandle" || !seen.insert((h.cls.clone(), h.id)) {
            continue;
        }
        let mut options = Vec::new();
        if mode == "offset" {
            if let Some(pid) = h.id.checked_add(1 + shift).filter(|pid| p.contains_key(pid)) {
                options.push(pid);
            }
        } else if mode == "direct" {
            if h.id == 0 || p.contains_key(&h.id) {
                options.push(h.id);
            }
        } else if mode == "position1" && h.id == 0 {
            options.push(0);
        } else {
            let index = if mode == "position1" { h.id.checked_sub(1).map(|v| v as usize) } else { Some(h.id as usize) };
            if let Some(pid) = index.and_then(|index| order.get(index)).filter(|pid| **pid == 0 || p.contains_key(*pid)) {
                options.push(*pid);
            }
        }
        out.push(options);
    }
    out
}

fn point_distance(cls: &str, val: f64, a: u32, b: u32, p: &IndexMap<u32, (f64, f64)>, pidx: impl Fn(u32) -> Option<usize>) -> Option<Map<String, Value>> {
    let ((ax, ay), (bx, by)) = (p[&a], p[&b]);
    let (pi, qi) = (pidx(a)?, pidx(b)?);
    if cls == "sgPntPntHorDist" {
        if ((bx - ax).abs() - val).abs() < 1e-9 {
            let (a, b) = if bx >= ax { (pi, qi) } else { (qi, pi) };
            return Some(obj(json!({"type": "distance_x", "p": a, "q": b})));
        }
        return None;
    }
    if cls == "sgPntPntVertDist" {
        if ((by - ay).abs() - val).abs() < 1e-9 {
            let (a, b) = if by >= ay { (pi, qi) } else { (qi, pi) };
            return Some(obj(json!({"type": "distance_y", "p": a, "q": b})));
        }
        return None;
    }
    if ((bx - ax).hypot(by - ay) - val).abs() < 1e-9 {
        return Some(obj(json!({"type": "distance", "p": pi, "q": qi})));
    }
    None
}

/// A line-to-line distance to an unrecorded axis, fixed by a midpoint relation.
fn recorded_axis_distance(sk: &Sketch, d: &crate::features::Dim, index: &IndexMap<u32, usize>) -> Option<Map<String, Value>> {
    if d.cls != "sgLLDist" || d.handles.len() != 2 || d.handles.iter().any(|h| h.cls != "sgLineHandle" || h.id > u16::MAX as u32)
        || !d.value.is_finite() || d.value <= 1e-9 {
        return None;
    }
    let hs = [d.handles[0].id, d.handles[1].id];
    let missing: Vec<_> = hs.iter().copied().filter(|h| !sk.curve_of.contains_key(&curve_key("line", *h))).collect();
    if missing.len() != 1 || sk.srec_geom.contains_key(&curve_key("line", missing[0])) { return None; }
    let other = *hs.iter().find(|h| **h != missing[0])?;
    let cid = sk.curve_of.get(&curve_key("line", other))?;
    let n = cid.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)?;
    let &(a, b) = sk.lines.get(n)?;
    let &(x, y, None) = sk.srec_geom.get(&curve_key("line", other))? else { return None };
    if !((a == x && b == y) || (a == y && b == x)) { return None; }
    let (&pa, &pb) = (sk.points.get(&a)?, sk.points.get(&b)?);
    let axes: Vec<_> = [0usize, 1].into_iter().filter(|&axis| {
        let (p, q) = if axis == 0 { ((pa.0, pb.0), (pa.1, pb.1)) } else { ((pa.1, pb.1), (pa.0, pb.0)) };
        (p.0 - p.1).abs() < 1e-12 && (q.0 - q.1).abs() > 1e-9
    }).collect();
    if axes.len() != 1 { return None; }
    let axis = axes[0];
    let coord = |p: (f64, f64)| if axis == 0 { p.0 } else { p.1 };
    if (coord(pa).abs() - d.value).abs() >= 1e-9 { return None; }
    let mut witnesses = HashSet::new();
    for rel in sk.relations.iter().filter(|r| r.kind == 12) {
        for group in &rel.groups {
            if group.len() == 2 && group.iter().any(|h| h.cls == "line" && h.id == missing[0]) {
                for h in group.iter().filter(|h| h.cls == "point") { witnesses.insert(h.id); }
            }
        }
    }
    if witnesses.len() != 1 { return None; }
    let h = *witnesses.iter().next()?;
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let mut options = HashSet::from([h]);
    if let Some(q) = h.checked_add(1).and_then(|q| q.checked_add(sk.handle_shift)) { options.insert(q); }
    if h == 0 { options.insert(0); }
    if let Some(&q) = order.get(h as usize) { options.insert(q); }
    if h > 0 { if let Some(&q) = order.get(h as usize - 1) { options.insert(q); } }
    if let Some(Some(q)) = sk.raw_point_ids.get(h as usize) { options.insert(*q); }
    let coords: Vec<_> = options.iter().filter_map(|q| sk.points.get(q).copied().or_else(|| (*q == 0).then_some((0.0, 0.0)))).map(coord).collect();
    if coords.is_empty() || coords.iter().any(|x| !x.is_finite() || x.abs() >= 1e-12) { return None; }
    let pi = *index.get(&a)?;
    let (first, second) = if coord(pa) >= 0.0 { (0, pi) } else { (pi, 0) };
    Some(obj(json!({"type": if axis == 0 { "distance_x" } else { "distance_y" }, "p": first, "q": second})))
}

/// Point distances to a missing axis, corroborated by direction, incidence and
/// multiple dimensions under one complete raw-point numbering.
fn recorded_point_axis_distance(sk: &Sketch, d: &crate::features::Dim, index: &IndexMap<u32, usize>) -> Option<Map<String, Value>> {
    if d.cls != "sgPntLineDist" || !sk.origin_external || d.handles.len() != 2 ||
        !d.value.is_finite() || d.value <= 1e-9 { return None; }
    let points: Vec<_> = d.handles.iter().filter(|h| h.cls == "sgPointHandle").map(|h| h.id).collect();
    let lines: Vec<_> = d.handles.iter().filter(|h| h.cls == "sgLineHandle").map(|h| h.id).collect();
    if points.len() != 1 || lines.len() != 1 || lines[0] > u16::MAX as u32 { return None; }
    let h = lines[0];
    if sk.curve_of.contains_key(&curve_key("line", h)) || sk.srec_geom.contains_key(&curve_key("line", h)) { return None; }
    let mut axes = HashSet::new();
    let mut anchors = HashSet::new();
    for rel in &sk.relations {
        for group in &rel.groups {
            if !group.iter().any(|x| x.cls == "line" && x.id == h) { continue; }
            if (rel.kind == 4 || rel.kind == 5) && group.len() == 1 {
                axes.insert(if rel.kind == 4 { 1usize } else { 0usize });
            } else if rel.kind == 9 && group.len() == 2 && group.iter().filter(|x| x.cls == "point").count() == 1 {
                anchors.insert(group.iter().find(|x| x.cls == "point")?.id);
            } else { return None; }
        }
    }
    if axes.len() != 1 || anchors.len() != 1 { return None; }
    let axis = *axes.iter().next()?;
    let anchor = *anchors.iter().next()?;
    let mut dims = Vec::new();
    for dim in &sk.dims {
        if !dim.handles.iter().any(|x| x.cls == "sgLineHandle" && x.id == h) { continue; }
        let ps: Vec<_> = dim.handles.iter().filter(|x| x.cls == "sgPointHandle").map(|x| x.id).collect();
        if dim.cls != "sgPntLineDist" || dim.handles.len() != 2 || ps.len() != 1 ||
            !dim.value.is_finite() || dim.value <= 1e-9 { return None; }
        dims.push((dim.value, ps[0]));
    }
    let min = dims.iter().map(|(v, _)| *v).fold(f64::INFINITY, f64::min);
    let max = dims.iter().map(|(v, _)| *v).fold(f64::NEG_INFINITY, f64::max);
    if dims.len() < 2 || max - min <= 1e-9 { return None; }
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let resolve = |q: u32, mode: usize| -> Option<u32> {
        match mode {
            0 => Some(q),
            1 => q.checked_add(1)?.checked_add(sk.handle_shift),
            2 => order.get(q as usize).copied(),
            3 => if q == 0 { Some(0) } else { order.get(q as usize - 1).copied() },
            _ => sk.raw_point_ids.get(q as usize).copied().flatten(),
        }
    };
    let coord = |q: u32| -> Option<f64> {
        let (x, y) = sk.points.get(&q).copied().or_else(|| (q == 0).then_some((0.0, 0.0)))?;
        if !x.is_finite() || !y.is_finite() { return None; }
        Some(if axis == 0 { x } else { y })
    };
    let mut matches = HashMap::<Vec<u32>, bool>::new();
    for mode in 0..5 {
        let qs: Option<Vec<_>> = std::iter::once(anchor).chain(dims.iter().map(|(_, p)| *p)).map(|q| resolve(q, mode)).collect();
        let Some(qs) = qs else { continue };
        let coords: Option<Vec<_>> = qs.iter().map(|q| coord(*q)).collect();
        let Some(coords) = coords else { continue };
        if qs[1..].iter().copied().collect::<HashSet<_>>().len() < 2 || coords[0].abs() > 1e-12 ||
            coords[1..].iter().zip(&dims).any(|(c, (v, _))| (c.abs() - v).abs() > 1e-9) { continue; }
        matches.entry(qs).and_modify(|raw| *raw |= mode == 4).or_insert(mode == 4);
    }
    if matches.len() != 1 { return None; }
    let (qs, raw) = matches.into_iter().next()?;
    if !raw { return None; }
    let selected: Vec<_> = dims.iter().enumerate().filter(|(_, (v, p))| *p == points[0] && (*v - d.value).abs() < 1e-12).map(|(i, _)| i).collect();
    if selected.len() != 1 { return None; }
    let q = qs[selected[0] + 1];
    let i = *index.get(&q)?;
    if i == 0 { return None; }
    let (first, second) = if coord(q)? >= 0.0 { (0, i) } else { (i, 0) };
    Some(obj(json!({"type": if axis == 0 { "distance_x" } else { "distance_y" }, "p": first, "q": second})))
}

#[cfg(test)]
mod point_axis_dimension_tests {
    use super::*;
    use crate::features::{Dim, Relation};

    fn handle(kind: &str, id: u32) -> Handle {
        Handle { cls: kind.into(), id }
    }

    fn sketch(axis: usize) -> Sketch {
        let mut sk = Sketch::new("synthetic", 0);
        for (i, (x, y)) in [(8.0, 9.0), (4.0, 0.002), (5.0, 0.0), (6.0, -0.003), (7.0, 0.004)].into_iter().enumerate() {
            sk.points.insert(i as u32 + 1, if axis == 1 { (x, y) } else { (y, x) });
        }
        sk.point_order = (1..=5).collect();
        sk.raw_point_ids = vec![Some(2), Some(4), Some(5), Some(3)];
        sk.origin_external = true;
        sk.relations = vec![
            Relation { kind: if axis == 1 { 4 } else { 5 }, groups: vec![vec![handle("line", 99)]] },
            Relation { kind: 9, groups: vec![vec![handle("line", 99), handle("point", 3)]] },
        ];
        sk.dims = [0.002, 0.003, 0.004].into_iter().enumerate().map(|(i, value)| Dim {
            name: format!("D{}", i + 1), cls: "sgPntLineDist".into(), value,
            handles: vec![handle("sgPointHandle", i as u32), handle("sgLineHandle", 99)],
        }).collect();
        sk
    }

    fn read(sk: &Sketch, n: usize) -> Option<Map<String, Value>> {
        let index = sk.points.keys().map(|&p| (p, p as usize)).collect::<IndexMap<_, _>>();
        recorded_point_axis_distance(sk, &sk.dims[n], &index)
    }

    #[test]
    fn corroborated_point_axis_distances() {
        for axis in [0, 1] {
            let sk = sketch(axis);
            let kind = if axis == 0 { "distance_x" } else { "distance_y" };
            for (n, p, q) in [(0, 0, 2), (1, 4, 0), (2, 0, 5)] {
                let c = read(&sk, n).unwrap();
                assert_eq!(c.get("type"), Some(&json!(kind)));
                assert_eq!(c.get("p"), Some(&json!(p)));
                assert_eq!(c.get("q"), Some(&json!(q)));
            }
        }
    }

    #[test]
    fn conflicting_or_ambiguous_point_axis_distances_are_rejected() {
        for case in 0..10 {
            let mut sk = sketch(1);
            match case {
                0 => sk.origin_external = false,
                1 => { sk.relations.remove(0); }
                2 => { sk.relations.pop(); }
                3 => sk.relations.push(Relation { kind: 5, groups: vec![vec![handle("line", 99)]] }),
                4 => { sk.srec_geom.insert(("line".into(), 99), (1, 2, None)); }
                5 => sk.dims.truncate(1),
                6 => for d in &mut sk.dims { d.value = 0.002; },
                7 => sk.dims[0].value = 0.012,
                8 => { sk.points.insert(6, sk.points[&2]); sk.point_order = vec![6, 4, 5, 3]; }
                9 => sk.raw_point_ids[0] = None,
                _ => unreachable!(),
            }
            assert!(read(&sk, 0).is_none(), "case {case}");
        }
        let mut sk = sketch(1);
        sk.dims[0].cls = "sgLLDist".into();
        assert!(read(&sk, 0).is_none());
    }
}

#[cfg(test)]
mod recorded_axis_dimension_tests {
    use super::*;
    use crate::features::{Dim, Handle, Relation};

    fn sketch(axis: usize) -> (Sketch, Dim, IndexMap<u32, usize>) {
        let mut sk = Sketch::new("synthetic", 0);
        for (n, (x, y)) in [(1, (0.03, 0.01)), (2, (0.03, 0.04)), (3, (0.06, 0.02)),
            (4, (0.07, 0.02)), (5, (0.0, 0.01)), (6, (0.0, 0.04))] {
            sk.points.insert(n, if axis == 0 { (x, y) } else { (y, x) });
        }
        sk.point_order = (1..=6).collect();
        sk.raw_point_ids = (1..=6).map(Some).collect();
        sk.lines.push((1, 2));
        sk.curve_of.insert(("line".into(), 2), "l1".into());
        sk.srec_geom.insert(("line".into(), 2), (1, 2, None));
        sk.relations.push(Relation { kind: 12, groups: vec![vec![
            Handle { cls: "line".into(), id: 0 }, Handle { cls: "point".into(), id: 5 }]] });
        let d = Dim { name: "length".into(), cls: "sgLLDist".into(), value: 0.03,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 2 }, Handle { cls: "sgLineHandle".into(), id: 0 }] };
        let index = [(1, 1), (2, 2)].into_iter().collect();
        (sk, d, index)
    }

    #[test]
    fn midpoint_witness_drives_both_axes() {
        for (axis, kind) in [(0, "distance_x"), (1, "distance_y")] {
            let (sk, d, index) = sketch(axis);
            let con = recorded_axis_distance(&sk, &d, &index).unwrap();
            assert_eq!(con["type"], kind);
            assert_eq!(con["p"], 0);
            assert_eq!(con["q"], 1);
        }
    }

    #[test]
    fn conflicting_witnesses_or_geometry_are_rejected() {
        let (mut sk, mut d, index) = sketch(0);
        sk.points.insert(6, (0.01, 0.04));
        assert!(recorded_axis_distance(&sk, &d, &index).is_none());
        let (mut sk, _, _) = sketch(0);
        sk.srec_geom.insert(("line".into(), 2), (3, 4, None));
        assert!(recorded_axis_distance(&sk, &d, &index).is_none());
        let (sk, _, _) = sketch(0);
        d.value = 0.02;
        assert!(recorded_axis_distance(&sk, &d, &index).is_none());
    }
}

fn are_arc_endpoints(sk: &Sketch, a: u32, b: u32) -> bool {
    let same = |p: u32, q: u32| match (sk.points.get(&p), sk.points.get(&q)) {
        (Some(&(x, y)), Some(&(u, v))) => (x - u).hypot(y - v) < 1e-12,
        _ => false,
    };
    // An endpoint distance alone cannot establish the arc branches the solver should use.
    let endpoint = |p| sk.arcs.iter().any(|&(u, v, _)| same(p, u) || same(p, v));
    endpoint(a) && endpoint(b)
}

// A raw point-record position can recover an unresolved dimension when several
// independent dimensions corroborate that numbering without a conflict.
fn prefer_raw_dimension_points(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, origin: &[u32]) -> bool {
    let mut pairs = HashSet::new();
    let mut first_value: Option<f64> = None;
    let mut different_value = false;
    for d in &sk.dims {
        if !["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"].contains(&d.cls.as_str())
            || d.handles.len() != 2 || d.handles.iter().any(|h| h.cls != "sgPointHandle") { continue; }
        let (h, j) = (d.handles[0].id, d.handles[1].id);
        let (Some(Some(a)), Some(Some(b))) = (sk.raw_point_ids.get(h as usize), sk.raw_point_ids.get(j as usize)) else { return false; };
        let (Some(&(x, y)), Some(&(u, v))) = (p.get(a), p.get(b)) else { return false; };
        if [*a, *b].iter().any(|id| origin.contains(id) && p[id].0.hypot(p[id].1) >= 1e-12) { return false; }
        let distance = match d.cls.as_str() { "sgPntPntDist" => (x-u).hypot(y-v), "sgPntPntHorDist" => (x-u).abs(), _ => (y-v).abs() };
        if !d.value.is_finite() || d.value <= 1e-9 || !distance.is_finite() || (distance-d.value).abs() >= 1e-9 { return false; }
        pairs.insert((h.min(j), h.max(j)));
        if let Some(first) = first_value { different_value |= (first-d.value).abs() >= 1e-9; } else { first_value = Some(d.value); }
    }
    if !different_value { return false; }
    if pairs.len() >= 3 { return true; }
    // Two independent distances can also establish the record numbering for
    // three circle centres in a right angle. Require the shared centre and
    // both independent directions to be present in the actual sketch.
    if pairs.len() != 2 { return false; }
    let mut it = pairs.iter();
    let (&(a, b), &(c, d)) = (it.next().unwrap(), it.next().unwrap());
    let (shared, left, right) = if a == c { (a, b, d) }
        else if a == d { (a, b, c) }
        else if b == c { (b, a, d) }
        else if b == d { (b, a, c) }
        else { return false; };
    let centre = |h: u32| sk.raw_point_ids.get(h as usize).copied().flatten()
        .filter(|id| sk.circles.iter().any(|(c, _)| c == id)).and_then(|id| p.get(&id).copied());
    let (Some(o), Some(a), Some(b)) = (centre(shared), centre(left), centre(right)) else { return false; };
    let (u, v) = ((a.0-o.0, a.1-o.1), (b.0-o.0, b.1-o.1));
    let scale = u.0.hypot(u.1) * v.0.hypot(v.1);
    scale.is_finite() && scale > 1e-18 && (u.0*v.0 + u.1*v.1).abs() < 1e-9 * scale
}

/// The sketch's lines a relation, or a dimension with other handles, names by their own number.
fn named_lines(sk: &Sketch, but: &[Handle]) -> HashSet<String> {
    let same = |hs: &[Handle]| hs.len() == but.len() && hs.iter().zip(but).all(|(a, b)| a.cls == b.cls && a.id == b.id);
    let dims = sk.dims.iter().filter(|d| !same(&d.handles)).flat_map(|d| &d.handles).filter(|h| h.cls == "sgLineHandle");
    let relations = sk.relations.iter().flat_map(|r| r.groups.iter().flatten()).filter(|h| h.cls == "line");
    dims.chain(relations).filter_map(|h| sk.curve_of.get(&curve_key("line", h.id)).cloned()).collect()
}

/// A distance read by record positions: point ids, (first end, last end, on an edge, construction)
/// lines, and whether it is a diameter.
type LineReading = (Vec<u32>, Vec<(u32, u32, bool, bool)>, bool);

/// Distances to or between lines, one of them on a model edge or not among the curves read, by the
/// lines' and points' positions in the sketch's own lists of records. The value must be exactly
/// what they measure, and more of the sketch's such distances must fit that way than not: older
/// files number their lines otherwise.
fn record_line_dimensions(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>) -> HashMap<String, LineReading> {
    let (mut out, mut right, mut wrong) = (HashMap::new(), 0, 0);
    for d in &sk.dims {
        match record_line_reading(sk, p, d) {
            Some(Some((reading, needed))) => {
                right += 1;
                if needed { out.insert(d.name.clone(), reading); }
            }
            Some(None) => wrong += 1,
            None => {}
        }
    }
    if right > wrong { out } else { HashMap::new() }
}

/// One distance read so, and whether a line of it needs the reading; Some(None) where it measures
/// something else, None where it names anything not read. A diameter is twice the distance to a
/// construction line, the axis.
fn record_line_reading(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, d: &crate::features::Dim) -> Option<Option<(LineReading, bool)>> {
    let mut hs: Vec<&Handle> = Vec::new();
    for h in &d.handles {
        if !hs.iter().any(|x| x.cls == h.cls && x.id == h.id) { hs.push(h); }
    }
    let of = |cls: &str| hs.iter().filter(|h| h.cls == cls).map(|h| h.id).collect::<Vec<_>>();
    let (named, points) = (of("sgLineHandle"), of("sgPointHandle"));
    let shape = match d.cls.as_str() { "sgLLDist" => (2, 0), "sgPntLineDist" => (1, 1), _ => return None };
    if (named.len(), points.len()) != shape || hs.len() != 2 || !d.value.is_finite() || d.value.abs() < 1e-9 {
        return None;
    }
    let mut lines = named.iter().map(|&h| sk.record_lines.get(h as usize).copied().flatten()).collect::<Option<Vec<_>>>()?;
    let points = points.iter().map(|&h| sk.raw_point_ids.get(h as usize).copied().flatten().filter(|q| p.contains_key(q)))
        .collect::<Option<Vec<_>>>()?;
    let needed = lines.iter().zip(&named).any(|(l, &h)| l.2 || !sk.curve_of.contains_key(&curve_key("line", h)));
    lines.sort_by_key(|l| (l.2, l.3));  // measured to the one on an edge, or else the axis
    let last = lines[lines.len() - 1];
    let ((ax, ay), (bx, by)) = (p[&last.0], p[&last.1]);
    let length = (bx - ax).hypot(by - ay);
    if length < 1e-9 || lines.len() == 2 && lines[0].2 {
        return None;                // nothing here the sketch could move
    }
    // a line is as far off only where both its ends are, on one side
    let from = if points.is_empty() { vec![lines[0].0, lines[0].1] } else { points.clone() };
    let off: Vec<f64> = from.iter().map(|q| ((p[q].0 - ax) * (by - ay) - (p[q].1 - ay) * (bx - ax)) / length).collect();
    if off.iter().any(|v| v * off[0] < 0.0) {
        return Some(None);
    }
    let fits = |times: f64| off.iter().all(|v| (times * v.abs() - d.value.abs()).abs() <= 1e-9);
    let diameter = !fits(1.0);
    let axis = last.3 && !last.2 && !(lines.len() == 2 && lines[0].3);
    if diameter && !(axis && fits(2.0)) {
        return Some(None);
    }
    Some(Some(((points, lines, diameter), needed)))
}

/// The place of a line read by its record; one on a model edge is drawn as construction.
fn record_line(sk: &mut Sketch, (a, b, edge, _): (u32, u32, bool, bool), index: &IndexMap<u32, usize>, curves: &mut Vec<Value>) -> usize {
    let drawn = drawn_points(sk);
    let own = if edge { None } else { sk.lines.iter().position(|&l| l == (a, b) || l == (b, a)) };
    let cid = match own {
        Some(n) => format!("l{}", n + 1),
        None => recovered_line(sk, curves, (a, b), (index[&a], index[&b])),
    };
    if edge { sk.outside_points.extend([a, b].into_iter().filter(|q| !drawn.contains(q))); }
    curves.iter().position(|c| c["id"] == cid.as_str()).unwrap()
}

/// How an angle (rad) is the turn between two lines, each its two ends: (the second first, to the
/// reversed line). Line records may run in either direction; SolidCraft's angle can reverse the
/// order and can measure to the reversed line.
fn angle_fit(one: [(f64, f64); 2], two: [(f64, f64); 2], val: f64) -> Option<(bool, bool)> {
    if dist(one[0], one[1]).min(dist(two[0], two[1])) <= 1e-9 { return None; }
    let way = |[a, b]: [(f64, f64); 2]| (b.1 - a.1).atan2(b.0 - a.0);
    let turn = way(two) - way(one);
    [(false, false), (true, false), (false, true), (true, true)].into_iter().find(|&(swap, flip)| {
        let delta = if swap { -turn } else { turn } - val - if flip { std::f64::consts::PI } else { 0.0 };
        delta.sin().atan2(delta.cos()).abs() < 1e-9
    })
}

/// An angle between two lines read by their records.
#[allow(clippy::too_many_arguments)]
fn write_turn(sk: &mut Sketch, name: &str, val: f64, lines: &[(u32, u32, bool, bool); 2], p: &IndexMap<u32, (f64, f64)>,
              index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, cons: &mut Vec<Value>, params: &mut Vec<Value>) -> bool {
    // two edges: nothing here the sketch could move
    if lines.iter().all(|l| l.2) || lines.iter().any(|l| !index.contains_key(&l.0) || !index.contains_key(&l.1)) { return false; }
    let at = lines.map(|line| record_line(sk, line, index, curves));
    let ends = at.map(|n| {
        let (a, b) = sk.lines[curves[n]["id"].as_str().unwrap()[1..].parse::<usize>().unwrap() - 1];
        [p[&a], p[&b]]
    });
    let Some((swap, flip)) = (at[0] != at[1]).then(|| angle_fit(ends[0], ends[1], val)).flatten() else { return false };
    let pname = param_name(&sk.name, name);
    cons.push(json!({"type": "angle", "a": at[swap as usize], "b": at[!swap as usize], "flip": flip,
                     "id": format!("k{}", cons.len() + 1), "param": pname, "value": val}));
    params.push(json!({"name": pname, "expr": format!("{} deg", repr(round(val.to_degrees(), 9))), "model": true, "unit": "deg"}));
    true
}

/// Radius and diameter dimensions that name their circle or arc by its place among the records of
/// those: name -> (radius or diameter, curve id). Only where every one of the sketch fits so.
fn record_rounds(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>) -> HashMap<String, (&'static str, String)> {
    let mut out = HashMap::new();
    for d in sk.dims.iter().filter(|d| d.cls == "sgCircleDim" && d.handles.len() == 1 && d.handles[0].cls == "sgArcHandle") {
        let Some((centre, q, edge)) = sk.record_circles.get(d.handles[0].id as usize).copied().flatten() else { return HashMap::new() };
        let r = dist(p[&centre], p[&q]);
        let Some((kind, _)) = [("radius", 1.0), ("diameter", 2.0)].into_iter().find(|(_, times)| (times * r - d.value.abs()).abs() < 1e-9)
            else { return HashMap::new() };
        if edge { continue; }   // nothing here the sketch could move
        let near = |c: u32, radius: f64| dist(p[&c], p[&centre]) < 1e-9 && (radius - r).abs() < 1e-9;
        let arc = sk.arcs.iter().position(|&(a, c, ctr)| (q == a || q == c) && near(ctr, dist(p[&ctr], p[&a])));
        let circle = sk.circles.iter().enumerate().find(|(n, (c, radius))| near(*c, *radius) && !sk.construction_circles.contains(n)).map(|(n, _)| n);
        // A construction arc can coincide with a drawn circle. Drive the drawn profile.
        let cid = if let Some(n) = circle.filter(|_| arc.is_none_or(|n| construction_arc(sk, n))) {
            Some(format!("c{}", n + 1))
        } else {
            arc.map(|n| format!("a{}", n + 1)).or_else(|| sk.circles.iter().position(|&(c, radius)| near(c, radius)).map(|n| format!("c{}", n + 1)))
        };
        if let Some(cid) = cid { out.insert(d.name.clone(), (kind, cid)); }
    }
    out
}

/// One distance to or between lines read by record positions, measured from sketch point `from`,
/// as constraints and parameters.
#[allow(clippy::too_many_arguments)]
fn write_record_line(sk: &mut Sketch, name: &str, mm: f64, (_, lines, diameter): &LineReading, from: Option<usize>,
                     index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, cons: &mut Vec<Value>, params: &mut Vec<Value>) -> bool {
    let Some(from) = from else { return false };
    let at: Vec<usize> = lines.iter().map(|line| record_line(sk, *line, index, curves)).collect();
    if at.len() == 2 {
        cons.push(json!({"type": "parallel", "a": at[0], "b": at[1], "id": format!("k{}", cons.len() + 1)}));
    }
    let pname = param_name(&sk.name, name);
    let radial = if *diameter { format!("{pname}_radial") } else { pname.clone() };
    cons.push(json!({"type": "point_line_distance", "p": from, "l": at[at.len() - 1], "id": format!("k{}", cons.len() + 1),
                     "param": radial, "value": round(if *diameter { mm / 2.0 } else { mm }, 9)}));
    params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
    if *diameter {
        params.push(json!({"name": radial, "expr": format!("{pname} / 2"), "model": true, "unit": "mm"}));
    }
    true
}

/// The distance between two circles with one centre, as the gap between their edges. One on a model
/// edge is drawn as construction, held by the centre and the point its record names.
#[allow(clippy::too_many_arguments)]
fn write_gap(sk: &mut Sketch, name: &str, mm: f64, rings: &[(u32, u32, bool); 2], p: &IndexMap<u32, (f64, f64)>,
             index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, cons: &mut Vec<Value>, params: &mut Vec<Value>) -> bool {
    let drawn = drawn_points(sk);
    let apart = |a: u32, b: u32| (p[&a].0 - p[&b].0).hypot(p[&a].1 - p[&b].1);
    let mut at = Vec::new();
    for &(centre, q, edge) in rings {
        let r = apart(centre, q);
        let ring = sk.circles.iter().enumerate().position(|(n, &(c, radius))| apart(c, centre) < 1e-9 && (radius - r).abs() < 1e-9
            && (!edge || c == centre && sk.construction_circles.contains(&n)));
        let arc = if edge { None } else { sk.arcs.iter().position(|&(a, c, ctr)| ctr == centre && (q == a || q == c)) };
        let cid = match (ring, arc) {
            (Some(n), _) => format!("c{}", n + 1),
            (None, Some(n)) => format!("a{}", n + 1),
            (None, None) if !edge => return false,
            _ => {
                let n = sk.circles.len();
                sk.circles.push((centre, r));
                sk.construction_circles.insert(n);
                format!("c{}", n + 1)
            }
        };
        if curves.iter().all(|c| c["id"] != cid.as_str()) {
            curves.push(json!({"c": index[&centre], "construction": true, "id": cid, "r": r * 1000.0, "type": "circle"}));
        }
        at.push(curves.iter().position(|c| c["id"] == cid.as_str()).unwrap());
        if edge {
            sk.outside_points.extend([centre, q].into_iter().filter(|x| !drawn.contains(x)));
            let (on, by) = (json!(index[&q]), json!(at[at.len() - 1]));
            if !cons.iter().any(|c| c["type"] == "point_on_curve" && c["p"] == on && c["c"] == by) {
                cons.push(json!({"type": "point_on_curve", "p": on, "c": by, "id": format!("k{}", cons.len() + 1)}));
            }
        }
    }
    let pname = param_name(&sk.name, name);
    cons.push(json!({"type": "circle_circle_distance", "a": at[0], "b": at[1], "circles": "nested",
                     "id": format!("k{}", cons.len() + 1), "param": pname, "value": round(mm, 9)}));
    params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
    true
}

/// How rows of curves, each its points' ids, go round a full circle in `count` equal steps: (step,
/// centre, (copy, point of the first, point of the copy)); None where they do not.
#[allow(clippy::type_complexity)]
fn full_turn(p: &IndexMap<u32, (f64, f64)>, rows: &[Vec<Vec<u32>>], count: usize) -> Option<(f64, (f64, f64), Vec<(usize, u32, u32)>)> {
    let (ax, ay) = p[&rows[0][0][0]];
    for q in &rows[0][1] {
        for step in [2.0 * std::f64::consts::PI / count as f64, -2.0 * std::f64::consts::PI / count as f64] {
            // the centre that turns the first curve's first point onto this one
            let ((bx, by), k) = (p[q], 1.0 / (step / 2.0).tan());
            let (cx, cy) = ((ax + bx - (by - ay) * k) / 2.0, (ay + by + (bx - ax) * k) / 2.0);
            let (mut pairs, mut all) = (Vec::new(), true);
            for row in rows {
                for (i, ids) in row.iter().enumerate().skip(1) {
                    let ((si, co), mut left) = ((i as f64 * step).sin_cos(), ids.clone());
                    for a in &row[0] {
                        let (x, y) = (p[a].0 - cx, p[a].1 - cy);
                        let at = (cx + co * x - si * y, cy + si * x + co * y);
                        match left.iter().position(|b| (p[b].0 - at.0).hypot(p[b].1 - at.1) < 1e-8) {
                            Some(n) => {
                                let pair = (i, *a, left.remove(n));
                                if !pairs.contains(&pair) { pairs.push(pair); }
                            }
                            None => all = false,
                        }
                    }
                }
            }
            if all { return Some((step, (cx, cy), pairs)); }
        }
    }
    None
}

/// As `full_turn`, for copies in a straight line at equal spacing: (step, (copy, point of the
/// first, point of the copy)). Each row's copies are in order of distance.
#[allow(clippy::type_complexity)]
fn straight(p: &IndexMap<u32, (f64, f64)>, rows: &[Vec<Vec<u32>>]) -> Option<((f64, f64), Vec<(usize, u32, u32)>)> {
    let (ax, ay) = p[&rows[0][0][0]];
    'step: for q in &rows[0][1] {
        let (dx, dy) = (p[q].0 - ax, p[q].1 - ay);
        if dx.hypot(dy) < 1e-7 { continue; }
        let mut pairs = Vec::new();
        for row in rows {
            for (i, ids) in row.iter().enumerate().skip(1) {
                let mut left = ids.clone();
                for a in &row[0] {
                    let at = (p[a].0 + i as f64 * dx, p[a].1 + i as f64 * dy);
                    let Some(n) = left.iter().position(|b| (p[b].0 - at.0).hypot(p[b].1 - at.1) < 1e-8) else { continue 'step };
                    let pair = (i, *a, left.remove(n));
                    if !pairs.contains(&pair) { pairs.push(pair); }
                }
            }
        }
        return Some(((dx, dy), pairs));
    }
    None
}

/// One sketch pattern found in the records.
struct Copies {
    /// Each curve with its copies, in order.
    rows: Vec<Vec<String>>,
    pairs: Vec<(usize, u32, u32)>,
    /// Step angle and the index and id of the centre point, or the straight step.
    turn: Option<(f64, (usize, u32))>,
    shift: (f64, f64),
    /// The dimension that sets the spacing: its constraint and its number.
    spacing: Option<(usize, u32)>,
    name: String,
}

/// Sketch patterns with their numbers of copies as parameters, circular full turns and straight
/// rows. The file links each curve of a pattern to each of its copies in turn (relation 57; a
/// circle's last copy also to the first). Written only where the rows of one number of copies make
/// as many patterns as there are parameters holding that number.
/// A dimension from a seed line to a point of a copy along a linear pattern's direction is not
/// the spacing but the spacing less (or plus) the seed's own size. Held as written it fights the
/// pattern's fixed step, so it gives the spacing instead: the constraint to replace and the
/// spacing's expression.
fn gap_spacing(p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value], pat: &Copies,
               cons: &[Value]) -> Option<(usize, String)> {
    const T: f64 = 1e-6;
    if pat.turn.is_some() || pat.spacing.is_some() {
        return None;
    }
    let length = pat.shift.0.hypot(pat.shift.1) * 1000.0;
    let u = (pat.shift.0 * 1000.0 / length, pat.shift.1 * 1000.0 / length);
    let at: HashMap<u64, (f64, f64)> = index.iter()
        .filter_map(|(pid, i)| p.get(pid).map(|q| (*i as u64, (q.0 * 1000.0, q.1 * 1000.0)))).collect();
    let along = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0) * u.0 + (a.1 - b.1) * u.1;
    let seeds: Vec<u64> = pat.rows.iter().filter_map(|row| curves.iter().find(|c| c["id"] == row[0].as_str()))
        .flat_map(|c| [c["a"].as_u64(), c["b"].as_u64()]).flatten().collect();
    cons.iter().enumerate().find_map(|(k, c)| {
        if c["type"] != "point_line_distance" {
            return None;
        }
        let (param, value) = (c["param"].as_str()?, c["value"].as_f64()?);
        let line = curves.get(c["l"].as_u64()? as usize)?;
        if !pat.rows.iter().any(|row| line["id"] == row[0].as_str()) {
            return None;
        }
        let (a, b) = (*at.get(&line["a"].as_u64()?)?, *at.get(&line["b"].as_u64()?)?);
        if along(b, a).abs() > T {
            return None; // the line does not lie across the pattern's direction
        }
        let q = c["p"].as_u64()?;
        let &(i, seed, _) = pat.pairs.iter().find(|x| index.get(&x.2).is_some_and(|n| *n as u64 == q))?;
        let size = along(*at.get(&(*index.get(&seed)? as u64))?, a);
        let step = i as f64 * length;
        if (step + size - value).abs() > T || size.abs() <= T {
            return None;
        }
        // the seed's size by its own dimension where it has one
        let own = cons.iter().find_map(|d| {
            let (m, n) = (d["p"].as_u64()?, d["q"].as_u64()?);
            (d["type"] == "distance" && seeds.contains(&m) && seeds.contains(&n)
                && (d["value"].as_f64()? - size.abs()).abs() < T && (along(at[&m], at[&n]).abs() - size.abs()).abs() < T)
                .then(|| d["param"].as_str().map(String::from))?
        }).unwrap_or_else(|| repr(round(size.abs(), 9)));
        let sum = format!("{param} {} {own}", if size < 0.0 { "+" } else { "-" });
        Some((k, if i == 1 { sum } else { format!("({sum}) / {i}") }))
    })
}

fn write_patterns(sk: &mut Sketch, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value],
                  cons: &mut Vec<Value>, params: &mut Vec<Value>) {
    let mut copies: IndexMap<Handle, Vec<Handle>> = IndexMap::new();
    for g in sk.relations.iter().filter(|r| r.kind == 57).flat_map(|r| &r.groups) {
        let [a, b] = &g[..] else { continue };
        if !copies.contains_key(a) && copies.values().all(|v| !v.contains(a)) { copies.insert(a.clone(), Vec::new()); }
        if let Some(v) = copies.get_mut(a).filter(|v| !v.contains(b)) { v.push(b.clone()); }
    }
    if write_grid(sk, p, index, curves, &copies, cons, params) { return; }
    let mut counts: IndexMap<u32, Vec<(u32, String)>> = IndexMap::new();
    for (name, &count) in &sk.counts {
        if sk.dims.iter().all(|d| d.name != *name) {
            counts.entry(count).or_default().push((number(name), name.clone()));
        }
    }
    let mut found: Vec<Copies> = Vec::new();
    for (count, mut names) in counts {
        names.sort();
        let mine = patterns_of(sk, p, index, curves, &copies, count as usize, names.len(), cons, &found);
        if mine.len() != names.len() { continue; }
        let mut mine = mine;
        // a spacing's dimension is numbered right after its count
        for pat in &mut mine {
            if let Some(at) = pat.spacing.and_then(|(_, m)| names.iter().position(|n| n.0 + 1 == m)) {
                pat.name = names.remove(at).1;
            }
        }
        for pat in mine.iter_mut().filter(|pat| pat.name.is_empty()) { pat.name = names.remove(0).1; }
        found.extend(mine);
    }
    let at = |cid: &str| curves.iter().position(|c| c["id"] == cid).unwrap() as u64;
    let gaps: Vec<Option<(usize, String)>> = found.iter().map(|pat| gap_spacing(p, index, curves, pat, cons)).collect();
    for (n, pat) in found.iter().enumerate() {
        let orbit: HashMap<u64, usize> = pat.rows.iter().enumerate().flat_map(|(r, row)| row.iter().map(move |c| (c, r)))
            .map(|(c, r)| (at(c), r)).collect();
        if let Some((k, _)) = pat.spacing {
            cons[k] = json!({"type": "pattern_spacing", "pattern": format!("pat{}", n + 1), "param": cons[k]["param"],
                             "value": round(pat.shift.0.hypot(pat.shift.1) * 1000.0, 9)});
        }
        if let Some((k, expr)) = &gaps[n] {
            // the dimension is a gap to a copy: the spacing is worked out from it
            let (name, value) = (format!("{}_Spacing{}", param_name(&sk.name, "D0").trim_end_matches("_D0"), n + 1),
                                 round(pat.shift.0.hypot(pat.shift.1) * 1000.0, 9));
            params.push(json!({"name": name, "expr": expr, "model": false, "unit": "mm"}));
            cons[*k] = json!({"type": "pattern_spacing", "pattern": format!("pat{}", n + 1), "param": name, "value": value});
        }
        for c in cons.iter_mut() {
            let of = |k: &str| c[k].as_u64().and_then(|i| orbit.get(&i));
            if c["type"] == "equal" && of("a").is_some() && of("a") == of("b") { *c = Value::Null; }
        }
    }
    if found.is_empty() { return; }
    cons.retain(|c| !c.is_null());
    for (k, c) in cons.iter_mut().enumerate() { c["id"] = json!(format!("k{}", k + 1)); }
    for pat in found {
        let n = pat.rows[0].len();
        let pname = param_name(&sk.name, &pat.name);
        let mut instances = Vec::new();
        for i in 1..n {
            let start = cons.len();
            for (_, a, b) in pat.pairs.iter().filter(|x| x.0 == i) {
                let (centre, angle, offset) = match pat.turn {
                    Some((step, middle)) => (json!(middle.0), i as f64 * step, [0.0, 0.0]),
                    None => (Value::Null, 0.0, [pat.shift.0, pat.shift.1].map(|v| round(i as f64 * v * 1000.0, 9))),
                };
                cons.push(json!({"type": "pattern_point", "p": index[a], "q": index[b], "center": centre,
                                 "angle": angle, "offset": offset, "directions": [null, null]}));
            }
            for row in pat.rows.iter().filter(|row| row[0].starts_with('c')) {
                cons.push(json!({"type": "pattern_radius", "a": at(&row[0]), "b": at(&row[i])}));
            }
            let ids: Vec<String> = (start + 1..=cons.len()).map(|k| format!("k{k}")).collect();
            for (c, id) in cons[start..].iter_mut().zip(&ids) { c["id"] = json!(id); }
            let own = |pid: &u32| if index[pid] == 0 { "origin".to_string() } else { format!("p{pid}") };
            instances.push(json!({"constraints": ids, "curves": pat.rows.iter().map(|row| &row[i]).collect::<Vec<_>>(), "index": [i, 0],
                                  "points": pat.pairs.iter().filter(|x| x.0 == i).map(|(_, a, b)| [own(a), own(b)]).collect::<Vec<_>>()}));
        }
        let mut out = json!({"id": format!("pat{}", sk.patterns.len() + 1), "entities": pat.rows.iter().map(|row| &row[0]).collect::<Vec<_>>(),
            "instances": instances});
        match pat.turn {
            Some((step, middle)) => {
                out["count_expression"] = json!(pname);
                out["kind"] = json!({"type": "circular", "center": if middle.0 == 0 { 0 } else { middle.1 }, "count": n,
                                     "angle": 360.0, "alignment": "right", "reversed": step < 0.0});
            }
            None => {
                let length = pat.shift.0.hypot(pat.shift.1);
                let spacing = round(length * 1000.0, 9);
                out["expressions"] = json!({"count": pname});
                out["kind"] = json!({"type": "rectangular", "dir": [round(pat.shift.0 / length, 12) + 0.0, round(pat.shift.1 / length, 12) + 0.0],
                    "dir2": null, "direction": null, "direction2": null, "count": n, "spacing": spacing, "count2": 1,
                    "spacing2": spacing, "alignment": "right", "alignment2": "right", "reversed": false, "reversed2": false});
            }
        }
        sk.patterns.push(out);
        params.push(json!({"name": pname, "expr": n.to_string(), "model": true, "unit": ""}));
    }
}

/// A pattern two ways: two counts whose product is a circle and its copies, standing in a grid
/// from it. Each way's spacing is the dimension from the circle to its neighbour that way.
#[allow(clippy::too_many_arguments)]
fn write_grid(sk: &mut Sketch, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value],
              copies: &IndexMap<Handle, Vec<Handle>>, cons: &mut Vec<Value>, params: &mut Vec<Value>) -> bool {
    let mut names: Vec<(u32, String, usize)> = sk.counts.iter().filter(|(name, _)| sk.dims.iter().all(|d| d.name != **name))
        .map(|(name, &n)| (number(name), name.clone(), n as usize)).collect();
    names.sort();
    let [first, second] = &names[..] else { return false };
    if first.2 < 2 || second.2 < 2 { return false; }
    let Some((seed, others)) = copies.iter().find(|(_, v)| v.len() + 1 == first.2 * second.2) else { return false };
    let circle = |h: &Handle| {
        let cid = sk.curve_of.get(&curve_key(&h.cls, h.id))?;
        let &(centre, r) = sk.circles.get(cid.strip_prefix('c')?.parse::<usize>().ok()?.checked_sub(1)?)?;
        Some((cid.clone(), centre, r))
    };
    let Some(all) = std::iter::once(seed).chain(others).map(circle).collect::<Option<Vec<_>>>() else { return false };
    let (from, radius) = (p[&all[0].1], all[0].2);
    if all.iter().any(|c| (c.2 - radius).abs() > 1e-9 || !index.contains_key(&c.1)) { return false; }
    let mut ways: Vec<(f64, f64)> = all[1..].iter().map(|c| (p[&c.1].0 - from.0, p[&c.1].1 - from.1)).collect();
    ways.sort_by(|a, b| a.0.hypot(a.1).total_cmp(&b.0.hypot(b.1)));
    let Some(&s) = ways.first() else { return false };
    let Some(&t) = ways.iter().find(|t| (t.0 * s.1 - t.1 * s.0).abs() > 1e-9) else { return false };
    let place = |i: usize, j: usize, a: (f64, f64), b: (f64, f64)| {
        let at = (from.0 + i as f64 * a.0 + j as f64 * b.0, from.1 + i as f64 * a.1 + j as f64 * b.1);
        all.iter().position(|c| (p[&c.1].0 - at.0).hypot(p[&c.1].1 - at.1) < 1e-8)
    };
    // the way the first count runs, and the second's
    let Some((u, v, grid)) = [(s, t), (t, s)].into_iter().find_map(|(u, v)| {
        let grid: Vec<([usize; 2], usize)> = (0..first.2).flat_map(|i| (0..second.2).map(move |j| (i, j)))
            .map(|(i, j)| place(i, j, u, v).map(|c| ([i, j], c))).collect::<Option<_>>()?;
        Some((u, v, grid))
    }) else { return false };
    let at = |cid: &str| curves.iter().position(|c| c["id"] == cid).map(|i| i as u64);
    let Some(drawn) = all.iter().map(|c| at(&c.0)).collect::<Option<Vec<_>>>() else { return false };
    let id = format!("pat{}", sk.patterns.len() + 1);
    let length = |w: (f64, f64)| w.0.hypot(w.1);
    for (way, step, is_second) in [(u, grid.iter().find(|g| g.0 == [1, 0]), false), (v, grid.iter().find(|g| g.0 == [0, 1]), true)] {
        let Some(&(_, next)) = step else { return false };
        let ends = [from, p[&all[next].1]];
        let spot = |c: &Value, k: &str| c[k].as_u64().and_then(|i| index.iter().find(|x| *x.1 as u64 == i)).map(|x| p[x.0]);
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) < 1e-8;
        if let Some(c) = cons.iter_mut().find(|c| {
            let (Some(a), Some(b)) = (spot(c, "p"), spot(c, "q")) else { return false };
            c["type"].as_str().is_some_and(|t| t.starts_with("distance")) && c["param"].is_string()
                && (near(a, ends[0]) && near(b, ends[1]) || near(a, ends[1]) && near(b, ends[0]))
        }) {
            let mut spacing = json!({"type": "pattern_spacing", "pattern": id, "param": c["param"],
                                     "value": round(length(way) * 1000.0, 9), "id": c["id"]});
            if is_second { spacing["second"] = json!(true); }
            *c = spacing;
        }
    }
    cons.retain(|c| !(c["type"] == "equal" && c["a"].as_u64().is_some_and(|a| drawn.contains(&a))
        && c["b"].as_u64().is_some_and(|b| drawn.contains(&b))));
    for (k, c) in cons.iter_mut().enumerate() { c["id"] = json!(format!("k{}", k + 1)); }
    let own = |pid: u32| if index[&pid] == 0 { "origin".to_string() } else { format!("p{pid}") };
    let mut instances = Vec::new();
    for &([i, j], c) in grid.iter().filter(|g| g.0 != [0, 0]) {
        let start = cons.len();
        let offset = [i as f64 * u.0 + j as f64 * v.0, i as f64 * u.1 + j as f64 * v.1].map(|w| round(w * 1000.0, 9));
        cons.push(json!({"type": "pattern_point", "p": index[&all[0].1], "q": index[&all[c].1], "center": null,
                         "angle": 0.0, "offset": offset, "directions": [null, null]}));
        cons.push(json!({"type": "pattern_radius", "a": drawn[0], "b": drawn[c]}));
        let ids: Vec<String> = (start + 1..=cons.len()).map(|k| format!("k{k}")).collect();
        for (c, id) in cons[start..].iter_mut().zip(&ids) { c["id"] = json!(id); }
        instances.push(json!({"constraints": ids, "curves": [all[c].0], "index": [i, j],
                              "points": [[own(all[0].1), own(all[c].1)]]}));
    }
    let dir = |w: (f64, f64)| [round(w.0 / length(w), 12) + 0.0, round(w.1 / length(w), 12) + 0.0];
    let names = [param_name(&sk.name, &first.1), param_name(&sk.name, &second.1)];
    sk.patterns.push(json!({"id": id, "entities": [all[0].0], "instances": instances,
        "expressions": {"count": names[0], "count2": names[1]},
        "kind": {"type": "rectangular", "dir": dir(u), "dir2": dir(v), "direction": null, "direction2": null,
                 "count": first.2, "spacing": round(length(u) * 1000.0, 9), "count2": second.2,
                 "spacing2": round(length(v) * 1000.0, 9), "alignment": "right", "alignment2": "right",
                 "reversed": false, "reversed2": false}}));
    for (name, way) in names.into_iter().zip([first, second]) {
        params.push(json!({"name": name, "expr": way.2.to_string(), "model": true, "unit": ""}));
    }
    true
}

/// The number in a dimension's name ("D12").
fn number(name: &str) -> u32 {
    name.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0)
}

/// `patterns_at` with the curve handles as the file numbers them, then shifted to where the
/// sketch's curve ids start: the rows must still turn or shift onto each other.
#[allow(clippy::too_many_arguments)]
fn patterns_of(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value],
               copies: &IndexMap<Handle, Vec<Handle>>, count: usize, names: usize, cons: &[Value], others: &[Copies]) -> Vec<Copies> {
    std::iter::once(0).chain(curve_shifts(sk))
        .map(|shift| patterns_at(sk, p, index, curves, copies, shift, count, names, cons, others))
        .find(|found| !found.is_empty()).unwrap_or_default()
}

/// The patterns made by the rows of `count` curves; empty where any row is neither turned nor
/// shifted by equal steps, or shares curves or corners.
#[allow(clippy::too_many_arguments)]
fn patterns_at(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>, curves: &[Value],
               copies: &IndexMap<Handle, Vec<Handle>>, shift: i64, count: usize, names: usize, cons: &[Value],
               others: &[Copies]) -> Vec<Copies> {
    let id = |h: &Handle| sk.curve_of.get(&curve_key(&h.cls, u32::try_from(h.id as i64 + shift).ok()?)).cloned();
    let Some(mut rows) = copies.iter().filter(|(_, v)| v.len() == count - 1)
        .map(|(a, v)| std::iter::once(a).chain(v).map(id).collect::<Option<Vec<String>>>())
        .collect::<Option<Vec<_>>>() else { return Vec::new() };
    let flat: HashSet<&String> = rows.iter().flatten().collect();
    if rows.is_empty() || flat.len() != rows.iter().map(Vec::len).sum::<usize>()
        || flat.iter().any(|c| curves.iter().all(|x| x["id"] != c.as_str()))
        || flat.iter().any(|c| others.iter().any(|o| o.rows.iter().flatten().any(|x| x == *c))) { return Vec::new(); }
    let of = |cid: &str| cid[1..].parse::<usize>().unwrap() - 1;
    let points = |cid: &String| match &cid[..1] {
        "c" => vec![sk.circles[of(cid)].0],
        "a" => { let a = sk.arcs[of(cid)]; vec![a.2, a.0, a.1] }
        _ => { let l = sk.lines[of(cid)]; vec![l.0, l.1] }
    };
    if rows.iter().any(|row| row.iter().any(|c| c[..1] != row[0][..1]
        || c.starts_with('c') && (sk.circles[of(c)].1 - sk.circles[of(&row[0])].1).abs() > 1e-9)) { return Vec::new(); }
    let drawn = |row: &Vec<String>| row.iter().map(points).collect::<Vec<_>>();
    let middle = |centre: (f64, f64)| p.iter().filter(|(_, at)| (at.0 - centre.0).hypot(at.1 - centre.1) < 1e-8)
        .filter_map(|(pid, _)| index.get(pid).map(|&i| (i, *pid))).min();
    let (mut turning, mut shifted) = (Vec::new(), Vec::new());
    for (r, row) in rows.iter_mut().enumerate() {
        if full_turn(p, &[drawn(row)], count).is_some_and(|t| middle(t.1).is_some()) {
            turning.push(r);
        } else {
            let first = p[&points(&row[0])[0]];
            let far = |c: &String| { let q = p[&points(c)[0]]; (q.0 - first.0).hypot(q.1 - first.1) };
            row[1..].sort_by(|a, b| far(a).total_cmp(&far(b)));
            if straight(p, &[drawn(row)]).is_none() { return Vec::new(); }
            shifted.push(r);
        }
    }
    // turned curves: one pattern, or with several numbers one for each set of joined curves
    let mut sets: Vec<Vec<usize>> = Vec::new();
    for &r in &turning {
        let joined = |set: &Vec<usize>| names == 1
            || set.iter().any(|&s| points(&rows[s][0]).iter().any(|a| points(&rows[r][0]).contains(a)));
        let (mut with, apart): (Vec<_>, Vec<_>) = sets.into_iter().partition(joined);
        let mut set: Vec<usize> = with.drain(..).flatten().collect();
        set.push(r);
        sets = apart;
        sets.push(set);
    }
    sets.sort_by_key(|set| set.iter().min().copied());
    // shifted curves: a pattern for each spacing dimension; the rest go with an equal step
    let steps: HashMap<usize, ((f64, f64), Vec<(usize, u32, u32)>)> =
        shifted.iter().map(|&r| (r, straight(p, &[drawn(&rows[r])]).unwrap())).collect();
    let spacing = |r: usize| {
        let ((dx, dy), pairs) = &steps[&r];
        let length = dx.hypot(*dy) * 1000.0;
        cons.iter().enumerate().find_map(|(k, c)| {
            // by position: the dimension may sit on points of its own over the centres
            let at = |k: &str| c[k].as_u64().and_then(|i| index.iter().find(|x| *x.1 as u64 == i)).map(|x| p[x.0]);
            let (a, b) = (at("p")?, at("q")?);
            let near = |x: &u32, y: (f64, f64)| (p[x].0 - y.0).hypot(p[x].1 - y.1) < 1e-8;
            let next = pairs.iter().any(|&(i, x, y)| i == 1 && (near(&x, a) && near(&y, b) || near(&x, b) && near(&y, a)));
            if !next || !c["type"].as_str()?.starts_with("distance") || (c["value"].as_f64()? - length).abs() > 1e-6 { return None; }
            let dim = sk.dims.iter().find(|d| c["param"] == param_name(&sk.name, &d.name).as_str())?;
            Some((k, number(&dim.name)))
        })
    };
    let equal = |a: usize, b: usize| (steps[&a].0 .0 - steps[&b].0 .0).hypot(steps[&a].0 .1 - steps[&b].0 .1) < 1e-8;
    let mut lines: Vec<(Vec<usize>, Option<(usize, u32)>)> = Vec::new();
    for &r in &shifted {
        if let Some(dim) = spacing(r) { lines.push((vec![r], Some(dim))); }
    }
    for &r in &shifted {
        if lines.iter().any(|l| l.0.contains(&r)) { continue; }
        match lines.iter_mut().find(|l| equal(l.0[0], r)) {
            Some(l) => l.0.push(r),
            None => lines.push((vec![r], None)),
        }
    }
    lines.sort_by_key(|l| l.0.iter().min().copied());
    let mut out = Vec::new();
    for (set, turned, spacing) in sets.into_iter().map(|s| (s, true, None)).chain(lines.into_iter().map(|l| (l.0, false, l.1))) {
        let own: Vec<Vec<String>> = set.iter().map(|&r| rows[r].clone()).collect();
        let all: Vec<_> = own.iter().map(drawn).collect();
        let (turn, shift, pairs) = if turned {
            let Some((step, centre, mut pairs)) = full_turn(p, &all, count) else { return Vec::new() };
            let Some(middle) = middle(centre) else { return Vec::new() };
            // spokes meet at the centre: it stays where it is in every copy
            pairs.retain(|x| x.1 != x.2 || (p[&x.1].0 - centre.0).hypot(p[&x.1].1 - centre.1) > 1e-8);
            (Some((step, middle)), (0.0, 0.0), pairs)
        } else {
            let Some((shift, pairs)) = straight(p, &all) else { return Vec::new() };
            (None, shift, pairs)
        };
        let ends: HashSet<usize> = pairs.iter().map(|x| index[&x.2]).collect();
        if ends.len() != pairs.len() || ends.contains(&0) || pairs.iter().any(|x| ends.contains(&index[&x.1])) {
            return Vec::new();     // copies that share a corner
        }
        out.push(Copies { rows: own, pairs, turn, shift, spacing, name: String::new() });
    }
    out
}

/// Points the sketch's own curves are drawn through.
fn drawn_points(sk: &Sketch) -> HashSet<u32> {
    let mut drawn: HashSet<u32> = sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).flat_map(|(_, l)| [l.0, l.1]).collect();
    drawn.extend(sk.arcs.iter().flat_map(|a| [a.0, a.1, a.2]));
    drawn.extend(sk.circles.iter().map(|c| c.0));
    drawn
}

const DISTANCES: [&str; 5] = ["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist", "sgPntLineDist", "sgLLDist"];

/// A dimension's operands: point ids and curve ids.
type Operands = (Vec<u32>, Vec<String>);

/// The points and lines a dimension's handles name, points by record position (or, not `raw`, by
/// id) and line numbers `step` off the reader's; None when one names nothing read.
fn record_operands(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, d: &crate::features::Dim, step: i64, raw: bool) -> Option<Operands> {
    let (mut points, mut lines, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    for h in &d.handles {
        if !seen.insert((h.cls.clone(), h.id)) { continue; }
        match h.cls.as_str() {
            "sgPointHandle" => {
                let id = if raw { sk.raw_point_ids.get(h.id as usize).copied().flatten() } else { h.id.checked_add(1 + sk.handle_shift) };
                points.push(id.filter(|id| p.contains_key(id))?);
            }
            "sgLineHandle" => {
                let id = u16::try_from(h.id as i64 + step).ok()?;
                let cid = sk.curve_of.get(&("line".to_string(), id)).filter(|c| c.starts_with('l'))?;
                let n: usize = cid[1..].parse().ok()?;
                if n == 0 || n > sk.lines.len() { return None; }
                lines.push(cid.clone());
            }
            _ => return None,
        }
    }
    (points.len() + lines.len() == 2 && !(lines.len() == 2 && lines[0] == lines[1])).then_some((points, lines))
}

/// The class the operands measure exactly the value as, "" when more than one does, None when
/// none does.
fn measured_class(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, cls: &str, val: f64, (points, lines): &Operands) -> Option<String> {
    let val = val.abs();
    let ends: Vec<_> = lines.iter().map(|c| { let (a, b) = sk.lines[c[1..].parse::<usize>().unwrap() - 1]; (p[&a], p[&b]) }).collect();
    let ways: Vec<_> = ends.iter().map(|(a, b)| (b.0 - a.0, b.1 - a.1)).collect();
    if ways.iter().any(|w| w.0.hypot(w.1) < 1e-9) { return None; }
    if lines.is_empty() {
        let (a, b) = (p[&points[0]], p[&points[1]]);
        let (dx, dy) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
        let hits: Vec<&str> = [("sgPntPntDist", dx.hypot(dy)), ("sgPntPntHorDist", dx), ("sgPntPntVertDist", dy)]
            .into_iter().filter(|(_, m)| (m - val).abs() < 1e-9).map(|(k, _)| k).collect();
        if hits.contains(&cls) { return Some(cls.to_string()); }
        // a run along an axis is its own axis distance too
        let axis: Vec<&str> = hits.iter().copied().filter(|k| *k != "sgPntPntDist").collect();
        return match (&axis[..], &hits[..]) {
            ([one], _) | (_, [one]) => Some(one.to_string()),
            (_, []) => None,
            _ => Some(String::new()),
        };
    }
    if let [u, v] = ways[..] {
        if (u.0 * v.1 - u.1 * v.0).abs() > 1e-9 * u.0.hypot(u.1) * v.0.hypot(v.1) { return None; }
    }
    let ((x, y), (dx, dy)) = (ends.last().unwrap().0, *ways.last().unwrap());
    let q = points.first().map_or(ends[0].0, |id| p[id]);
    let m = ((q.0 - x) * dy - (q.1 - y) * dx).abs() / dx.hypot(dy);
    ((m - val).abs() < 1e-9).then(|| cls.to_string())
}

fn names_point(d: &crate::features::Dim) -> bool {
    d.handles.iter().any(|h| h.cls == "sgPointHandle")
}

/// Under one numbering, (how many of the sketch's distances with or without points measure right,
/// how many unwritten ones measure wrong, how many different values are right).
fn survey_operands(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, step: i64, pointed: bool, unwritten: &HashSet<&str>, raw: bool) -> (usize, usize, usize) {
    let (mut good, mut values, mut wrong) = (HashSet::new(), HashSet::new(), 0usize);
    for d in &sk.dims {
        if !DISTANCES.contains(&d.cls.as_str()) || !d.value.is_finite() || pointed != names_point(d) { continue; }
        let Some(got) = record_operands(sk, p, d, step, raw) else { continue };
        let kind = measured_class(sk, p, &d.cls, d.value, &got);
        if kind.as_deref().is_some_and(|k| !k.is_empty()) && d.value.abs() > 1e-9 {
            let mut hs: Vec<(String, u32)> = d.handles.iter().map(|h| (h.cls.clone(), h.id)).collect();
            hs.sort();
            hs.dedup();
            let v = (d.value * 1e9).round() as i64;
            good.insert((hs, v));
            values.insert(v);
        } else if kind.is_none() && unwritten.contains(d.name.as_str()) {
            wrong += 1;
        }
    }
    (good.len(), wrong, values.len())
}

/// Whether the sketch's point handles are positions in its list of point records rather than
/// point ids, by which its own distances measure right more often.
fn points_by_position(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>) -> bool {
    let best = |raw| [0, 1, -1].into_iter().map(|step| survey_operands(sk, p, step, true, &HashSet::new(), raw))
        .map(|(good, _, values)| if values > 1 { good } else { 0 }).max().unwrap();
    let raw = best(true);
    raw >= 2 && raw > best(false)
}

/// Readings of unwritten dimensions by the position of the points in the sketch's own list of
/// point records, the numbering the curve records use for their end points. A line's handle is
/// its curve record's number, for the whole sketch the same step off the reader's. The class a
/// distance is stored under does not always say along what it is measured, so its value decides,
/// when it fits one way only. Read only where the sketch bears it out: two or more of its
/// dimensions measure exactly their value this way, and no unwritten one measures something else.
/// One value alone proves nothing, unless some measure wrong at every other step.
fn record_position_dimensions(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, remaining: &[crate::features::Dim]) -> HashMap<String, (String, Operands)> {
    let names: HashSet<&str> = remaining.iter().map(|d| d.name.as_str()).collect();
    let mut out = HashMap::new();
    for pointed in [true, false] {
        // the step most dimensions agree on; the reader's own where they don't say
        let votes = [0i64, 1, -1].map(|step| (survey_operands(sk, p, step, pointed, &names, true), step));
        let ((good, wrong, values), step) = votes.into_iter()
            .max_by_key(|&((good, wrong, _), step)| (good, std::cmp::Reverse(wrong), std::cmp::Reverse(step.abs()), step)).unwrap();
        let alone = votes.iter().all(|&((_, w, _), s)| s == step || w > 0);
        if good < 2 || wrong > 0 || (values < 2 && !alone) { continue; }
        for d in remaining {
            if !DISTANCES.contains(&d.cls.as_str()) || !d.value.is_finite() || pointed != names_point(d) { continue; }
            let Some(got) = record_operands(sk, p, d, step, true) else { continue };
            let Some(kind) = measured_class(sk, p, &d.cls, d.value, &got) else { continue };
            if kind.is_empty() || matches!(got.0[..], [a, b] if a == b || are_arc_endpoints(sk, a, b)) { continue; }
            out.insert(d.name.clone(), (kind, got));
        }
    }
    out
}

/// Whether two lines not parallel, so with no distance, lie at exactly this angle (rad): the
/// dimension is an angle whatever class it is stored under.
fn stored_as_distance(sk: &Sketch, p: &IndexMap<u32, (f64, f64)>, crv: &[(String, u16)], val: f64) -> bool {
    let mut ways = Vec::new();
    for c in crv {
        let Some(n) = sk.curve_of.get(c).filter(|_| c.0 == "line").and_then(|cid| cid.strip_prefix('l')?.parse::<usize>().ok()) else { return false };
        let Some(&(a, b)) = n.checked_sub(1).and_then(|n| sk.lines.get(n)) else { return false };
        let (Some(a), Some(b)) = (p.get(&a), p.get(&b)) else { return false };
        ways.push((b.0 - a.0, b.1 - a.1));
    }
    let [u, v] = ways[..] else { return false };
    if (u.0 * v.1 - u.1 * v.0).abs() <= 1e-9 * u.0.hypot(u.1) * v.0.hypot(v.1) || !(0.0 < val && val < std::f64::consts::PI) { return false; }
    let turn = v.1.atan2(v.0) - u.1.atan2(u.0);
    [turn, -turn].iter().any(|t| {
        let k = (t - val) / std::f64::consts::PI;
        ((k - k.round()) * std::f64::consts::PI).abs() < 1e-9
    })
}

// Diameter dimensions can reference the vertical origin axis, which has no
// curve record. Require independent dimensions to corroborate the same axis.
fn vertical_origin_diameters(sk: &Sketch) -> HashMap<String, u32> {
    if !sk.origin_external || sk.srec_geom.is_empty() || !sk.lines.iter().any(|(a, b)| {
        match (sk.points.get(a), sk.points.get(b)) {
            (Some(a), Some(b)) => a.0.abs() < 1e-12 && b.0.abs() < 1e-12 && (a.1 - b.1).abs() > 1e-9,
            _ => false,
        }
    }) { return HashMap::new(); }
    let mut groups: HashMap<u32, Vec<(&crate::features::Dim, Option<u32>)>> = HashMap::new();
    for d in &sk.dims {
        if d.cls != "sgPntLineDist" || !sk.diameter_names.contains(&d.name) || d.handles.len() != 2 { continue; }
        let point = d.handles.iter().find(|h| h.cls == "sgPointHandle");
        let line = d.handles.iter().find(|h| h.cls == "sgLineHandle");
        let (Some(point), Some(line)) = (point, line) else { continue };
        if line.id == 0 || line.id > u16::MAX as u32 || sk.srec_geom.contains_key(&curve_key("line", line.id)) { continue; }
        let pid = sk.raw_point_ids.get(point.id as usize).copied().flatten();
        groups.entry(line.id).or_default().push((d, pid));
    }
    let mut out = HashMap::new();
    for group in groups.values().filter(|g| g.len() >= 2) {
        let mut radii = Vec::<f64>::new();
        let mut matches = Vec::new();
        for (d, pid) in group {
            let Some((pid, (x, _))) = pid.and_then(|pid| sk.points.get(&pid).map(|p| (pid, *p))) else { break };
            if !d.value.is_finite() || !x.is_finite() || d.value <= 0.0 || x.abs() < 1e-9 || (2.0 * x.abs() - d.value).abs() >= 1e-9 { break; }
            if !radii.iter().any(|r| (r - x.abs()).abs() < 1e-9) { radii.push(x.abs()); }
            matches.push((d.name.clone(), pid));
        }
        if matches.len() == group.len() && radii.len() >= 2 { out.extend(matches); }
    }
    out
}

/// A horizontal centreline through the origin that reads no curve, told by the diameters
/// measured from it: two or more, each twice the height of a horizontal line.
fn horizontal_origin_axis(sk: &Sketch) -> Option<u32> {
    if !sk.origin_external { return None; }
    let horizontal = |h: u32| sk.relations.iter().any(|r| r.kind == 4 && r.groups.iter().any(|g| g.len() == 1 && g[0].cls == "line" && g[0].id == h));
    let height = |h: u32| -> Option<f64> {
        let id = sk.curve_of.get(&curve_key("line", h))?.strip_prefix('l')?.parse::<usize>().ok()?;
        let &(a, b) = sk.lines.get(id.checked_sub(1)?)?;
        let (a, b) = (sk.points.get(&a)?.1, sk.points.get(&b)?.1);
        ((a - b).abs() < 1e-9).then_some(a.abs())
    };
    let mut groups: HashMap<u32, Vec<f64>> = HashMap::new();
    for d in sk.dims.iter().filter(|d| d.cls == "sgLLDist" && sk.diameter_names.contains(&d.name) && d.handles.len() == 2) {
        if d.handles.iter().any(|h| h.cls != "sgLineHandle") { continue; }
        for (axis, line) in [(d.handles[0].id, d.handles[1].id), (d.handles[1].id, d.handles[0].id)] {
            // (no curve, or one drawn from its record along the origin)
            let on_origin = !sk.curve_of.contains_key(&curve_key("line", axis)) || height(axis).is_some_and(|y| y < 1e-9);
            if axis != 0 && on_origin && horizontal(axis) {
                if let Some(y) = height(line).filter(|y| *y > 1e-9 && (2.0 * y - d.value.abs()).abs() < 1e-9) {
                    let seen = groups.entry(axis).or_default();
                    if !seen.iter().any(|v| (v - y).abs() < 1e-9) { seen.push(y); }
                }
            }
        }
    }
    let mut found = groups.into_iter().filter(|(_, ys)| ys.len() >= 2).map(|(h, _)| h);
    found.next().filter(|_| found.next().is_none())
}

/// The sketch's dimensions as SolidCraft driving dimensions, each with a model parameter named
/// after the SolidWorks one; a dimension whose value doesn't match a reading is left out.
/// The dimension loop, run twice: phase 1 with the point handles' curve table and the
/// value searches; phase 2 (per unwritten dimension, with the curve records' numbering
/// overlaid) without them — they ran in phase 1, and the materialized record curves
/// would only add candidates.
#[allow(clippy::too_many_arguments)]
fn run_dims(sk: &mut Sketch, dims: &[crate::features::Dim], index: &IndexMap<u32, usize>, curves: &mut Vec<Value>,
            cons: &mut Vec<Value>, params: &mut Vec<Value>,
            offset_done: &mut HashSet<String>, origin_horizontal: bool, phase2: bool) -> Vec<crate::features::Dim> {
    let mut unwritten: Vec<crate::features::Dim> = Vec::new();
    let cindex: HashMap<String, usize> = curves.iter().enumerate().map(|(n, c)| (c["id"].as_str().unwrap().to_string(), n)).collect();
    let mut p = sk.points.clone();
    p.entry(0).or_insert((0.0, 0.0));
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    // (point handles name point h + 1, shifted where the sketch's ids start later)
    let shift = sk.handle_shift;
    let mut origin: Vec<u32> = vec![0];
    origin.extend(sk.origin_point());
    let pidx = |pid: u32| -> Option<usize> { if origin.contains(&pid) { Some(0) } else { index.get(&pid).copied() } };
    let vertical = vertical_origin_diameters(sk);
    let axis = horizontal_origin_axis(sk);
    let mut by_record = if phase2 { HashMap::new() } else { record_line_dimensions(sk, &p) };
    // what the reader found a dimension's last record to measure exactly comes before any search
    let mut between: HashMap<String, (String, u32, u32)> = HashMap::new();
    let mut gaps: HashMap<String, [(u32, u32, bool); 2]> = HashMap::new();
    let mut turns: HashMap<String, [(u32, u32, bool, bool); 2]> = HashMap::new();
    let rounds = if phase2 { HashMap::new() } else { record_rounds(sk, &p) };
    for m in sk.measured.iter().filter(|m| !phase2 && dims.iter().any(|d| d.name == m.name)) {
        if m.handles[0].cls == "sgArcHandle" {
            let ring = |h: &Handle| sk.record_circles.get(h.id as usize).copied().flatten();
            if let [Some(a), Some(b)] = [ring(&m.handles[0]), ring(&m.handles[1])] { gaps.insert(m.name.clone(), [a, b]); }
        } else if DISTANCES[..3].contains(&m.cls.as_str()) {
            let at = |h: &Handle| sk.raw_point_ids.get(h.id as usize).copied().flatten();
            if let [Some(a), Some(b)] = [at(&m.handles[0]), at(&m.handles[1])] {
                between.insert(m.name.clone(), (m.cls.clone(), a, b));
            }
        } else if m.cls == "sgAnglDim" {
            let line = |h: &Handle| sk.record_lines.get(h.id as usize).copied().flatten();
            if let [Some(a), Some(b)] = [line(&m.handles[0]), line(&m.handles[1])] { turns.insert(m.name.clone(), [a, b]); }
        } else if let Some(Some((reading, _))) = record_line_reading(sk, &p, m) {
            by_record.insert(m.name.clone(), reading);
        }
    }
    for d in dims.iter().cloned() {
        let mut curve_seen = HashSet::new();
        let mut crv: Vec<(String, u16)> = d
            .handles
            .iter()
            .filter(|h| h.cls == "sgLineHandle" || h.cls == "sgArcHandle")
            .map(|h| curve_key(if h.cls == "sgLineHandle" { "line" } else { "arc" }, h.id))
            .filter(|key| curve_seen.insert(key.clone()))
            .collect();
        // a handle whose class wasn't read takes the curve table's, where exactly one fits
        for h in d.handles.iter().filter(|h| h.cls.is_empty()) {
            let (lk, ak) = (curve_key("line", h.id), curve_key("arc", h.id));
            let (has_l, has_a) = (sk.curve_of.contains_key(&lk), sk.curve_of.contains_key(&ak));
            if has_l != has_a {
                let key = if has_l { lk } else { ak };
                if !crv.contains(&key) {
                    crv.push(key);
                }
            }
        }
        let (val, mut cls) = (d.value, d.cls.as_str());
        if DISTANCES.contains(&cls) && !names_point(&d) && crv.len() == 2 && stored_as_distance(sk, &p, &crv, val) {
            cls = "sgAnglDim";
        }
        let mm = val * 1000.0;
        let mut con: Option<Map<String, Value>> = None;
        if let Some((kind, c)) = rounds.get(&d.name).and_then(|(kind, cid)| Some((kind, *cindex.get(cid)?))) {
            let pname = param_name(&sk.name, &d.name);
            cons.push(json!({"type": kind, "c": c, "id": format!("k{}", cons.len() + 1), "param": pname, "value": round(mm, 9)}));
            params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
            continue;
        }
        if let Some(pid) = vertical.get(&d.name).copied() {
            if let Some(pi) = pidx(pid) {
                let (first, second) = if p[&pid].0 >= 0.0 { (0, pi) } else { (pi, 0) };
                let pname = param_name(&sk.name, &d.name);
                let radial = format!("{pname}_radial");
                cons.push(json!({"type": "distance_x", "p": first, "q": second,
                    "id": format!("k{}", cons.len() + 1), "param": radial, "value": round(mm.abs() / 2.0, 9)}));
                params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
                params.push(json!({"name": radial, "expr": format!("{pname} / 2"), "model": true, "unit": "mm"}));
                continue;
            }
        }
        if let Some(reading) = by_record.get(&d.name) {
            let from = pidx(reading.0.first().copied().unwrap_or(reading.1[0].0));
            if write_record_line(sk, &d.name, mm, reading, from, index, curves, cons, params) { continue; }
        }
        if gaps.get(&d.name).is_some_and(|rings| write_gap(sk, &d.name, mm.abs(), rings, &p, index, curves, cons, params)) { continue; }
        if turns.get(&d.name).is_some_and(|lines| write_turn(sk, &d.name, val, lines, &p, index, curves, cons, params)) { continue; }
        if let Some((kind, a, b)) = between.get(&d.name) {
            // along one axis two classes fit: the one it is stored under stands
            let stored = if DISTANCES[..3].contains(&cls) { point_distance(cls, val, *a, *b, &p, pidx) } else { None };
            if let Some(mut c) = stored.or_else(|| point_distance(kind, val, *a, *b, &p, pidx)) {
                let pname = param_name(&sk.name, &d.name);
                c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                c.insert("param".into(), json!(pname));
                c.insert("value".into(), json!(round(mm, 9)));
                cons.push(Value::Object(c));
                params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
                continue;
            }
        }
        let on_axis = axis.is_some_and(|a| d.handles.iter().any(|h| h.cls == "sgLineHandle" && h.id == a));
        if on_axis || (origin_horizontal && ["sgLLDist", "sgPntLineDist"].contains(&cls) && crv.iter().any(|(kind, h)| kind == "line" && *h == 0)) {
            let factor = if sk.diameter_names.contains(&d.name) { 2.0 } else { 1.0 };
            if cls == "sgLLDist" {
                let other: Vec<String> = crv.iter().filter(|(_, h)| (*h != 0 || axis.is_some()) && axis != Some(u32::from(*h)) && sk.curve_of.contains_key(&("line".into(), *h))).map(|(_kind, h)| sk.curve_of[&("line".into(), *h)].clone()).collect();
                if other.len() == 1 && other[0].starts_with('l') && cindex.contains_key(&other[0]) {
                    if let Some(&(a, b)) = other[0][1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) {
                        if (p[&a].1 - p[&b].1).abs() < 1e-9 {
                            for pid in [a, b] {
                                if (p[&pid].1.abs() * factor - val.abs()).abs() < 1e-9 {
                                    if let Some(pi) = pidx(pid) {
                                        let (first, second) = if p[&pid].1 >= 0.0 { (0, pi) } else { (pi, 0) };
                                        con = Some(obj(json!({"type": "distance_y", "p": first, "q": second})));
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                let pts = dimension_point_options(&d.handles, &p, &order, shift, "offset");
                if pts.len() == 1 && pts[0].len() == 1 {
                    let pid = pts[0][0];
                    if (p[&pid].1.abs() * factor - val.abs()).abs() < 1e-9 {
                        if let Some(pi) = pidx(pid) {
                            let (first, second) = if p[&pid].1 >= 0.0 { (0, pi) } else { (pi, 0) };
                            con = Some(obj(json!({"type": "distance_y", "p": first, "q": second})));
                        }
                    }
                }
            }
            if con.is_some() && factor == 2.0 {
                let pname = param_name(&sk.name, &d.name);
                let radial = format!("{pname}_radial");
                let mut c = con.take().unwrap();
                c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                c.insert("param".into(), json!(radial.clone()));
                c.insert("value".into(), json!(round(mm.abs() / 2.0, 9)));
                cons.push(Value::Object(c));
                params.push(json!({"name": pname.clone(), "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
                params.push(json!({"name": radial, "expr": format!("{pname} / 2"), "model": true, "unit": "mm"}));
                continue;
            }
        } else if ["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"].contains(&cls) && !crv.iter().any(|(kind, _)| kind == "arc")
            && (crv.is_empty() || !crv.iter().all(|(kind, _)| kind == "line")) {
            for mode in ["offset", "direct", "position", "position1"] {
                if con.is_some() { break; }
                let pts = dimension_point_options(&d.handles, &p, &order, shift, mode);
                let mut matches = IndexMap::new();
                if pts.len() == 2 && pts.iter().all(|options| !options.is_empty()) {
                    for &a in &pts[0] {
                        for &b in &pts[1] {
                            if let Some(candidate) = point_distance(cls, val, a, b, &p, pidx) {
                                if let Ok(key) = serde_json::to_string(&candidate) {
                                    matches.entry(key).or_insert(candidate);
                                }
                            }
                        }
                    }
                }
                let matched = !matches.is_empty();
                if matches.len() == 1 {
                    con = matches.into_iter().next().map(|(_, value)| value);
                }
                if matched {
                    break;
                }
            }
        } else if cls == "sgPntPntDist" && crv.len() == 2 && crv.iter().all(|(kind, h)| kind == "arc" && sk.curve_of.contains_key(&(kind.clone(), *h))) {
            let mut centres = Vec::new();
            for curve in &crv {
                let cid = &sk.curve_of[curve];
                if cid.starts_with('a') {
                    if let Some(&(_a, _b, ctr)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.arcs.get(n.saturating_sub(1))) {
                        centres.push(ctr);
                    }
                } else if cid.starts_with('c') {
                    if let Some(&(ctr, _r)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.circles.get(n.saturating_sub(1))) {
                        centres.push(ctr);
                    }
                }
            }
            if centres.len() == 2 && centres[0] != centres[1] {
                con = point_distance(cls, val, centres[0], centres[1], &p, pidx);
            }
            // one centre, or two held on one spot: the distance is the gap between the rims
            if con.is_none() && centres.len() == 2 {
                con = concentric_gap(sk, &crv, &cindex, val);
            }
        } else if ["sgPntPntDist", "sgPntLineDist"].contains(&cls) && crv.len() == 2 && crv.iter().all(|(kind, _)| kind == "line") {
            let mut matches = Vec::new();
            for curve in crv.iter().filter(|_| cls == "sgPntPntDist") {
                if let Some(cid) = sk.curve_of.get(curve).filter(|cid| cid.starts_with('l')) {
                    if let Some(&(a, b)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) {
                        if (dist(p[&a], p[&b]) - val).abs() < 1e-9 {
                            matches.push((a, b));
                        }
                    }
                }
            }
            if matches.len() == 1 {
                con = point_distance(cls, val, matches[0].0, matches[0].1, &p, pidx);
            } else if crv.len() == 2 && crv.iter().all(|curve| sk.curve_of.contains_key(curve)) {
                let cids = crv.iter().map(|curve| sk.curve_of[curve].clone()).collect::<Vec<_>>();
                if cids[0] != cids[1] && cids.iter().all(|cid| cid.starts_with('l') && cindex.contains_key(cid)) {
                    let lines = cids.clone().into_iter().map(|cid| cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1)).copied())).collect::<Vec<_>>();
                    if let [Some((a, b)), Some((c, d))] = lines.as_slice() {
                        let (pa, pb, pc, pd) = (p[a], p[b], p[c], p[d]);
                        let (u, v) = ((pb.0 - pa.0, pb.1 - pa.1), (pd.0 - pc.0, pd.1 - pc.1));
                        let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
                        if lu > 0.0 && lv > 0.0 && (u.0 * v.1 - u.1 * v.0).abs() <= 1e-9 * lu * lv {
                            for pid in [a, b] {
                                let distance = ((p[pid].0 - pc.0) * v.1 - (p[pid].1 - pc.1) * v.0).abs() / lv;
                                if (distance - val.abs()).abs() < 1e-9 && pidx(*pid).is_some() {
                                    cons.push(json!({"type": "parallel", "a": cindex[&cids[0]], "b": cindex[&cids[1]], "id": format!("k{}", cons.len() + 1)}));
                                    con = Some(obj(json!({"type": "point_line_distance", "p": pidx(*pid).unwrap(), "l": cindex[&cids[1]]})));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        } else if cls == "sgCircleDim" && crv.len() == 1 && crv[0].0 == "arc" && sk.curve_of.contains_key(&crv[0]) {
            let cid = sk.curve_of[&crv[0]].clone();
            let c = &curves[cindex[&cid]];
            let mut r = c.get("r").and_then(Value::as_f64);
            if r.is_none() {
                // an arc: its radius from its points
                // (a curve read as something else than an arc has no centre: no radius to give)
                let at = |key: &str| c[key].as_u64().and_then(|i| index.iter().find(|(_, v)| **v == i as usize).map(|(k, _)| *k));
                let (ctr, st) = (at("c"), at("a"));
                if let (Some(ctr), Some(st)) = (ctr, st) {
                    r = Some(dist(p[&st], p[&ctr]) * 1000.0);
                }
            }
            if let Some(r) = r {
                if (r - mm).abs() < 1e-6 {
                    con = Some(obj(json!({"type": "radius", "c": cindex[&cid]})));
                } else if (2.0 * r - mm).abs() < 1e-6 {
                    con = Some(obj(json!({"type": "diameter", "c": cindex[&cid]})));
                }
            }
        } else if (cls == "sgPntLineDist" || cls == "sgPntPntDist") && crv.len() == 2 && crv[0].0 != crv[1].0 && crv.iter().any(|(k, _)| k == "arc") && crv.iter().any(|(k, h)| k == "line" && *h == 0 && !sk.curve_of.contains_key(&(k.clone(), *h))) {
            // "line" handle 0 is the sketch origin (mirrors Python design.py sgPntLineDist/sgPntPntDist
            // branch): the sketch reads no real lines, so this handle names the origin. Resolve the arc
            // centre, locate the origin point, and emit the point-to-point distance when it equals value.
            let centre = crv.iter()
                .find(|(k, _)| k == "arc")
                .and_then(|arc_key| sk.curve_of.get(arc_key).cloned())
                .and_then(|cid| {
                    let n: usize = cid.chars().skip(1).take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0);
                    if n < 1 {
                        return None;
                    }
                    if cid.starts_with('c') {
                        sk.circles.get(n - 1).map(|c| c.0)
                    } else if cid.starts_with('a') {
                        sk.arcs.get(n - 1).map(|a| a.2)
                    } else {
                        None
                    }
                });
            // Coincident sketch points can move. Only index zero is the fixed origin.
            if let Some(centre) = centre {
                if let (Some(&(x, y)), Some(q)) = (p.get(&centre), pidx(centre)) {
                    if q != 0 && (x.hypot(y) - val).abs() < 1e-9 {
                        con = Some(obj(json!({"type": "distance", "p": 0, "q": q})));
                    }
                }
            }
        } else if cls == "sgPntLineDist" && crv.len() == 2 && crv.iter().any(|(kind, _)| kind == "arc") && crv.iter().any(|(kind, _)| kind == "line") && crv.iter().all(|key| sk.curve_of.contains_key(key)) {
            let arc_key = crv.iter().find(|(kind, _)| kind == "arc").unwrap();
            let line_key = crv.iter().find(|(kind, _)| kind == "line").unwrap();
            let arc_cid = &sk.curve_of[arc_key];
            let line_cid = &sk.curve_of[line_key];
            let centre = if arc_cid.starts_with('a') {
                arc_cid[1..].parse::<usize>().ok().and_then(|n| sk.arcs.get(n.saturating_sub(1))).map(|a| a.2)
            } else if arc_cid.starts_with('c') {
                arc_cid[1..].parse::<usize>().ok().and_then(|n| sk.circles.get(n.saturating_sub(1))).map(|c| c.0)
            } else {
                None
            };
            if let (Some(centre), true) = (centre, line_cid.starts_with('l') && cindex.contains_key(line_cid)) {
                if let Some(&(a, b)) = line_cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) {
                    let points = &p;
                    let (pa, pb, p) = (p[&a], p[&b], p[&centre]);
                    let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
                    let length = dx.hypot(dy);
                    let distance = if length > 0.0 { ((p.0 - pa.0) * dy - (p.1 - pa.1) * dx).abs() / length } else { -1.0 };
                    // else to the circle's edge, its far side or its near one
                    let n = arc_cid[1..].parse::<usize>().ok().and_then(|n| n.checked_sub(1));
                    let radius = match n {
                        Some(n) if arc_cid.starts_with('c') => sk.circles.get(n).map(|c| c.1),
                        Some(n) => sk.arcs.get(n).map(|a| dist(points[&a.0], p)),
                        None => None,
                    };
                    if (distance - val).abs() < 1e-9 {
                        if let Some(pi) = pidx(centre) {
                            con = Some(obj(json!({"type": "point_line_distance", "p": pi, "l": cindex[line_cid]})));
                        }
                    } else if let (Some(r), Some(&c)) = (radius, cindex.get(arc_cid)) {
                        let far = (distance + r - val).abs() < 1e-9;
                        if distance >= 0.0 && (far || (distance - r - val).abs() < 1e-9) {
                            con = Some(obj(json!({"type": "line_circle_distance", "c": c, "l": cindex[line_cid], "far": far})));
                        }
                    }
                }
            }
        } else if ["sgPntLineDist", "sgPntPntDist"].contains(&cls) && crv.len() == 1 && crv[0].0 == "line" && d.handles.iter().filter(|h| h.cls == "sgPointHandle").count() == 1 {
            let mut direct_ambiguous = false;
            for mode in ["offset", "direct", "position", "position1"] {
                let pts = dimension_point_options(&d.handles, &p, &order, shift, mode);
                let mut matches = IndexMap::new();
                for options in &pts {
                    for &pid in options {
                        for curve in &crv {
                            if curve.0 != "line" {
                                continue;
                            }
                            let Some(cid) = sk.curve_of.get(curve) else { continue };
                            let Some(&ci) = cindex.get(cid) else { continue };
                            let Some(&(a, b)) = cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1))) else { continue };
                            let (pa, pb) = (p[&a], p[&b]);
                            let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
                            let length = dx.hypot(dy);
                            let distance = if length > 0.0 { ((p[&pid].0 - pa.0) * dy - (p[&pid].1 - pa.1) * dx).abs() / length } else { -1.0 };
                            if let Some(pi) = pidx(pid) {
                                if (distance - val).abs() < 1e-9 {
                                    let candidate = obj(json!({"type": "point_line_distance", "p": pi, "l": ci}));
                                    if let Ok(key) = serde_json::to_string(&candidate) {
                                        matches.entry(key).or_insert(candidate);
                                    }
                                }
                            }
                        }
                    }
                }
                let matched = !matches.is_empty();
                direct_ambiguous = matches.len() > 1;
                if matches.len() == 1 {
                    con = matches.into_iter().next().map(|(_, value)| value);
                }
                if matched {
                    break;
                }
            }
            if con.is_none() && !direct_ambiguous && !phase2 {
                // Check shifted curve handles only after the direct reading fails.
                // The saved distance must identify one point and one emitted line.
                // A line that has a number of its own is no reading of a handle that names none.
                let shifts = curve_shifts(sk);
                let named = named_lines(sk, &d.handles);
                for mode in ["offset", "direct", "position", "position1"] {
                    let mut matches = HashMap::new();
                    for options in dimension_point_options(&d.handles, &p, &order, 0, mode) {
                        for pid in options {
                            let Some(pi) = pidx(pid) else { continue };
                            let Some(&point) = p.get(&pid) else { continue };
                            for shift in &shifts {
                                let h = crv[0].1 as i64 + shift;
                                if !(0..=u16::MAX as i64).contains(&h) { continue; }
                                let Some(cid) = sk.curve_of.get(&("line".into(), h as u16)) else { continue };
                                if *shift != 0 && named.contains(cid) { continue; }
                                let Some(&ci) = cindex.get(cid) else { continue };
                                let Some(n) = cid.strip_prefix('l').and_then(|v| v.parse::<usize>().ok()) else { continue };
                                let Some(&(a, b)) = n.checked_sub(1).and_then(|n| sk.lines.get(n)) else { continue };
                                let (Some(&pa), Some(&pb)) = (p.get(&a), p.get(&b)) else { continue };
                                let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
                                let length = dx.hypot(dy);
                                if length > 0.0 && (((point.0 - pa.0) * dy - (point.1 - pa.1) * dx).abs() / length - val).abs() < 1e-9 {
                                    matches.insert((pi, ci), obj(json!({"type": "point_line_distance", "p": pi, "l": ci})));
                                }
                            }
                        }
                    }
                    if !matches.is_empty() {
                        if matches.len() == 1 { con = matches.into_values().next(); }
                        break;
                    }
                }
            }
        } else if cls == "sgAnglDim" && crv.len() == 2 && crv.iter().all(|(kind, h)| kind == "line" && sk.curve_of.contains_key(&(kind.clone(), *h))) {
            let cids = [sk.curve_of[&crv[0]].clone(), sk.curve_of[&crv[1]].clone()];
            if val.is_finite() && val > 0.0 && val < 2.0*std::f64::consts::PI
                && cids[0] != cids[1] && cids.iter().all(|cid| cid.starts_with('l') && cindex.contains_key(cid)) {
                let lines = cids.clone().map(|cid| cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1)).copied()));
                if let [Some((a0, b0)), Some((a1, b1))] = lines {
                    if let Some((swap, flip)) = angle_fit([p[&a0], p[&b0]], [p[&a1], p[&b1]], val) {
                        con = Some(obj(json!({"type": "angle", "a": cindex[&cids[swap as usize]], "b": cindex[&cids[!swap as usize]], "flip": flip})));
                    }
                }
            }
        } else if cls == "sgLLDist" && crv.len() == 2 && crv.iter().all(|c| sk.curve_of.contains_key(c)) {
            let cids = [sk.curve_of[&crv[0]].clone(), sk.curve_of[&crv[1]].clone()];
            if cids[0] != cids[1] && cids.iter().all(|cid| cid.starts_with('l') && cindex.contains_key(cid)) {
                let lines = cids.clone().map(|cid| cid[1..].parse::<usize>().ok().and_then(|n| sk.lines.get(n.saturating_sub(1)).copied()));
                if let [Some((a, b)), Some((c, d))] = lines {
                    let (pa, pb, pc, pd) = (p[&a], p[&b], p[&c], p[&d]);
                    let (u, v) = ((pb.0 - pa.0, pb.1 - pa.1), (pd.0 - pc.0, pd.1 - pc.1));
                    let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
                    if lu > 0.0 && lv > 0.0 && (u.0 * v.1 - u.1 * v.0).abs() <= 1e-9 * lu * lv {
                        for pid in [a, b] {
                            let distance = ((p[&pid].0 - pc.0) * v.1 - (p[&pid].1 - pc.1) * v.0).abs() / lv;
                            if (distance - val.abs()).abs() < 1e-9 {
                                if let Some(pi) = pidx(pid) {
                                    cons.push(json!({"type": "parallel", "a": cindex[&cids[0]], "b": cindex[&cids[1]], "id": format!("k{}", cons.len() + 1)}));
                                    con = Some(obj(json!({"type": "point_line_distance", "p": pi, "l": cindex[&cids[1]]})));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        if !phase2
            && con.is_none()
            && ["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"].contains(&cls)
            && d.handles.iter().filter(|h| h.cls == "sgPointHandle").count() == 2
        {
            // the handles resolved to no points that fit: the pair is found by the saved value —
            // two emitted point positions at exactly that measure, and only one such pair
            let mut reps: IndexMap<(i64, i64), u32> = IndexMap::new();
            let mut sorted_pids: Vec<u32> = p.keys().copied().collect();
            sorted_pids.sort_unstable();
            for pid in sorted_pids {
                if pidx(pid).is_some() {
                    let key = ((p[&pid].0 * 1e9).round() as i64, (p[&pid].1 * 1e9).round() as i64);
                    reps.entry(key).or_insert(pid);
                }
            }
            let mut keys: Vec<(i64, i64)> = reps.keys().copied().collect();
            keys.sort_unstable();
            let ids: Vec<u32> = keys.iter().map(|k| reps[k]).collect();
            let mut matches: Vec<(u32, u32)> = Vec::new();
            for x in 0..ids.len() {
                for y in (x + 1)..ids.len() {
                    let (a, b) = (ids[x], ids[y]);
                    let ((ax, ay), (bx, by)) = (p[&a], p[&b]);
                    let meas = if cls == "sgPntPntDist" { (bx - ax).hypot(by - ay) } else if cls == "sgPntPntHorDist" { (bx - ax).abs() } else { (by - ay).abs() };
                    if (meas - val).abs() < 1e-9 {
                        matches.push((a, b));
                    }
                }
            }
            if matches.len() == 1 {
                con = point_distance(cls, val, matches[0].0, matches[0].1, &p, &pidx);
            }
        }
        if !phase2 && con.is_none() && cls == "sgCircleDim" {
            // Some circle dimensions have no resolvable arc handle. A unique
            // emitted circle or arc at the recorded radius/diameter can still
            // supply the constraint. Coincident copies count as one geometry.
            let point_at = |v: &Value| -> Option<(f64, f64)> {
                let i = v.as_u64()? as usize;
                let pid = index.iter().find(|(_, n)| **n == i)?.0;
                p.get(pid).copied()
            };
            let mut matches: IndexMap<(i64, i64, i64), (String, &'static str)> = IndexMap::new();
            for curve in curves.iter() {
                let Some(centre) = point_at(&curve["c"]) else { continue };
                let radius = curve.get("r").and_then(Value::as_f64).or_else(|| {
                    if curve["type"] != "arc" { return None; }
                    let start = point_at(&curve["a"])?;
                    Some((start.0 - centre.0).hypot(start.1 - centre.1) * 1000.0)
                });
                let Some(r) = radius else { continue };
                let kind = if (r - mm).abs() < 1e-6 { "radius" }
                    else if (2.0 * r - mm).abs() < 1e-6 { "diameter" }
                    else { continue };
                let key = ((centre.0 * 1e9).round() as i64, (centre.1 * 1e9).round() as i64,
                           (r * 1e9).round() as i64);
                if let Some(id) = curve["id"].as_str() {
                    matches.entry(key).or_insert((id.to_string(), kind));
                }
            }
            if matches.len() == 1 {
                let (id, kind) = matches.into_values().next().unwrap();
                if let Some(&ci) = cindex.get(&id) {
                    con = Some(obj(json!({"type": kind, "c": ci})));
                }
            }
        }
        if !phase2 && con.is_none() && cls == "sgLLDist" && crv.len() == 2 {
            // the handles named no lines read, or lines that don't fit: the pair is found by the
            // saved value instead — two emitted lines exactly parallel at exactly that distance,
            // and only one such pair
            let mut matches: Vec<(usize, usize, u32)> = Vec::new();
            for i in 0..sk.lines.len() {
                for j in (i + 1)..sk.lines.len() {
                    let (ci, cj) = (format!("l{}", i + 1), format!("l{}", j + 1));
                    if !cindex.contains_key(&ci) || !cindex.contains_key(&cj) {
                        continue;
                    }
                    let ((a, b), (c, d)) = (sk.lines[i], sk.lines[j]);
                    let (pa, pb, pc, pd) = (p[&a], p[&b], p[&c], p[&d]);
                    let (u, v) = ((pb.0 - pa.0, pb.1 - pa.1), (pd.0 - pc.0, pd.1 - pc.1));
                    let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
                    if !(lu > 0.0 && lv > 0.0 && (u.0 * v.1 - u.1 * v.0).abs() <= 1e-9 * lu * lv) {
                        continue;
                    }
                    let distances = [a, b].map(|pid| ((p[&pid].0 - pc.0) * v.1 - (p[&pid].1 - pc.1) * v.0).abs() / lv);
                    if distances.iter().all(|distance| (distance - val.abs()).abs() < 1e-9) {
                        if let Some(pid) = [a, b].into_iter().find(|pid| pidx(*pid).is_some()) {
                            matches.push((i, j, pid));
                        }
                    }
                }
            }
            if matches.len() == 1 {
                let (i, j, pid) = matches[0];
                cons.push(json!({"type": "parallel", "a": cindex[&format!("l{}", i + 1)], "b": cindex[&format!("l{}", j + 1)], "id": format!("k{}", cons.len() + 1)}));
                con = Some(obj(json!({"type": "point_line_distance", "p": pidx(pid), "l": cindex[&format!("l{}", j + 1)]})));
            }
        } if cls == "sgSkOffsetDim" {
            let pname = param_name(&sk.name, &d.name);
            let (mut off, mut lp, mut sources) = offset_constraints(sk, index, &cindex, val, &pname, offset_done);
            if off.is_empty() {
                (off, lp, sources) = capped_offset_constraints(sk, index, &cindex, val, &pname, offset_done);
            }
            if off.is_empty() {
                (off, lp, sources) = two_sided_offset(sk, index, &cindex, &d, &pname);
            }
            let mut derived = Vec::new();
            if off.is_empty() {
                (off, lp, sources) = recorded_offset(sk, index, &cindex, &d, &pname);
            }
            if off.is_empty() {
                (off, derived) = outside_offset(sk, index, &cindex, &d, &pname);
                lp = derived.iter().map(|_| pname.clone()).collect();
            }
            if !off.is_empty() {
                sk.offsets.push(json!({"loop": lp, "sources": sources, "param": pname, "value": round(mm, 9)}));
                for mut c in off {
                    c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                    cons.push(Value::Object(c));
                }
                params.push(json!({"name": pname, "expr": repr(round(mm, 9)), "model": true, "unit": "mm"}));
                params.append(&mut derived);
                continue;
            }
            con = ring_offset(sk, &cindex, val, &cons);
        }
        if con.is_none() {
            con = recorded_axis_distance(sk, &d, index);
        }
        if con.is_none() {
            con = recorded_point_axis_distance(sk, &d, index);
        }
        let Some(mut c) = con else {
            unwritten.push(d.clone());
            continue;
        };
        let pname = param_name(&sk.name, &d.name);
        c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
        c.insert("param".into(), json!(pname));
        let is_angle = cls == "sgAnglDim";
        c.insert("value".into(), json!(if is_angle { val } else { round(mm, 9) }));
        cons.push(Value::Object(c));
        params.push(json!({"name": pname, "expr": if is_angle { format!("{} deg", repr(round(val.to_degrees(), 9))) } else { repr(round(mm, 9)) },
                           "model": true, "unit": if is_angle { "deg" } else { "mm" }}));
    }
    unwritten
}

// Handle aliases share a construction segment. A coincident profile edge has
// a different role: merging it would change the default revolve axis.
fn recovered_line(sk: &mut Sketch, curves: &mut Vec<Value>, line: (u32, u32), (a, b): (usize, usize)) -> String {
    if let Some(i) = sk.lines.iter().enumerate().position(|(i, &segment)| segment == line && sk.construction.contains(&i)) {
        return format!("l{}", i + 1);
    }
    let n = sk.lines.len();
    sk.lines.push(line);
    sk.construction.insert(n);
    let cid = format!("l{}", n + 1);
    curves.push(json!({"a": a, "b": b, "construction": true, "id": cid, "type": "line"}));
    cid
}

/// A rectangle drawn in construction lines carries the profile's dimensions: where a distance
/// between points names one on no drawn curve, those lines are drawn too, under their record
/// numbers, so their relations hold the profile to the points measured.
fn tie_measured_points(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>) {
    let drawn = drawn_points(sk);
    let loose = sk.dims.iter().filter(|d| d.cls.starts_with("sgPntPnt"))
        .flat_map(|d| &d.handles).filter(|h| h.cls == "sgPointHandle")
        .filter_map(|h| sk.raw_point_ids.get(h.id as usize).copied().flatten())
        .any(|id| index.contains_key(&id) && !drawn.contains(&id) && Some(id) != sk.origin_point());
    if !loose { return; }
    for (h, line) in sk.record_lines.clone().into_iter().enumerate() {
        let key = curve_key("line", h as u32);
        let Some((a, b, false, true)) = line else { continue };
        if sk.curve_of.contains_key(&key) || !index.contains_key(&a) || !index.contains_key(&b) { continue; }
        let cid = recovered_line(sk, curves, (a, b), (index[&a], index[&b]));
        sk.curve_of.insert(key, cid);
    }
}

fn sketch_constraints(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, pts: &mut Vec<Value>) -> (Vec<Value>, Vec<Value>) {
    let mut p = sk.points.clone();
    p.entry(0).or_insert((0.0, 0.0));
    let mut cons: Vec<Value> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    sk.dims_skipped = vec![];
    sk.outside_points.clear();
    sk.offsets = vec![];
    let mut offset_done: HashSet<String> = HashSet::new();
    let mut origin: Vec<u32> = vec![0];
    origin.extend(sk.origin_point());
    let origin_horizontal = sk.origin_external && !sk.curve_of.contains_key(&curve_key("line", 0))
        && p.iter().any(|(pid, (u, v))| *pid != 0 && u.abs() < 1e-12 && v.abs() < 1e-12)
        && sk.relations.iter().any(|r| r.kind == 4 && r.groups.iter().any(|g| g.len() == 1 && g[0].cls == "line" && g[0].id == 0));
    let pidx = |pid: u32| -> Option<usize> { if origin.contains(&pid) { Some(0) } else { index.get(&pid).copied() } };
    let mut p = sk.points.clone();
    p.entry(0).or_insert((0.0, 0.0));
    tie_measured_points(sk, index, curves);
    let raw_preferred = prefer_raw_dimension_points(sk, &p, &origin);
    let mut remaining = Vec::new();
    let mut unwritten = run_dims(sk, &sk.dims.clone(), index, curves, &mut cons, &mut params, &mut offset_done, origin_horizontal, false);
    // phase 2: the curve records' own numbering, per dimension — record curves are materialized
    // as construction from the file's own endpoints and overlaid for this dimension's handles
    // only, so no other dimension's reading can change
    for d in std::mem::take(&mut unwritten) {
        let mut overlay: Vec<((String, u16), String)> = Vec::new();
        for h in &d.handles {
            let kind = if h.cls == "sgLineHandle" { "line" } else if h.cls == "sgArcHandle" { "arc" } else { continue };
            let key = (kind.to_string(), h.id as u16);
            // A dimension can repeat a handle. Save and restore each overlay
            // once, or the second saved value can leak the temporary mapping.
            if overlay.iter().any(|(existing, _)| existing == &key) {
                continue;
            }
            if !sk.srec_geom.contains_key(&key) {
                continue;
            }
            if !sk.srec_of.contains_key(&key) {
                let (pa, pc, pk) = sk.srec_geom[&key];
                let cid;
                if let Some(pk) = pk {
                    let (Some(_), Some(_), Some(&ik)) = (index.get(&pa), index.get(&pc), index.get(&pk)) else { continue };
                    let (a2, c2) = arc_ends(sk, pa, pc, pk);
                    let (Some(&ia2), Some(&ic2)) = (index.get(&a2), index.get(&c2)) else { continue };
                    sk.arcs.push((pa, pc, pk));
                    let n = sk.arcs.len() - 1;
                    sk.construction_arcs.insert(n);
                    cid = format!("a{}", n + 1);
                    curves.push(json!({"a": ia2, "b": ic2, "c": ik, "construction": true, "id": cid, "type": "arc"}));
                } else {
                    let (Some(&ia), Some(&ic)) = (index.get(&pa), index.get(&pc)) else { continue };
                    cid = recovered_line(sk, curves, (pa, pc), (ia, ic));
                }
                sk.srec_of.insert(key.clone(), cid);
            }
            overlay.push((key.clone(), sk.srec_of[&key].clone()));
        }
        if overlay.is_empty() {
            remaining.push(d);
            continue;
        }
        let mut saved = Vec::new();
        for (k, v) in &overlay {
            saved.push((k.clone(), sk.curve_of.get(k).cloned()));
            sk.curve_of.insert(k.clone(), v.clone());
        }
        let left = run_dims(sk, std::slice::from_ref(&d), index, curves, &mut cons, &mut params, &mut offset_done, origin_horizontal, true);
        for (k, old) in saved {
            match old {
                Some(v) => { sk.curve_of.insert(k, v); }
                None => { sk.curve_of.shift_remove(&k); }
            }
        }
        if !left.is_empty() {
            remaining.push(d);
        }
    }
    // A raw-position reading is the last resort after both legacy passes.
    // Equal distances can identify different endpoints and change topology.
    let by_position = record_position_dimensions(sk, &p, &remaining);
    for d in remaining {
        let mut con = None;
        if raw_preferred && ["sgPntPntDist", "sgPntPntHorDist", "sgPntPntVertDist"].contains(&d.cls.as_str())
            && d.handles.len() == 2 && d.handles.iter().all(|h| h.cls == "sgPointHandle") {
            let a = sk.raw_point_ids.get(d.handles[0].id as usize).copied().flatten();
            let b = sk.raw_point_ids.get(d.handles[1].id as usize).copied().flatten();
            if let (Some(a), Some(b)) = (a, b) {
                if !are_arc_endpoints(sk, a, b) { con = point_distance(&d.cls, d.value, a, b, &p, pidx); }
            }
        }
        if let (None, Some((kind, (points, lines)))) = (&con, by_position.get(&d.name)) {
            let at = |cid: &String| curves.iter().position(|c| c["id"] == cid.as_str());
            if lines.is_empty() {
                con = point_distance(kind, d.value, points[0], points[1], &p, pidx);
            } else if let Some(ls) = lines.iter().map(at).collect::<Option<Vec<_>>>() {
                let pid = points.first().copied().unwrap_or_else(|| sk.lines[lines[0][1..].parse::<usize>().unwrap() - 1].0);
                if let Some(q) = pidx(pid) {
                    if points.is_empty() {
                        cons.push(json!({"type": "parallel", "a": ls[0], "b": ls[1], "id": format!("k{}", cons.len() + 1)}));
                    }
                    con = Some(obj(json!({"type": "point_line_distance", "p": q, "l": ls[ls.len() - 1]})));
                }
            }
        }
        // an angle on a line only its record names (as dimensions count them), where the two
        // records' lines do stand at that angle
        if con.is_none() && d.cls == "sgAnglDim" && d.handles.len() == 2 && d.handles.iter().all(|h| h.cls == "sgLineHandle")
            && d.handles.iter().any(|h| !sk.curve_of.contains_key(&curve_key("line", h.id)))
        {
            let line = |n: usize| sk.record_lines.get(d.handles[n].id as usize).copied().flatten();
            if let (Some(a), Some(b)) = (line(0), line(1)) {
                if write_turn(sk, &d.name, d.value, &[a, b], &p, index, curves, &mut cons, &mut params) { continue; }
            }
        }
        if con.is_none() && d.cls == "sgSkOffsetDim" && d.value.abs() <= 1e-10 {
            let pname = param_name(&sk.name, &d.name);
            let cindex: HashMap<String, usize> = curves.iter().enumerate()
                .filter_map(|(i, c)| Some((c["id"].as_str()?.to_string(), i))).collect();
            if zero_offset(sk, index, &cindex, &pname, pts, &mut cons) {
                params.push(json!({"name": pname, "expr": repr(0.0), "model": true, "unit": "mm"}));
                continue;
            }
        }
        let mut many = Vec::new();
        if con.is_none() && d.cls == "sgSkOffsetDim" && d.handles.is_empty() {
            many = unnamed_offset(sk, index, curves, &cons, d.value);
            if !many.is_empty() { con = Some(many.remove(0)); }
        }
        if con.is_none() {
            con = circle_edge_distance(sk, &d, &p, index, curves, pts, &mut cons);
        }
        if let Some(mut c) = con {
            let pname = param_name(&sk.name, &d.name);
            c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
            c.insert("param".into(), json!(pname));
            c.insert("value".into(), json!(round(d.value * 1000.0, 9)));
            cons.push(Value::Object(c));
            for mut c in many {
                c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                c.insert("param".into(), json!(pname));
                c.insert("value".into(), json!(round(d.value * 1000.0, 9)));
                cons.push(Value::Object(c));
            }
            params.push(json!({"name": pname, "expr": repr(round(d.value * 1000.0, 9)), "model": true, "unit": "mm"}));
        } else {
            sk.dims_skipped.push(format!("{} ({})", d.name, d.cls));
        }
    }
    for d in sk.dims.clone() {
        let pname = param_name(&sk.name, &d.name);
        let at = cons.iter().position(|c| c["param"] == pname.as_str());
        let had = at.and_then(|n| cons[n].as_object().cloned());
        let Some(c) = origin_distance(sk, &d, index, curves, &had) else { continue };
        match at {
            Some(n) => {
                cons[n]["p"] = c["p"].clone();
                cons[n]["l"] = c["l"].clone();
            }
            None => {
                let mut c = c;
                c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
                c.insert("param".into(), json!(pname));
                c.insert("value".into(), json!(round(d.value * 1000.0, 9)));
                cons.push(Value::Object(c));
                params.push(json!({"name": pname, "expr": repr(round(d.value * 1000.0, 9)), "model": true, "unit": "mm"}));
                sk.dims_skipped.retain(|x| *x != format!("{} ({})", d.name, d.cls));
            }
        }
    }
    let relations = relation_constraints(sk, index, curves);
    mark_parallel_angles_reference(&mut cons, &relations);
    for mut c in relations {
        c.insert("id".into(), json!(format!("k{}", cons.len() + 1)));
        cons.push(Value::Object(c));
    }
    sk.patterns.clear();
    write_patterns(sk, &p, index, curves, &mut cons, &mut params);
    (cons, params)
}

/// An angle forced by a recorded parallel relation cannot independently drive its lines.
fn mark_parallel_angles_reference(cons: &mut [Value], relations: &[Map<String, Value>]) {
    fn pair(c: &Map<String, Value>) -> Option<(u64, u64)> {
        let (a, b) = (c.get("a")?.as_u64()?, c.get("b")?.as_u64()?);
        (a != b).then_some((a.min(b), a.max(b)))
    }
    let parallel: HashSet<_> = relations.iter()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("parallel"))
        .filter_map(pair).collect();
    for c in cons {
        let Some(obj) = c.as_object_mut() else { continue };
        if obj.get("type").and_then(Value::as_str) != Some("angle") { continue; }
        let Some(value) = obj.get("value").and_then(Value::as_f64) else { continue };
        if value.is_finite() && value.sin().abs() < 1e-9
            && pair(obj).is_some_and(|p| parallel.contains(&p)) {
            obj.insert("driven".into(), json!(true));
        }
    }
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// A tangent whose line has no curve id of its own, only its record (as dimensions name it):
/// the line with that record's ends, where it does touch the arc or circle.
fn record_line_tangent(sk: &Sketch, curves: &[Value], kind: u32, grp: &[Handle]) -> Option<Map<String, Value>> {
    let [a, b] = grp else { return None };
    let (line, arc) = if a.cls == "line" { (a, b) } else { (b, a) };
    if kind != 6 || line.cls != "line" || arc.cls != "arc" || sk.curve_of.contains_key(&curve_key("line", line.id)) {
        return None;
    }
    let &(u, v, ..) = sk.record_lines.get(line.id as usize)?.as_ref()?;
    let l = sk.lines.iter().position(|&(a, b)| (a, b) == (u, v) || (a, b) == (v, u))?;
    let cid = sk.curve_of.get(&curve_key("arc", arc.id))?;
    let n = cid.get(1..)?.parse::<usize>().ok()?.checked_sub(1)?;
    let (centre, radius) = if cid.starts_with('c') {
        let &(c, r) = sk.circles.get(n)?;
        (*sk.points.get(&c)?, r)
    } else {
        let &(s, _, c) = sk.arcs.get(n)?;
        let (s, c) = (*sk.points.get(&s)?, *sk.points.get(&c)?);
        (c, dist(s, c))
    };
    let (p, q) = (*sk.points.get(&u)?, *sk.points.get(&v)?);
    let length = dist(p, q);
    if length <= 1e-7 || ((((centre.0 - p.0) * (q.1 - p.1) - (centre.1 - p.1) * (q.0 - p.0)).abs() / length) - radius).abs() > 1e-9 {
        return None;
    }
    let at = |id: String| curves.iter().position(|c| c["id"] == id.as_str());
    Some(obj(json!({"type": "tangent", "a": at(format!("l{}", l + 1))?, "b": at(cid.clone())?})))
}

/// An offset naming no curves whose curves all have relations of their own: the one pair of
/// parallel lines at that distance, side by side, that no other dimension drives; or else the
/// concentric arcs at that gap, where they all have the same two radii (copies of one wall).
fn unnamed_offset(sk: &Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, cons: &[Value], val: f64) -> Vec<Map<String, Value>> {
    const T: f64 = 1e-7;
    if !val.is_finite() || val <= T { return vec![]; }
    let p = &sk.points;
    let cid = |id: &str| curves.iter().position(|c| c["id"] == id);
    let at: HashMap<usize, (f64, f64)> = index.iter().filter_map(|(pid, i)| Some((*i, *p.get(pid)?))).collect();
    let drawn: Vec<usize> = (0..sk.lines.len()).filter(|i| !sk.construction.contains(i)).collect();
    let mut pairs = Vec::new();
    for (k, &i) in drawn.iter().enumerate() {
        for &j in &drawn[k + 1..] {
            let (a, b) = sk.lines[i];
            let (c, d) = sk.lines[j];
            let (a, b, c, d) = (p[&a], p[&b], p[&c], p[&d]);
            let lu = (b.0 - a.0).hypot(b.1 - a.1);
            if lu <= T { continue; }
            let u = ((b.0 - a.0) / lu, (b.1 - a.1) / lu);
            let along = |z: (f64, f64)| (z.0 - a.0) * u.0 + (z.1 - a.1) * u.1;
            let across = |z: (f64, f64)| (z.1 - a.1) * u.0 - (z.0 - a.0) * u.1;
            let side = across(c);
            if (across(d) - side).abs() > T || (side.abs() - val).abs() > T { continue; }
            let (s, e) = (along(c).min(along(d)), along(c).max(along(d)));
            if e.min(lu) - s.max(0.0) <= T { continue; }
            let driven = cons.iter().any(|k| {
                if k["type"] != "point_line_distance" { return false; }
                let (Some(q), Some(l)) = (k["p"].as_u64(), k["l"].as_u64()) else { return false };
                let (Some(&q), Some((la, lb))) = (at.get(&(q as usize)), curves.get(l as usize).and_then(|c| {
                    Some((*at.get(&(c["a"].as_u64()? as usize))?, *at.get(&(c["b"].as_u64()? as usize))?))
                })) else { return false };
                let parallel = ((lb.0 - la.0) * u.1 - (lb.1 - la.1) * u.0).abs() < T;
                let (m, n) = (across(la), across(q));
                parallel && ((m.abs() < T && (n - side).abs() < T) || ((m - side).abs() < T && n.abs() < T))
            });
            if driven { continue; }
            if let (Some(ca), Some(cb), Some(&pa)) = (cid(&format!("l{}", i + 1)), cid(&format!("l{}", j + 1)), index.get(&sk.lines[i].0)) {
                pairs.push((ca, cb, pa, i, j));
            }
        }
    }
    if let [(a, b, q, ..)] = pairs[..] {
        // the value goes on the distance, so it comes first
        return vec![obj(json!({"type": "point_line_distance", "p": q, "l": b})), obj(json!({"type": "parallel", "a": a, "b": b}))];
    }
    // several pairs are one offset where each runs into arcs that far apart in radius (the corners
    // of an offset outline); otherwise which pair it is can't be told
    let radii = |i: usize| -> Vec<f64> {
        let (a, b) = sk.lines[i];
        sk.arcs.iter().enumerate()
            .filter(|(n, arc)| !sk.construction_arcs.contains(n) && [arc.0, arc.1].iter().any(|e| *e == a || *e == b))
            .map(|(_, arc)| dist(p[&arc.0], p[&arc.2]))
            .collect()
    };
    let cornered = pairs.iter().all(|&(.., i, j)| radii(i).iter().any(|r| radii(j).iter().any(|s| ((r - s).abs() - val).abs() < T)));
    if !pairs.is_empty() && cornered {
        return pairs.into_iter().flat_map(|(a, b, q, ..)| {
            [obj(json!({"type": "point_line_distance", "p": q, "l": b})), obj(json!({"type": "parallel", "a": a, "b": b}))]
        }).collect();
    }
    // or where the outline has been edited since: a half round of half the distance closes one
    // pair's ends (an offset path's end cap), and that pair and those running into arcs about
    // one centre that far apart in radius are the offset's
    let capped = |i: usize, j: usize| capped_round(sk, i, j, val);
    if pairs.iter().any(|&(.., i, j)| capped(i, j)) {
        return pairs.into_iter().filter(|&(.., i, j)| capped(i, j) || rounded_corner(sk, i, j, val)).flat_map(|(a, b, q, ..)| {
            [obj(json!({"type": "point_line_distance", "p": q, "l": b})), obj(json!({"type": "parallel", "a": a, "b": b}))]
        }).collect();
    }
    let mitred: Vec<Map<String, Value>> = mitred_pairs(sk, val).into_iter().filter_map(|(i, j)| {
        let (a, b) = (cid(&format!("l{}", i + 1))?, cid(&format!("l{}", j + 1))?);
        let &q = index.get(&sk.lines[i].0)?;
        Some([obj(json!({"type": "point_line_distance", "p": q, "l": b})), obj(json!({"type": "parallel", "a": a, "b": b}))])
    }).flatten().collect();
    if !mitred.is_empty() || !pairs.is_empty() {
        return mitred;
    }
    let arcs: Vec<(usize, (f64, f64), f64)> = (0..sk.arcs.len()).filter(|i| !sk.construction_arcs.contains(i))
        .filter_map(|i| Some((cid(&format!("a{}", i + 1))?, p[&sk.arcs[i].2], dist(p[&sk.arcs[i].0], p[&sk.arcs[i].2])))).collect();
    let mut rings = Vec::new();
    for &(a, ca, ra) in &arcs {
        for &(b, cb, rb) in &arcs {
            if dist(ca, cb) < T && (rb - ra - val).abs() < T { rings.push((a, b, ra)); }
        }
    }
    let sized = |c: usize| cons.iter().any(|k| ["diameter", "radius"].contains(&k["type"].as_str().unwrap_or("")) && k["c"] == json!(c));
    let Some(&(_, _, radius)) = rings.first() else { return vec![] };
    if rings.iter().any(|&(a, b, r)| (r - radius).abs() > T || (sized(a) && sized(b))) { return vec![]; }
    rings.into_iter().map(|(a, b, _)| obj(json!({"type": "circle_circle_distance", "a": a, "b": b, "circles": "nested"}))).collect()
}

/// A drawn arc of half `val`'s radius from an end of one line to an end of the other.
fn capped_round(sk: &Sketch, i: usize, j: usize, val: f64) -> bool {
    let ((a, b), (c, d)) = (sk.lines[i], sk.lines[j]);
    sk.arcs.iter().enumerate().any(|(n, &(s, e, m))| {
        !sk.construction_arcs.contains(&n)
            && (([a, b].contains(&s) && [c, d].contains(&e)) || ([c, d].contains(&s) && [a, b].contains(&e)))
            && (dist(sk.points[&s], sk.points[&m]) - val / 2.0).abs() < 1e-7
    })
}

/// Arcs at an end of each line, about one centre and `val` apart in radius.
fn rounded_corner(sk: &Sketch, i: usize, j: usize, val: f64) -> bool {
    let at = |l: usize| {
        let (a, b) = sk.lines[l];
        sk.arcs.iter().enumerate()
            .filter(move |(n, arc)| !sk.construction_arcs.contains(n) && [arc.0, arc.1].iter().any(|e| *e == a || *e == b))
            .map(|(_, arc)| (sk.points[&arc.2], dist(sk.points[&arc.0], sk.points[&arc.2])))
    };
    at(i).any(|(c, r)| at(j).any(|(d, s)| dist(c, d) < 1e-7 && ((r - s).abs() - val).abs() < 1e-7))
}

/// A horizontal or vertical distance from a point to the far or near side of a circle: a
/// construction point is held at that side and the distance runs from it.
fn circle_edge_distance(
    sk: &Sketch, d: &crate::features::Dim, p: &IndexMap<u32, (f64, f64)>, index: &IndexMap<u32, usize>,
    curves: &[Value], pts: &mut Vec<Value>, cons: &mut Vec<Value>,
) -> Option<Map<String, Value>> {
    let up = match d.cls.as_str() { "sgPntPntVertDist" => true, "sgPntPntHorDist" => false, _ => return None };
    let [a, b] = &d.handles[..] else { return None };
    let (point, arc) = if a.cls == "sgPointHandle" { (a, b) } else { (b, a) };
    if point.cls != "sgPointHandle" || arc.cls != "sgArcHandle" { return None; }
    let cid = sk.curve_of.get(&curve_key("arc", arc.id))?;
    let n = cid.get(1..)?.parse::<usize>().ok()?.checked_sub(1)?;
    let (centre, radius) = if cid.starts_with('c') {
        let &(c, r) = sk.circles.get(n)?;
        (c, r)
    } else {
        let &(s, _, c) = sk.arcs.get(n)?;
        (c, dist(*p.get(&s)?, *p.get(&c)?))
    };
    let curve = curves.iter().position(|c| c["id"] == cid.as_str())?;
    let &pid = sk.raw_point_ids.get(point.id as usize)?.as_ref()?;
    let (&q, &c) = (p.get(&pid)?, p.get(&centre)?);
    let along = |z: (f64, f64)| if up { z.1 } else { z.0 };
    let sides: Vec<f64> = [-1.0, 1.0].into_iter().filter(|s| ((along(q) - along(c) - s * radius).abs() - d.value).abs() < 1e-9).collect();
    let [side] = sides[..] else { return None };
    let (&qi, &ci) = (index.get(&pid)?, index.get(&centre)?);
    let edge = if up { (c.0, c.1 + side * radius) } else { (c.0 + side * radius, c.1) };
    let e = pts.len();
    pts.push(json!({"fixed": false, "id": format!("e_{}", d.name), "pos": [edge.0 * 1000.0, edge.1 * 1000.0]}));
    cons.push(json!({"type": "point_on_curve", "p": e, "c": curve, "id": format!("k{}", cons.len() + 1)}));
    cons.push(json!({"type": if up { "vertical_points" } else { "horizontal_points" }, "p": e, "q": ci, "id": format!("k{}", cons.len() + 1)}));
    let (from, to) = if along(q) >= along(edge) { (e, qi) } else { (qi, e) };
    Some(obj(json!({"type": if up { "distance_y" } else { "distance_x" }, "p": from, "q": to})))
}

/// A distance naming two arcs or circles about one spot, whose radii differ by it: the gap
/// between their rims.
fn concentric_gap(sk: &Sketch, crv: &[(String, u16)], cindex: &HashMap<String, usize>, val: f64) -> Option<Map<String, Value>> {
    let mut rims = Vec::new();
    for curve in crv {
        let cid = sk.curve_of.get(curve)?;
        let n = cid.get(1..)?.parse::<usize>().ok()?.checked_sub(1)?;
        let (centre, radius) = if cid.starts_with('c') {
            *sk.circles.get(n)?
        } else {
            let &(s, _, c) = sk.arcs.get(n)?;
            (c, dist(*sk.points.get(&s)?, *sk.points.get(&c)?))
        };
        rims.push((*sk.points.get(&centre)?, radius, *cindex.get(cid)?));
    }
    let [(a, ra, i), (b, rb, j)] = rims[..] else { return None };
    if dist(a, b) > 1e-9 || val <= 1e-7 || ((ra - rb).abs() - val).abs() > 1e-8 { return None; }
    let (inner, outer) = if ra < rb { (i, j) } else { (j, i) };
    Some(obj(json!({"type": "circle_circle_distance", "a": inner, "b": outer, "circles": "nested"})))
}

/// A point-to-line distance that holds from the origin, where the point's number is read as a
/// point no curve uses, or as none, or as different points for two such distances: the origin,
/// which is not among the sketch's points.
fn origin_distance(sk: &Sketch, d: &crate::features::Dim, index: &IndexMap<u32, usize>, curves: &[Value], con: &Option<Map<String, Value>>) -> Option<Map<String, Value>> {
    if d.cls != "sgPntLineDist" || d.handles.len() != 2 { return None; }
    let point = d.handles.iter().find(|h| h.cls == "sgPointHandle")?.id;
    // the line of a distance from this same point, where it is as far from the origin as stated
    let from_origin = |dim: &crate::features::Dim| -> Option<usize> {
        if dim.cls != "sgPntLineDist" || dim.handles.len() != 2 || !dim.handles.iter().any(|h| h.cls == "sgPointHandle" && h.id == point) { return None; }
        let line = dim.handles.iter().find(|h| h.cls == "sgLineHandle")?;
        let cid = sk.curve_of.get(&curve_key("line", line.id))?;
        let &(a, b) = sk.lines.get(cid.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)?)?;
        let (a, b) = (*sk.points.get(&a)?, *sk.points.get(&b)?);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = dx.hypot(dy);
        (length > 0.0 && ((a.0 * dy - a.1 * dx).abs() / length - dim.value).abs() < 1e-9)
            .then(|| curves.iter().position(|c| c["id"] == cid.as_str())).flatten()
    };
    let line = from_origin(d)?;
    // two distances from one point that both hold from the origin name it even where no record does
    let shared = sk.dims.iter().filter(|x| from_origin(x).is_some()).count() > 1;
    if let Some(c) = con {
        if c["type"] != "point_line_distance" { return None; }
        let used = c["p"].as_u64()? as usize;
        let drawn = curves.iter().any(|c| c["construction"] != true && ["a", "b", "c"].iter().any(|k| c[*k].as_u64() == Some(used as u64)));
        let orphan = !curves.iter().any(|c| ["a", "b", "c"].iter().any(|k| c[*k].as_u64() == Some(used as u64)));
        // moving a point no curve uses shapes nothing, so such a reading gives way to the origin
        if index.get(&0) == Some(&used) || !(shared || orphan || (sk.origin_external && !drawn)) { return None; }
    } else if !(sk.origin_external || shared) {
        return None;
    }
    Some(obj(json!({"type": "point_line_distance", "p": 0, "l": line})))
}

/// An offset naming no curves, between two circles: the gap between the only two concentric
/// circles whose radii differ by it, where no more than one of them has a size of its own.
fn ring_offset(sk: &Sketch, cindex: &HashMap<String, usize>, val: f64, cons: &[Value]) -> Option<Map<String, Value>> {
    let p = &sk.points;
    let drawn: Vec<usize> = (0..sk.circles.len()).filter(|n| !sk.construction_circles.contains(n)).collect();
    let mut pairs = drawn.iter().flat_map(|&i| drawn.iter().map(move |&j| (i, j))).filter(|&(i, j)| {
        let (a, b) = (sk.circles[i], sk.circles[j]);
        let (x, y) = (p[&a.0], p[&b.0]);
        (x.0 - y.0).hypot(x.1 - y.1) < 1e-9 && val > 1e-7 && (a.1 - b.1 - val).abs() < 1e-8
    });
    let (outer, inner) = pairs.next()?;
    let at = |n: usize| cindex.get(&format!("c{}", n + 1)).copied();
    let (a, b) = (at(inner)?, at(outer)?);
    let sized = |c: usize| cons.iter().any(|k| ["diameter", "radius"].contains(&k["type"].as_str().unwrap_or("")) && k["c"] == json!(c));
    (pairs.next().is_none() && !(sized(a) && sized(b)))
        .then(|| obj(json!({"type": "circle_circle_distance", "a": a, "b": b, "circles": "nested"})))
}

/// Relations number a sketch's lines as its line records do. Where most numbered lines agree with
/// their records, and every level and upright relation holds by the records, the records say
/// which line the other numbers mean.
fn number_lines_by_record(sk: &mut Sketch) {
    let same = |a: (u32, u32), b: (u32, u32)| a == b || a == (b.1, b.0);
    let line_of = |h: u32| {
        let &(a, b, ..) = sk.record_lines.get(h as usize)?.as_ref()?;
        sk.lines.iter().position(|&l| same(l, (a, b)))
    };
    let (mut agree, mut differ) = (0, 0);
    for ((kind, h), token) in &sk.curve_of {
        if kind != "line" || !token.starts_with('l') { continue; }
        if let Some(n) = line_of(*h as u32) {
            if *token == format!("l{}", n + 1) { agree += 1 } else { differ += 1 }
        }
    }
    if agree < 3 || differ == 0 || agree < 3 * differ { return; }
    let holds = sk.relations.iter().filter(|r| matches!(r.kind, 4 | 5)).flat_map(|r| r.groups.iter().map(move |g| (r.kind, g)))
        .all(|(kind, g)| g.iter().filter(|h| h.cls == "line").all(|h| line_of(h.id).is_none_or(|n| {
            let (a, b) = (sk.points[&sk.lines[n].0], sk.points[&sk.lines[n].1]);
            if kind == 4 { (a.1 - b.1).abs() < 1e-8 } else { (a.0 - b.0).abs() < 1e-8 }
        })));
    if !holds { return; }
    let named: Vec<(u16, usize)> = sk.relations.iter().flat_map(|r| r.groups.iter().flatten())
        .filter(|h| h.cls == "line").filter_map(|h| Some((h.id as u16, line_of(h.id)?))).collect();
    for (h, n) in named {
        sk.curve_of.insert(("line".into(), h), format!("l{}", n + 1));
    }
}

/// Lines facing each other at the offset's distance whose ends step in or out by it too: an
/// outline offset with mitred corners, one side of which may be construction. At least three such
/// sides, no line in two of them; otherwise nothing.
fn mitred_pairs(sk: &Sketch, val: f64) -> Vec<(usize, usize)> {
    const T: f64 = 1e-7;
    let p = &sk.points;
    let mut pairs = Vec::new();
    let mut used = HashSet::new();
    for i in 0..sk.lines.len() {
        let (a, b) = (p[&sk.lines[i].0], p[&sk.lines[i].1]);
        let l = (b.0 - a.0).hypot(b.1 - a.1);
        if l <= T { continue; }
        let u = ((b.0 - a.0) / l, (b.1 - a.1) / l);
        let along = |z: (f64, f64)| (z.0 - a.0) * u.0 + (z.1 - a.1) * u.1;
        let across = |z: (f64, f64)| (z.1 - a.1) * u.0 - (z.0 - a.0) * u.1;
        for j in i + 1..sk.lines.len() {
            let (c, d) = (p[&sk.lines[j].0], p[&sk.lines[j].1]);
            if (across(c).abs() - val).abs() > T || (across(d) - across(c)).abs() > T { continue; }
            let (s, e) = (along(c).min(along(d)), along(c).max(along(d)));
            if (s.abs() - val).abs() > T || ((e - l).abs() - val).abs() > T || (s > 0.0) == (e > l) { continue; }
            if !used.insert(i) || !used.insert(j) { return vec![]; }
            pairs.push((i, j));
        }
    }
    if pairs.len() < 3 { return vec![]; }
    pairs
}

/// An offset of nothing: lines lying on what they were taken from. Each line the offset relations
/// name keeps both ends at the dimension's distance from where they are.
fn zero_offset(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, pname: &str, pts: &mut Vec<Value>, cons: &mut Vec<Value>,
) -> bool {
    let lines: Vec<(usize, usize)> = sk.relations.iter().filter(|r| r.kind == 16).flat_map(|r| &r.groups).filter_map(|g| {
        let [_, to] = &g[..] else { return None };
        let cid = sk.curve_of.get(&curve_key("line", to.id))?;
        let n = cid.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)?;
        Some((n, *cindex.get(cid)?))
    }).collect();
    let mut any = false;
    // an arc taken from the body's edge, with no line: nothing can be moved by it, so it is a
    // reference dimension from the arc's ends
    if lines.is_empty() {
        if let [(a, b, _)] = sk.arcs[..] {
            for (end, pid) in [a, b].into_iter().enumerate() {
                let Some(&i) = index.get(&pid) else { continue };
                let at = pts[i]["pos"].clone();
                pts.push(json!({"fixed": true, "id": format!("{pname}_arc_{end}"), "pos": at}));
                cons.push(json!({"type": "distance", "p": i, "q": pts.len() - 1, "param": pname, "value": 0.0, "driven": true,
                                 "id": format!("k{}", cons.len() + 1)}));
                any = true;
            }
        }
    }
    for (n, line) in lines {
        let (a, b) = sk.lines[n];
        for (end, pid) in [a, b].into_iter().enumerate() {
            let Some(at) = index.get(&pid).map(|&i| pts[i]["pos"].clone()) else { continue };
            pts.push(json!({"fixed": true, "id": format!("{pname}_{n}_{end}"), "pos": at}));
            cons.push(json!({"type": "point_line_distance", "p": pts.len() - 1, "l": line, "param": pname, "value": 0.0,
                             "id": format!("k{}", cons.len() + 1)}));
            any = true;
        }
    }
    any
}

/// An offset (`sgSkOffsetDim`) as SolidCraft constraints: parallel + point-line distance for
/// lines, concentric for arcs, tangent where an offset arc meets an offset line. Nothing if any
/// offset curve has no partner.
fn offset_constraints(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, val: f64, pname: &str, done: &mut HashSet<String>,
) -> (Vec<Map<String, Value>>, Vec<String>, Vec<String>) {
    if !val.is_finite() || val <= 1e-7 {
        return (vec![], vec![], vec![]);
    }
    let p = &sk.points;
    let mut named: HashSet<Option<String>> = HashSet::new();
    for r in &sk.relations {
        for grp in &r.groups {
            for h in grp {
                if h.cls != "point" {
                    named.insert(sk.curve_of.get(&curve_key(&h.cls, h.id)).cloned());
                }
            }
        }
    }
    for d in &sk.dims {
        for h in &d.handles {
            if h.cls == "sgLineHandle" || h.cls == "sgArcHandle" {
                named.insert(sk.curve_of.get(&curve_key(if h.cls == "sgLineHandle" { "line" } else { "arc" }, h.id)).cloned());
            }
        }
    }
    let lines: IndexMap<String, (u32, u32)> =
        sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).map(|(n, l)| (format!("l{}", n + 1), *l)).collect();
    let mut arcs: IndexMap<String, ((f64, f64), f64)> =
        sk.arcs.iter().enumerate().map(|(n, a)| (format!("a{}", n + 1), (p[&a.2], dist(p[&a.0], p[&a.2])))).collect();
    for (n, (c, r)) in sk.circles.iter().enumerate() {
        arcs.insert(format!("c{}", n + 1), (p[c], *r));
    }
    let all: Vec<String> = lines.keys().chain(arcs.keys()).cloned().collect();
    let unnamed: BTreeSet<String> =
        all.iter().filter(|k| !named.contains(&Some((*k).clone())) && !done.contains(*k) && cindex.contains_key(*k)).cloned().collect();
    if unnamed.is_empty() {
        return (vec![], vec![], vec![]);
    }
    // the whole loop an unnamed curve is on is the offset
    let mut free: Vec<String> = Vec::new();
    for (ids, _poly) in loops(sk) {
        if ids.iter().any(|i| unnamed.contains(i)) {
            free.extend(ids.iter().filter(|k| !done.contains(*k) && cindex.contains_key(*k)).cloned());
        }
    }
    for k in &unnamed {
        if !free.contains(k) {
            free.push(k.clone());
        }
    }
    let named: HashSet<String> = all.iter().filter(|k| !free.contains(k)).cloned().collect();
    const T: f64 = 1e-7;
    let dist_pl = |q: (f64, f64), ln: (u32, u32)| -> f64 {
        let ((ax, ay), (bx, by)) = (p[&ln.0], p[&ln.1]);
        let l = (bx - ax).hypot(by - ay);
        if l != 0.0 { ((q.0 - ax) * (by - ay) - (q.1 - ay) * (bx - ax)).abs() / l } else { -1.0 }
    };
    let mut out: Vec<Map<String, Value>> = Vec::new();
    let mut sources: Vec<String> = Vec::new();
    for k in &free {
        if let Some(&(a, b)) = lines.get(k) {
            let u = (p[&b].0 - p[&a].0, p[&b].1 - p[&a].1);
            let lu = u.0.hypot(u.1);
            let matches = lines
                .iter()
                .filter(|(k2, &(c, d))| {
                    let v = (p[&d].0 - p[&c].0, p[&d].1 - p[&c].1);
                    let lv = v.0.hypot(v.1);
                    named.contains(*k2) && lu > T && lv > T && (u.0*v.1-u.1*v.0).abs() <= 1e-9*lu*lv
                        && (dist_pl(p[&a], (c, d)) - val).abs() < T && (dist_pl(p[&b], (c, d)) - val).abs() < T
                }).map(|(k2, _)| k2.clone()).collect::<Vec<_>>();
            if matches.len() != 1 { return (vec![], vec![], vec![]); }
            let partner = matches[0].clone();
            out.push(obj(json!({"type": "parallel", "a": cindex[k], "b": cindex[&partner]})));
            out.push(obj(json!({"type": "point_line_distance", "p": index[&a], "l": cindex[&partner], "param": pname, "value": round(val * 1000.0, 9)})));
            sources.push(partner);
        } else {
            let (c, r) = arcs[k];
            let matches = arcs
                .iter()
                .filter(|(k2, (c2, r2))| named.contains(*k2) && dist(c, *c2) < T && ((r - r2).abs() - val).abs() < T)
                .map(|(k2, _)| k2.clone()).collect::<Vec<_>>();
            if matches.len() != 1 { return (vec![], vec![], vec![]); }
            let partner = matches[0].clone();
            out.push(obj(json!({"type": "concentric", "a": cindex[k], "b": cindex[&partner]})));
            // between two circles the gap is the offset's own value (between lines it is the
            // point-line distance above; concentric alone holds no value)
            if k.starts_with('c') && partner.starts_with('c') && !out.iter().any(|o| o.contains_key("param")) {
                let (inner, outer) = if r < arcs[&partner].1 { (k, &partner) } else { (&partner, k) };
                out.push(obj(json!({"type": "circle_circle_distance", "a": cindex[inner], "b": cindex[outer], "circles": "nested",
                    "param": pname, "value": round(val * 1000.0, 9)})));
            }
            sources.push(partner);
            if let Some(n) = k.strip_prefix('a') {
                let n: usize = n.parse::<usize>().unwrap() - 1;
                let (s0, e0, ctr) = sk.arcs[n];
                for (kl, &(la, lb)) in &lines {
                    if !free.contains(kl) {
                        continue;
                    }
                    for end in [s0, e0] {
                        if (end == la || end == lb) && (dist_pl(p[&ctr], (la, lb)) - r).abs() < T {
                            out.push(obj(json!({"type": "tangent", "a": cindex[k], "b": cindex[kl]})));
                        }
                    }
                }
            }
        }
    }
    done.extend(free.iter().cloned());
    (out, free, sources)
}

/// The line through a point, lying across the way an offset's entry points.
fn line_across(sk: &Sketch, q: (f64, f64), entry: &[(f64, f64); 2]) -> Option<usize> {
    const T: f64 = 1e-6;
    let p = &sk.points;
    let across = (entry[1].0 - entry[0].0, entry[1].1 - entry[0].1);
    let size = across.0.hypot(across.1);
    (0..sk.lines.len()).filter(|i| !sk.construction.contains(i)).find(|&i| {
        let (a, b) = (p[&sk.lines[i].0], p[&sk.lines[i].1]);
        let (u, l) = ((b.0 - a.0, b.1 - a.1), (b.0 - a.0).hypot(b.1 - a.1));
        l > T && ((q.0 - a.0) * u.1 - (q.1 - a.1) * u.0).abs() / l < T && (u.0 * across.0 + u.1 * across.1).abs() / l / size < T
            && ((q.0 - a.0) * u.0 + (q.1 - a.1) * u.1) / l > -T && ((q.0 - b.0) * u.0 + (q.1 - b.1) * u.1) / l < T
    })
}

/// An offset of edges the sketch does not keep (the face's own): the outline it made is as wide as
/// those edges are, less (or more) the offset on each side. So the line its entry names is held at
/// that width from the outline's opposite side, which pins neither. For an upright or level line.
/// Returns the constraint and the parameter it needs.
fn outside_offset(sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, d: &crate::features::Dim,
                  pname: &str) -> (Vec<Map<String, Value>>, Vec<Value>) {
    const T: f64 = 1e-6;
    let empty = || (vec![], vec![]);
    let Some(entry) = sk.offset_entries.iter().find(|x| x.0 == 0 && (x.1.abs() - d.value).abs() < 1e-9) else { return empty() };
    if !d.handles.is_empty() || line_across(sk, entry.2[1], &entry.2).is_some() {
        return empty();
    }
    let Some(seed) = line_across(sk, entry.2[0], &entry.2) else { return empty() };
    let [from, to] = entry.2;
    // the way from the edges to the outline, and how far the outline's other side lies against it
    let toward = (from.0 - to.0, from.1 - to.1);
    let size = toward.0.hypot(toward.1);
    let across = |z: (f64, f64)| ((z.0 - from.0) * toward.0 + (z.1 - from.1) * toward.1) / size;
    let p = &sk.points;
    let key = format!("l{}", seed + 1);
    let Some((ring, _)) = loops(sk).into_iter().find(|(ids, _)| ids.contains(&key)) else { return empty() };
    let far = ring.iter().filter_map(|id| id.strip_prefix('l')?.parse::<usize>().ok())
        .filter_map(|n| {
            let (a, b) = (across(p[&sk.lines[n - 1].0]), across(p[&sk.lines[n - 1].1]));
            ((a - b).abs() < T && a > T).then_some((n - 1, a))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1));
    let Some((other, wide)) = far else { return empty() };
    let (Some(&a), Some(&pt)) = (cindex.get(&key), index.get(&sk.lines[other].0))
        else { return empty() };
    let name = format!("{pname}_across");
    let (mm, offset) = (wide * 1000.0, d.value * 1000.0);
    // edges outside the outline: it narrows as the offset grows
    let expr = format!("{} - 2 * {pname}", repr(round(mm + 2.0 * offset, 9)));
    (vec![obj(json!({"type": "point_line_distance", "p": pt, "l": a, "param": name, "value": round(mm, 9)}))],
     vec![json!({"name": name, "expr": expr, "model": false, "unit": "mm"})])
}

/// An offset the file places itself (`Sketch::offset_entries`): the line through its second point
/// held parallel to the one through its first, at the dimension's distance. The entries follow the
/// order of the offset dimensions of their distance; where there is one dimension more, the first
/// one's offset has no entry.
fn recorded_offset(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, d: &crate::features::Dim, pname: &str,
) -> (Vec<Map<String, Value>>, Vec<String>, Vec<String>) {
    let empty = || (vec![], vec![], vec![]);
    if !d.handles.is_empty() {
        return empty();
    }
    let entries: Vec<_> = sk.offset_entries.iter().filter(|x| x.0 > 0 && (x.1.abs() - d.value).abs() < 1e-9).collect();
    let dims: Vec<&str> = sk.dims.iter()
        .filter(|x| x.cls == "sgSkOffsetDim" && x.handles.is_empty() && (x.value - d.value).abs() < 1e-9)
        .map(|x| x.name.as_str()).collect();
    let skip = match dims.len().checked_sub(entries.len()) {
        Some(n @ (0 | 1)) if !entries.is_empty() => n,
        _ => return empty(),
    };
    let Some(entry) = dims.iter().position(|n| *n == d.name).and_then(|k| k.checked_sub(skip)).map(|k| entries[k]) else { return empty() };
    let [from, to] = entry.2;
    let (Some(source), Some(line)) = (line_across(sk, from, &entry.2), line_across(sk, to, &entry.2)) else { return empty() };
    let (key, of) = (format!("l{}", line + 1), format!("l{}", source + 1));
    let (Some(&a), Some(&b), Some(&pt)) = (cindex.get(&key), cindex.get(&of), index.get(&sk.lines[line].0)) else { return empty() };
    let out = vec![
        obj(json!({"type": "parallel", "a": a, "b": b})),
        obj(json!({"type": "point_line_distance", "p": pt, "l": b, "param": pname, "value": round(d.value * 1000.0, 9)})),
    ];
    (out, vec![key], vec![of])
}

/// An offset to both sides keeps one dimension for each side, equal, naming nothing: lines with a
/// twin of their own length at that distance on each side. The file does not say which dimension
/// is which side; the first takes the side towards +x (or +y).
fn two_sided_offset(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, d: &crate::features::Dim, pname: &str,
) -> (Vec<Map<String, Value>>, Vec<String>, Vec<String>) {
    const T: f64 = 1e-7;
    let empty = || (vec![], vec![], vec![]);
    // (a sketch may hold several such offsets, told apart by their distance)
    let offsets: Vec<&crate::features::Dim> = sk.dims.iter()
        .filter(|x| x.cls == "sgSkOffsetDim" && (x.value - d.value).abs() <= T).collect();
    let [first, second] = offsets[..] else { return empty() };
    if !first.handles.is_empty() || !second.handles.is_empty() || first.value <= T {
        return empty();
    }
    let p = &sk.points;
    // each line's way (towards +x, or +y), its place across it and its stretch along it
    let placed: Vec<Option<((f64, f64), f64, f64, f64)>> = sk.lines.iter().map(|&(a, b)| {
        let (a, b) = (p[&a], p[&b]);
        let l = (b.0 - a.0).hypot(b.1 - a.1);
        if l <= T { return None; }
        let mut u = ((b.0 - a.0) / l, (b.1 - a.1) / l);
        if u.1 < -T || (u.1.abs() <= T && u.0 < 0.0) { u = (-u.0, -u.1); }
        let along = |z: (f64, f64)| z.0 * u.0 + z.1 * u.1;
        // across: positive towards +x for an upright line, towards +y for a level one
        let mut n = (-u.1, u.0);
        if n.0 < -T || (n.0.abs() <= T && n.1 < 0.0) { n = (-n.0, -n.1); }
        Some((u, a.0 * n.0 + a.1 * n.1, along(a).min(along(b)), along(a).max(along(b))))
    }).collect();
    let twin = |base: usize, side: f64| -> Option<usize> {
        let (u, c, s, e) = placed[base]?;
        let at = |guide: bool| {
            let mut found = (0..placed.len()).filter(|&j| sk.construction.contains(&j) == guide && placed[j].is_some_and(|(v, c2, s2, e2)| {
                (u.0 * v.1 - u.1 * v.0).abs() <= T && (c2 - c - side).abs() <= T && (s2 - s).abs() <= T && (e2 - e).abs() <= T
            }));
            (found.next(), found.next())
        };
        // a slot's sides may themselves be guides, its outline drawn along parts of them
        match at(false) {
            (None, _) => match at(true) { (found, None) => found, _ => None },
            (found, None) => found,
            _ => None,
        }
    };
    let mut triples: Vec<(usize, usize, usize)> = Vec::new();
    for base in 0..sk.lines.len() {
        let (Some(plus), Some(minus)) = (twin(base, first.value), twin(base, -first.value)) else { continue };
        if triples.iter().all(|x| x.1 != plus && x.2 != minus) {
            triples.push((base, plus, minus));
        }
    }
    // (one line with a side on each hand is an offset only where it is a centre line)
    if triples.is_empty() || (triples.len() < 2 && !sk.construction.contains(&triples[0].0)) {
        return empty();
    }
    let (mut out, mut lp, mut sources) = empty();
    for (base, plus, minus) in triples {
        let line = if d.name == first.name { plus } else { minus };
        let (key, from) = (format!("l{}", line + 1), format!("l{}", base + 1));
        let (Some(&a), Some(&b), Some(&pt)) = (cindex.get(&key), cindex.get(&from), index.get(&sk.lines[line].0)) else { return empty() };
        out.push(obj(json!({"type": "parallel", "a": a, "b": b})));
        out.push(obj(json!({"type": "point_line_distance", "p": pt, "l": b, "param": pname, "value": round(first.value * 1000.0, 9)})));
        // and its ends stay level with the line's own
        let Some((u, ..)) = placed[line] else { return empty() };
        let level = match (u.0.abs() <= T, u.1.abs() <= T) {
            (true, _) => Some("horizontal_points"),
            (_, true) => Some("vertical_points"),
            _ => None,
        };
        let along = |id: u32| p[&id].0 * u.0 + p[&id].1 * u.1;
        for end in level.iter().flat_map(|_| [sk.lines[line].0, sk.lines[line].1]) {
            let mate = [sk.lines[base].0, sk.lines[base].1].into_iter().find(|m| (along(*m) - along(end)).abs() <= T);
            if let (Some(&x), Some(&y)) = (mate.and_then(|m| index.get(&m)), index.get(&end)) {
                out.push(obj(json!({"type": level, "p": x, "q": y})));
            }
        }
        lp.push(key);
        sources.push(from);
    }
    (out, lp, sources)
}

/// A dimensioned open path offset with two straight end caps.
/// Require a unique geometric correspondence and a dimensioned source path.
fn capped_offset_constraints(
    sk: &Sketch, index: &IndexMap<u32, usize>, cindex: &HashMap<String, usize>, val: f64,
    pname: &str, done: &mut HashSet<String>,
) -> (Vec<Map<String, Value>>, Vec<String>, Vec<String>) {
    const T: f64 = 1e-7;
    let empty = || (vec![], vec![], vec![]);
    if !val.is_finite() || val <= T || !done.is_empty() || !sk.circles.is_empty() || !sk.splines.is_empty()
        || sk.dims.iter().filter(|d| d.cls == "sgSkOffsetDim").count() != 1 {
        return empty();
    }
    let p = &sk.points;
    let lines: BTreeMap<String, (u32, u32)> = sk.lines.iter().enumerate()
        .filter(|(i, _)| !sk.construction.contains(i)).map(|(i, l)| (format!("l{}", i + 1), *l)).collect();
    let arcs: BTreeMap<String, (u32, u32, u32)> = sk.arcs.iter().enumerate()
        .filter(|(i, _)| !sk.construction_arcs.contains(i)).map(|(i, a)| (format!("a{}", i + 1), *a)).collect();
    let keys: BTreeSet<String> = lines.keys().chain(arcs.keys()).cloned().collect();
    if !(4..=64).contains(&keys.len()) || keys.iter().any(|k| !cindex.contains_key(k)) {
        return empty();
    }
    let rings = loops(sk);
    if rings.len() != 1 || rings[0].0.len() != keys.len()
        || rings[0].0.iter().cloned().collect::<BTreeSet<_>>() != keys {
        return empty();
    }
    let line_match = |l1: (u32, u32), l2: (u32, u32)| {
        let (a, b, c, d) = (p[&l1.0], p[&l1.1], p[&l2.0], p[&l2.1]);
        let (u, v) = ((b.0-a.0, b.1-a.1), (d.0-c.0, d.1-c.1));
        let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
        if lu.min(lv) <= T || (u.0*v.1-u.1*v.0).abs() > T*lu*lv {
            return false;
        }
        if [c, d].iter().any(|z| (((z.0-a.0)*u.1-(z.1-a.1)*u.0).abs()/lu-val).abs() > T) {
            return false;
        }
        let ts = [c, d].map(|z| ((z.0-a.0)*u.0+(z.1-a.1)*u.1)/lu);
        lu.min(ts[0].max(ts[1])) - 0.0_f64.max(ts[0].min(ts[1])) > T
    };
    let mut matches: BTreeMap<String, Vec<String>> = keys.iter().map(|k| (k.clone(), vec![])).collect();
    for (k, &ln) in &lines {
        for (k2, &ln2) in &lines {
            if k < k2 && line_match(ln, ln2) && line_match(ln2, ln) {
                matches.get_mut(k).unwrap().push(k2.clone());
                matches.get_mut(k2).unwrap().push(k.clone());
            }
        }
    }
    for (k, &(a, _, c)) in &arcs {
        for (k2, &(a2, _, c2)) in &arcs {
            if k < k2 && dist(p[&c], p[&c2]) < T
                && ((dist(p[&a], p[&c])-dist(p[&a2], p[&c2])).abs()-val).abs() < T {
                matches.get_mut(k).unwrap().push(k2.clone());
                matches.get_mut(k2).unwrap().push(k.clone());
            }
        }
    }
    if matches.values().any(|v| v.len() > 1) { return empty(); }
    let caps: BTreeSet<_> = matches.iter().filter(|(_, v)| v.is_empty()).map(|(k, _)| k.clone()).collect();
    if caps.len() != 2 || caps.iter().any(|k| !lines.contains_key(k)
        || (dist(p[&lines[k].0], p[&lines[k].1])-val).abs() > T) {
        return empty();
    }
    let point_key = |id: u32| {
        let (x, y) = p[&id];
        ((x*1e9).round() as i64, (y*1e9).round() as i64)
    };
    let ends: BTreeMap<_, _> = keys.iter().map(|k| {
        let (a, b) = if let Some(&(a, b)) = lines.get(k) { (a, b) } else { (arcs[k].0, arcs[k].1) };
        (k.clone(), [point_key(a), point_key(b)])
    }).collect();
    let adjacent = |a: &str, b: &str| ends[a].iter().any(|p| ends[b].contains(p));
    let mut pending: BTreeSet<_> = keys.difference(&caps).cloned().collect();
    let mut components: Vec<BTreeSet<String>> = Vec::new();
    while let Some(first) = pending.first().cloned() {
        let mut todo = vec![first];
        let mut comp = BTreeSet::new();
        while let Some(k) = todo.pop() {
            if !comp.insert(k.clone()) { continue; }
            todo.extend(pending.iter().filter(|n| !comp.contains(*n) && adjacent(&k, n)).cloned());
        }
        pending = pending.difference(&comp).cloned().collect();
        components.push(comp);
    }
    if components.len() != 2 || components[0].len() != components[1].len()
        || components[0].iter().any(|k| !components[1].contains(&matches[k][0])) {
        return empty();
    }
    if caps.iter().any(|cap| components.iter().any(|comp| !comp.iter().any(|k| adjacent(cap, k)))) {
        return empty();
    }
    for k in &components[0] {
        for k2 in components[0].iter().filter(|k2| *k2 != k) {
            if adjacent(k, k2) != adjacent(&matches[k][0], &matches[k2][0]) { return empty(); }
        }
    }
    let mut dim_curves = HashSet::new();
    for d in &sk.dims {
        if d.cls == "sgSkOffsetDim" { continue; }
        for h in &d.handles {
            if h.cls == "sgLineHandle" || h.cls == "sgArcHandle" {
                let kind = if h.cls == "sgLineHandle" { "line" } else { "arc" };
                if let Some(k) = sk.curve_of.get(&curve_key(kind, h.id)) { dim_curves.insert(k.clone()); }
            }
        }
    }
    let scores = components.iter().map(|c| c.iter().filter(|k| dim_curves.contains(*k)).count()).collect::<Vec<_>>();
    if scores[0].min(scores[1]) != 0 || scores[0].max(scores[1]) == 0 || caps.iter().any(|k| dim_curves.contains(k)) {
        return empty();
    }
    let target = &components[if scores[0] > scores[1] { 1 } else { 0 }];
    let mut out: Vec<Map<String, Value>> = Vec::new();
    let mut sources = Vec::new();
    let mut tangent_arcs = HashSet::new();
    for k in target {
        let partner = &matches[k][0];
        sources.push(partner.clone());
        if let Some(&(a, _)) = lines.get(k) {
            out.push(obj(json!({"type": "parallel", "a": cindex[k], "b": cindex[partner]})));
            out.push(obj(json!({"type": "point_line_distance", "p": index[&a], "l": cindex[partner], "param": pname, "value": round(val*1000.0, 9)})));
        } else {
            out.push(obj(json!({"type": "concentric", "a": cindex[k], "b": cindex[partner]})));
            let (a, _, ctr) = arcs[k];
            let radius = dist(p[&a], p[&ctr]);
            for k2 in target.iter().filter(|k2| lines.contains_key(*k2)) {
                if adjacent(k, k2) {
                    let (a2, b2) = lines[k2];
                    let (u, v) = (p[&a2], p[&b2]);
                    let length = dist(u, v);
                    let distance = if length > 0.0 { ((p[&ctr].0-u.0)*(v.1-u.1)-(p[&ctr].1-u.1)*(v.0-u.0)).abs()/length } else { -1.0 };
                    if (distance-radius).abs() < T {
                        out.push(obj(json!({"type": "tangent", "a": cindex[k], "b": cindex[k2]})));
                        tangent_arcs.insert(k.clone());
                    }
                }
            }
        }
    }
    // Each arc needs a tangent offset line to carry the offset distance.
    if !target.iter().any(|k| lines.contains_key(k))
        || target.iter().any(|k| arcs.contains_key(k) && !tangent_arcs.contains(k)) {
        return empty();
    }
    done.extend(target.iter().cloned());
    (out, target.iter().cloned().collect(), sources)
}

#[derive(Clone, Copy)]
enum Ent {
    Point(usize, (f64, f64)),
    Line(usize, ((f64, f64), (f64, f64))),
    Arc(usize, ((f64, f64), f64)),
}

impl Ent {
    fn idx(&self) -> usize {
        match self {
            Ent::Point(i, _) | Ent::Line(i, _) | Ent::Arc(i, _) => *i,
        }
    }
}

/// The sketch's relations as SolidCraft constraints (types decoded: 4 horizontal, 5 vertical,
/// 6 tangent, 7 parallel, 8 perpendicular, 9 coincident / on curve, 12 midpoint, 13 at two lines'
/// intersection, 14 / 57 equal, 27 collinear, 28 concentric, 11 symmetric, 25 / 26 level or
/// plumb), written only when they hold in the sketch as read.
fn relation_constraints_mode(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &[Value], point_mode: &str, tol: f64, cdelta: i64, stable: bool, stable_map: Option<&HashMap<(String, u16), bool>>) -> Vec<Map<String, Value>> {
    let p = sk.points.clone();
    let order = if sk.point_order.is_empty() { sk.points.keys().copied().collect::<Vec<_>>() } else { sk.point_order.clone() };
    let cindex: HashMap<String, usize> = curves.iter().enumerate().map(|(n, c)| (c["id"].as_str().unwrap().to_string(), n)).collect();
    #[allow(non_snake_case)]
    let T: f64 = tol;
    let mut out: Vec<Map<String, Value>> = Vec::new();
    sk.relations_skipped = 0;
    let ent = |kind: &str, hid: u32, mode: &str| -> Option<Ent> {
        if kind == "point" {
            let pid = match mode {
                // (h + 1, shifted where the sketch's ids start later)
                "offset" => hid.checked_add(1 + sk.handle_shift),
                "direct" => Some(hid),
                "position" => order.get(hid as usize).copied(),
                "rawpos" => sk.raw_point_ids.get(hid as usize).copied().flatten(),
                _ => hid.checked_sub(1).and_then(|h| order.get(h as usize).copied()),
            }?;
            if !p.contains_key(&pid) || !index.contains_key(&pid) {
                return None;
            }
            return Some(Ent::Point(index[&pid], p[&pid]));
        }
        let use_rec = stable_map.map_or(stable, |m| m.get(&(kind.to_string(), hid as u16)).copied().unwrap_or(stable));
        let key = if use_rec {
            sk.srec_of.get(&(kind.to_string(), hid as u16))?
        } else {
            let shifted = u32::try_from(hid as i64 + cdelta).ok()?;
            sk.curve_of.get(&curve_key(kind, shifted))?
        };
        let ci = *cindex.get(key)?;
        let n: usize = key[1..].parse::<usize>().ok()? - 1;
        match &key[..1] {
            "l" => {
                let (a, b) = sk.lines[n];
                Some(Ent::Line(ci, (p[&a], p[&b])))
            }
            "a" => {
                let (a, _b, c) = sk.arcs[n];
                Some(Ent::Arc(ci, (p[&c], dist(p[&a], p[&c]))))
            }
            _ => {
                let (c, r) = sk.circles[n];
                Some(Ent::Arc(ci, (p[&c], r)))
            }
        }
    };
    let dv = |l: ((f64, f64), (f64, f64))| (l.1 .0 - l.0 .0, l.1 .1 - l.0 .1);
    let on_line = |q: (f64, f64), l: ((f64, f64), (f64, f64))| {
        let d = dv(l);
        let n = d.0.hypot(d.1);
        n > T && ((q.0 - l.0 .0) * d.1 - (q.1 - l.0 .1) * d.0).abs() <= T * n
    };
    let cross_dot = |l1, l2| {
        let (u, v) = (dv(l1), dv(l2));
        let n = u.0.hypot(u.1) * v.0.hypot(v.1);
        if n != 0.0 { ((u.0 * v.1 - u.1 * v.0).abs() / n, (u.0 * v.0 + u.1 * v.1).abs() / n) } else { (1.0, 1.0) }
    };
    let mut skipped = 0;
    for rel in sk.relations.clone() {
        let t = rel.kind;
        for grp in &rel.groups {
            let es: Vec<Option<Ent>> = grp.iter().map(|h| ent(&h.cls, h.id, point_mode)).collect();
            if es.is_empty() || es.iter().any(Option::is_none) {
                skipped += 1;
                continue;
            }
            let es: Vec<Ent> = es.into_iter().map(Option::unwrap).collect();
            let ls: Vec<(usize, ((f64, f64), (f64, f64)))> = es.iter().filter_map(|e| if let Ent::Line(i, l) = e { Some((*i, *l)) } else { None }).collect();
            let as_: Vec<(usize, ((f64, f64), f64))> = es.iter().filter_map(|e| if let Ent::Arc(i, a) = e { Some((*i, *a)) } else { None }).collect();
            let ps: Vec<(usize, (f64, f64))> = es.iter().filter_map(|e| if let Ent::Point(i, q) = e { Some((*i, *q)) } else { None }).collect();
            let mut con: Option<Vec<Value>> = None;
            // horizontal / vertical on one or more lines: the file can store the relation with
            // several lines in one group (measured on the Idea parts); each named line takes its
            // own constraint, and every one must hold as read
            if (t == 4 || t == 5) && !ls.is_empty() && es.len() == ls.len() {
                let axis = if t == 4 { 1 } else { 0 };
                if ls.iter().all(|(_, l)| { let v = dv(*l); [v.0, v.1][axis].abs() < T }) {
                    let ty = if t == 4 { "horizontal" } else { "vertical" };
                    con = Some(ls.iter().map(|(i, _)| json!({"type": ty, "l": i})).collect());
                }
            } else if t == 6 && es.len() == 2 && ps.is_empty() {
                if as_.len() == 1 && ls.len() == 1 {
                    let ((c, r), l) = (as_[0].1, ls[0].1);
                    let d = dv(l);
                    let n = d.0.hypot(d.1);
                    if n != 0.0 && (((c.0 - l.0 .0) * d.1 - (c.1 - l.0 .1) * d.0).abs() / n - r).abs() < T {
                        con = Some(vec![json!({"type": "tangent", "a": es[0].idx(), "b": es[1].idx()})]);
                    }
                } else if as_.len() == 2 {
                    let dd = dist(as_[0].1 .0, as_[1].1 .0);
                    if (dd - (as_[0].1 .1 + as_[1].1 .1)).abs() < T || (dd - (as_[0].1 .1 - as_[1].1 .1).abs()).abs() < T {
                        con = Some(vec![json!({"type": "tangent", "a": es[0].idx(), "b": es[1].idx()})]);
                    }
                }
            } else if (t == 7 || t == 8 || t == 27) && ls.len() == 2 && es.len() == 2 {
                let (c_, d_) = cross_dot(ls[0].1, ls[1].1);
                if t == 7 && c_ < T {
                    con = Some(vec![json!({"type": "parallel", "a": ls[0].0, "b": ls[1].0})]);
                } else if t == 8 && d_ < T {
                    con = Some(vec![json!({"type": "perpendicular", "a": ls[0].0, "b": ls[1].0})]);
                } else if t == 27 && c_ < T && on_line(ls[1].1 .0, ls[0].1) {
                    con = Some(vec![json!({"type": "collinear", "a": ls[0].0, "b": ls[1].0})]);
                }
            } else if (t == 14 || t == 56 || t == 57) && es.len() == 2 && ps.is_empty() {
                if ls.len() == 2 {
                    let (a, b) = (dv(ls[0].1), dv(ls[1].1));
                    if (a.0.hypot(a.1) - b.0.hypot(b.1)).abs() < T {
                        con = Some(vec![json!({"type": "equal", "a": ls[0].0, "b": ls[1].0})]);
                    }
                } else if as_.len() == 2 && (as_[0].1 .1 - as_[1].1 .1).abs() < T {
                    con = Some(vec![json!({"type": "equal", "a": as_[0].0, "b": as_[1].0})]);
                }
            } else if t == 28 && as_.len() == 2 && es.len() == 2 && dist(as_[0].1 .0, as_[1].1 .0) < T {
                let mut held = vec![json!({"type": "concentric", "a": as_[0].0, "b": as_[1].0})];
                // coradial: the radius is shared too
                if (as_[0].1 .1 - as_[1].1 .1).abs() < T { held.push(json!({"type": "equal", "a": as_[0].0, "b": as_[1].0})); }
                con = Some(held);
            } else if (t == 9 || t == 12) && es.len() == 2 {
                if ps.len() == 2 && dist(ps[0].1, ps[1].1) < T && ps[0].0 != ps[1].0 {
                    con = Some(vec![json!({"type": "coincident", "p": ps[0].0, "q": ps[1].0})]);
                } else if ps.len() == 1 && ls.len() == 1 && on_line(ps[0].1, ls[0].1) {
                    let l = ls[0].1;
                    let m = ((l.0 .0 + l.1 .0) / 2.0, (l.0 .1 + l.1 .1) / 2.0);
                    con = Some(vec![if t == 12 && dist(ps[0].1, m) < T {
                        json!({"type": "midpoint", "p": ps[0].0, "l": ls[0].0})
                    } else {
                        json!({"type": "point_on_curve", "p": ps[0].0, "c": ls[0].0})
                    }]);
                } else if ps.len() == 1 && as_.len() == 1 && (dist(ps[0].1, as_[0].1 .0) - as_[0].1 .1).abs() < T {
                    con = Some(vec![json!({"type": "point_on_curve", "p": ps[0].0, "c": as_[0].0})]);
                }
            } else if t == 13 && ps.len() == 1 && ls.len() + as_.len() == 2 && es.len() == 3
                && ls.iter().all(|l| on_line(ps[0].1, l.1))
                && as_.iter().all(|a| ((ps[0].1 .0 - a.1 .0 .0).hypot(ps[0].1 .1 - a.1 .0 .1) - a.1 .1).abs() < T)
            {
                // a point at two curves' intersection: on both lines and/or arcs
                con = Some(ls.iter().map(|l| json!({"type": "point_on_curve", "p": ps[0].0, "c": l.0, "meet": true}))
                    .chain(as_.iter().map(|a| json!({"type": "point_on_curve", "p": ps[0].0, "c": a.0, "meet": true})))
                    .collect());
            } else if t == 11 && ps.len() == 2 && ls.len() == 1 {
                let (a, b) = (ps[0].1, ps[1].1);
                let m = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                let ab = (b.0 - a.0, b.1 - a.1);
                let d = dv(ls[0].1);
                if on_line(m, ls[0].1) && (ab.0 * d.0 + ab.1 * d.1).abs() < T * ab.0.hypot(ab.1).max(T) * d.0.hypot(d.1) {
                    con = Some(vec![json!({"type": "symmetric", "p": ps[0].0, "q": ps[1].0, "l": ls[0].0})]);
                }
            } else if t == 11 && as_.len() == 2 && ls.len() == 1 && es.len() == 3 {
                // arcs symmetric about a line: their centres mirror in it and their radii are
                // equal. The centres are written as the sketch points they are.
                let ((c1, r1), (c2, r2)) = (as_[0].1, as_[1].1);
                let m = ((c1.0 + c2.0) / 2.0, (c1.1 + c2.1) / 2.0);
                let ab = (c2.0 - c1.0, c2.1 - c1.1);
                let d = dv(ls[0].1);
                let p1 = p.iter().find(|(k, v)| **v == c1 && index.contains_key(*k)).map(|(k, _)| *k);
                let p2 = p.iter().find(|(k, v)| **v == c2 && index.contains_key(*k)).map(|(k, _)| *k);
                if let (Some(p1), Some(p2)) = (p1, p2) {
                    if (r1 - r2).abs() < T
                        && on_line(m, ls[0].1)
                        && (ab.0 * d.0 + ab.1 * d.1).abs() < T * ab.0.hypot(ab.1).max(T) * d.0.hypot(d.1)
                    {
                        con = Some(vec![json!({"type": "symmetric", "p": index[&p1], "q": index[&p2], "l": ls[0].0}),
                                        json!({"type": "equal", "a": as_[0].0, "b": as_[1].0})]);
                    }
                }
            } else if (t == 25 || t == 26) && ps.len() == 2 && es.len() == 2 {
                if (ps[0].1 .1 - ps[1].1 .1).abs() < T {
                    con = Some(vec![json!({"type": "horizontal_points", "p": ps[0].0, "q": ps[1].0})]);
                } else if (ps[0].1 .0 - ps[1].1 .0).abs() < T {
                    con = Some(vec![json!({"type": "vertical_points", "p": ps[0].0, "q": ps[1].0})]);
                }
            }
            match con {
                None => skipped += 1,
                Some(cs) => out.extend(cs.into_iter().map(obj)),
            }
        }
    }
    sk.relations_skipped = skipped;
    // one constraint once (a relation can be stored twice)
    let mut seen: HashSet<String> = HashSet::new();
    out.into_iter()
        .filter(|c| {
            let mut items: Vec<(&String, &Value)> = c.iter().collect();
            items.sort_by(|a, b| a.0.cmp(b.0));
            seen.insert(serde_json::to_string(&items).unwrap())
        })
        .collect()
}

/// Rank curve numbering shifts using the sketch's unresolved operands, as in the Python writer.
fn curve_shifts(sk: &Sketch) -> Vec<i64> {
    let mut unresolved = Vec::new();
    for rel in &sk.relations {
        for h in rel.groups.iter().flatten() {
            if h.cls == "line" || h.cls == "arc" {
                unresolved.push((h.cls.clone(), h.id));
            }
        }
    }
    for h in sk.dims.iter().flat_map(|d| &d.handles) {
        let kind = match h.cls.as_str() {
            "sgLineHandle" => "line",
            "sgArcHandle" => "arc",
            _ => continue,
        };
        unresolved.push((kind.to_string(), h.id));
    }
    unresolved.retain(|(kind, id)| {
        let key = (kind.clone(), *id as u16);
        !sk.srec_of.contains_key(&key) && !sk.curve_of.contains_key(&key)
    });
    let mut ranked = Vec::new();
    for distance in 1..=8i64 {
        for shift in [distance, -distance] {
            let count = unresolved.iter().filter(|(kind, id)| {
                let shifted = *id as i64 + shift;
                (0..=u16::MAX as i64).contains(&shifted)
                    && sk.curve_of.contains_key(&(kind.clone(), shifted as u16))
            }).count();
            if count > 0 {
                ranked.push((shift, count));
            }
        }
    }
    ranked.sort_by_key(|(shift, count)| (std::cmp::Reverse(*count), shift.abs()));
    let mut shifts = vec![0, 1, -1];
    shifts.extend(ranked.into_iter().take(6).map(|(shift, _)| shift).filter(|s| !matches!(s, 1 | -1)));
    shifts
}

fn relation_operand_resolves(sk: &Sketch, h: &Handle, shifts: &[i64]) -> bool {
    if h.cls == "point" {
        let order_len = if sk.point_order.is_empty() { sk.points.len() } else { sk.point_order.len() };
        return h.id.checked_add(1).is_some_and(|id| sk.points.contains_key(&id))
            || sk.points.contains_key(&h.id)
            || (h.id as usize) < order_len
            || (h.id > 0 && (h.id as usize) <= order_len)
            || (h.id as usize) < sk.raw_point_ids.len();
    }
    shifts.iter().any(|shift| {
        let Ok(id) = u16::try_from(h.id as i64 + shift) else { return false };
        let key = (h.cls.clone(), id);
        sk.srec_of.contains_key(&key) || sk.curve_of.contains_key(&key)
    })
}

/// Read a group at one curve numbering shift. An empty result means that more than one
/// interpretation held at the same tolerance. None means no interpretation held.
fn unique_relation_reading(sk: &Sketch, index: &IndexMap<u32, usize>, curves: &[Value],
                           kind: u32, group: &[Handle], shift: i64, modes: &[&str]) -> Option<Vec<Map<String, Value>>> {
    let mut trial = sk.clone();
    trial.relations = vec![crate::features::Relation { kind, groups: vec![group.to_vec()] }];
    for tol in [1e-9, 5e-5] {
        let mut matches: IndexMap<String, Vec<Map<String, Value>>> = IndexMap::new();
        for &mode in modes {
            let got = relation_constraints_mode(&mut trial, index, curves, mode, tol, shift, false, None);
            if !got.is_empty() {
                matches.entry(serde_json::to_string(&got).unwrap()).or_insert(got);
                if mode == modes[0] { break; }
            }
        }
        if matches.len() == 1 { return matches.into_iter().next().map(|(_, v)| v); }
        if !matches.is_empty() { return Some(Vec::new()); }
    }
    None
}

/// Curve numbering can drift within a sketch. Prefer shifts supported by other unresolved
/// groups, as in the Python reader. A tie favours the nearest shift, then the lower one.
fn retry_relation_shifts(sk: &Sketch, index: &IndexMap<u32, usize>, curves: &[Value],
                         groups: &[(u32, Vec<Handle>)], modes: &[&str]) -> Vec<Option<(Vec<Map<String, Value>>, i64)>> {
    type ConstraintList = Vec<Map<String, Value>>;
    let mut readings: HashMap<(u32, Vec<Handle>), Vec<(i64, ConstraintList)>> = HashMap::new();
    let mut support: HashMap<i64, usize> = HashMap::new();
    for (kind, group) in groups {
        let key = (*kind, group.clone());
        if readings.contains_key(&key) { continue; }
        let mut found = Vec::new();
        for shift in (-10..=10).filter(|shift| *shift != 0) {
            if let Some(got) = unique_relation_reading(sk, index, curves, *kind, group, shift, modes) {
                *support.entry(shift).or_default() += 1;
                found.push((shift, got));
            }
        }
        readings.insert(key, found);
    }
    groups.iter().map(|(kind, group)| {
        readings.get(&(*kind, group.clone())).and_then(|found| {
            found.iter().min_by_key(|(shift, _)| (std::cmp::Reverse(support[shift]), shift.abs(), *shift))
                .and_then(|(shift, got)| if got.is_empty() { None } else { Some((got.clone(), *shift)) })
        })
    }).collect()
}

const POINT_MODES: [&str; 5] = ["offset", "direct", "position", "position1", "rawpos"];

/// The numberings a relation's points are tried in, the sketch's own first. Its dimensions say
/// which that is, or else the relations: the one in which at least two more of them hold exactly
/// than in the usual one. A point on the line it ends holds whatever was meant, so it is no vote.
fn relation_point_modes(sk: &Sketch, index: &IndexMap<u32, usize>, curves: &[Value]) -> [&'static str; 5] {
    let first = |lead: usize| {
        let mut modes = POINT_MODES;
        modes[..=lead].rotate_right(1);
        modes
    };
    if points_by_position(sk, &sk.points) { return first(4); }
    let mut votes = [0; 5];
    let mut trial = sk.clone();
    for rel in &sk.relations {
        for g in rel.groups.iter().filter(|g| g.iter().any(|h| h.cls == "point")) {
            trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![g.clone()] }];
            for (n, mode) in POINT_MODES.into_iter().enumerate() {
                let got = relation_constraints_mode(&mut trial, index, curves, mode, 1e-9, 0, false, None);
                votes[n] += got.iter().any(|c| c["type"] != "point_on_curve" || {
                    let curve = &curves[c["c"].as_u64().unwrap() as usize];
                    curve.get("a") != Some(&c["p"]) && curve.get("b") != Some(&c["p"])
                }) as usize;
            }
        }
    }
    let best = *votes.iter().max().unwrap();
    if best < votes[0] + 2 { return POINT_MODES; }
    first(votes.iter().position(|v| *v == best).unwrap())
}

/// Curves by (kind, handle), as `Sketch::curve_of` holds them.
type CurveTable = IndexMap<(String, u16), String>;

/// The curves the relations name, a handle taken as the curve's place among the sketch's curve
/// records. A line only its record holds is drawn as construction.
fn curves_by_place(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>) -> CurveTable {
    let named: std::collections::BTreeSet<(String, u32)> = sk.relations.iter().flat_map(|r| r.groups.iter().flatten())
        .filter(|h| h.cls != "point").map(|h| (h.cls.clone(), h.id)).collect();
    let mut out = CurveTable::new();
    for (kind, h) in named {
        let key = (kind, h as u16);
        if key.0 == "line" {
            let Some(line) = sk.record_lines.get(h as usize).copied().flatten() else { continue };
            if !index.contains_key(&line.0) || !index.contains_key(&line.1) { continue; }
            let at = record_line(sk, line, index, curves);
            out.insert(key, curves[at]["id"].as_str().unwrap().to_string());
        } else if key.0 == "arc" {
            let Some((centre, q, _)) = sk.record_circles.get(h as usize).copied().flatten() else { continue };
            if !index.contains_key(&centre) || !index.contains_key(&q) { continue; }
            let r = dist(sk.points[&centre], sk.points[&q]);
            let arc = sk.arcs.iter().position(|a| a.2 == centre && (a.0 == q || a.1 == q)).map(|n| format!("a{}", n + 1));
            let round = || sk.circles.iter().position(|c| c.0 == centre && (c.1 - r).abs() < 1e-9).map(|n| format!("c{}", n + 1));
            if let Some(cid) = arc.or_else(round) { out.insert(key, cid); }
        }
    }
    out
}

/// Whether reading the relations' points in this mode takes each by its place among the point records.
fn points_by_place(sk: &Sketch, mode: &str) -> bool {
    let own = |h: &crate::features::Handle| sk.raw_point_ids.get(h.id as usize).copied().flatten() == Some(h.id + 1 + sk.handle_shift);
    matches!(mode, "position" | "rawpos")
        || mode == "offset" && sk.relations.iter().flat_map(|r| r.groups.iter().flatten()).filter(|h| h.cls == "point").all(own)
}

/// `curves_by_place` where the sketch's relations number curves that way: at least two more of
/// those that name a curve hold exactly than with the usual numbers (`more` of them). `mode`: how they number points;
/// `usual`: how the usual curve numbers have them numbered.
fn placed_curves(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, mode: &str, usual: &str, more: usize) -> Option<CurveTable> {
    let count = |sk: &Sketch, drawn: &[Value], table: CurveTable, mode: &str| {
        let mut trial = sk.clone();
        trial.curve_of = table;
        let mut n = 0;
        for rel in &sk.relations {
            for g in rel.groups.iter().filter(|g| g.iter().any(|h| h.cls != "point")) {
                trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![g.clone()] }];
                let got = relation_constraints_mode(&mut trial, index, drawn, mode, 1e-9, 0, false, None);
                n += got.iter().any(|c| c["type"] != "point_on_curve" || {
                    let curve = &drawn[c["c"].as_u64().unwrap() as usize];
                    curve.get("a") != Some(&c["p"]) && curve.get("b") != Some(&c["p"])
                }) as usize;
            }
        }
        n
    };
    let (mut trial, mut drawn) = (sk.clone(), curves.clone());
    let table = curves_by_place(&mut trial, index, &mut drawn);
    if table.is_empty() || count(&trial, &drawn, table, mode) < count(sk, curves, sk.curve_of.clone(), usual) + more { return None; }
    Some(curves_by_place(sk, index, curves))
}

/// A point on a circular model edge can name an edge record absent from the sketch's curves.
/// Keep its recorded centre and radius as construction geometry, with the recorded rim point
/// setting the radius. The point in the relation remains free to travel along that circle.
fn recorded_edge_circle_point(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>, grp: &[Handle]) -> Option<Vec<Map<String, Value>>> {
    let [a, b] = grp else { return None };
    let (point, arc) = if a.cls == "point" { (a, b) } else { (b, a) };
    if point.cls != "point" || arc.cls != "arc" || sk.curve_of.contains_key(&curve_key("arc", arc.id)) { return None; }
    let &(centre, rim, true) = sk.record_circles.get(arc.id as usize)?.as_ref()? else { return None };
    let pid = sk.raw_point_ids.get(point.id as usize).copied().flatten()?;
    if pid == centre || pid == rim { return None; }
    let (&ci, &ri, &pi) = (index.get(&centre)?, index.get(&rim)?, index.get(&pid)?);
    let (c, r, p) = (*sk.points.get(&centre)?, *sk.points.get(&rim)?, *sk.points.get(&pid)?);
    let radius = dist(c, r);
    if !radius.is_finite() || radius <= 1e-9 || (dist(c, p) - radius).abs() > 1e-9 { return None; }
    let drawn = drawn_points(sk);
    let existing = sk.circles.iter().enumerate().find(|(n, (ctr, rad))|
        sk.construction_circles.contains(n) && *ctr == centre && (*rad - radius).abs() < 1e-9).map(|(n, _)| n);
    let n = existing.unwrap_or_else(|| {
        let n = sk.circles.len();
        sk.circles.push((centre, radius));
        sk.construction_circles.insert(n);
        n
    });
    let cid = format!("c{}", n + 1);
    let at = if let Some(at) = curves.iter().position(|c| c["id"] == cid.as_str()) { at } else {
        curves.push(json!({"c": ci, "construction": true, "id": cid, "r": radius * 1000.0, "type": "circle"}));
        curves.len() - 1
    };
    sk.outside_points.extend([centre, rim].into_iter().filter(|q| !drawn.contains(q)));
    Some(vec![obj(json!({"type": "point_on_curve", "p": ri, "c": at})),
              obj(json!({"type": "point_on_curve", "p": pi, "c": at}))])
}

fn relation_constraints(sk: &mut Sketch, index: &IndexMap<u32, usize>, curves: &mut Vec<Value>) -> Vec<Map<String, Value>> {
    // (constraints, the shift their curve handles were read at, whether they name a curve)
    let mut found: Vec<(Vec<Map<String, Value>>, i64, bool)> = Vec::new();
    let mut skipped = 0;
    sk.relations_written = 0;
    let mut modes = relation_point_modes(sk, index, curves);
    let mut placed = if points_by_place(sk, modes[0]) { placed_curves(sk, index, curves, modes[0], modes[0], 2) } else { None };
    // curves numbered by place name their points by place too; changing both takes stronger evidence
    if placed.is_none() && !points_by_place(sk, modes[0]) {
        placed = placed_curves(sk, index, curves, "rawpos", modes[0], 4);
        if placed.is_some() { modes[0] = "rawpos"; }
    }
    if placed.is_none() {
        number_lines_by_record(sk);
    }
    // curve records a relation references, materialized as construction lines from the file's
    // own endpoints (after the dimensions are written, so they cannot disturb them); the
    // relation's own geometry check then decides whether its handle means such a record
    if placed.is_none() {
        let mut want: std::collections::BTreeSet<(String, u16)> = std::collections::BTreeSet::new();
        for rel in &sk.relations {
            for g in &rel.groups {
                for h in g {
                    if h.cls == "line" || h.cls == "arc" {
                        want.insert((h.cls.clone(), h.id as u16));
                    }
                }
            }
        }
        for key in want {
            if sk.srec_of.contains_key(&key) {
                continue;
            }
            let Some(&(pa, pc, pk)) = sk.srec_geom.get(&key) else { continue };
            let (Some(&ia), Some(&ic)) = (index.get(&pa), index.get(&pc)) else { continue };
            if let Some(pk) = pk {
                let (Some(&ik),) = (index.get(&pk),) else { continue };
                let (a2, c2) = arc_ends(sk, pa, pc, pk);
                let (Some(&ia2), Some(&ic2)) = (index.get(&a2), index.get(&c2)) else { continue };
                sk.arcs.push((pa, pc, pk));
                let n = sk.arcs.len() - 1;
                sk.construction_arcs.insert(n);
                let cid = format!("a{}", n + 1);
                curves.push(json!({"a": ia2, "b": ic2, "c": ik, "construction": true, "id": cid, "type": "arc"}));
                sk.srec_of.insert(key, cid);
            } else {
                let cid = recovered_line(sk, curves, (pa, pc), (ia, ic));
                sk.srec_of.insert(key, cid);
            }
        }
    }
    let shifts = curve_shifts(sk);
    let mut retry = Vec::new();
    for rel in sk.relations.clone() {
        // Horizontal and vertical groups can name several independent lines.
        // Resolve each line separately, as the Python writer does.
        let kind = rel.kind;
        let groups = rel.groups.into_iter().flat_map(|g| {
            if matches!(kind, 4 | 5) && g.len() > 1 && g.iter().all(|h| h.cls == "line") {
                g.into_iter().map(|h| vec![h]).collect::<Vec<_>>()
            } else {
                vec![g]
            }
        });
        for grp in groups {
            if kind == 9 {
                if let Some(cons) = recorded_edge_circle_point(sk, index, curves, &grp) {
                    found.push((cons, 0, true));
                    sk.relations_written += 1;
                    continue;
                }
            }
            let mut written: Option<Vec<Map<String, Value>>> = None;
            let mut shift = 0;
            let mut ambiguous = false;
            if let Some(table) = &placed {
                let mut trial = sk.clone();
                trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![grp.clone()] }];
                trial.curve_of = table.clone();
                written = [1e-9, 5e-5].into_iter()
                    .map(|tol| relation_constraints_mode(&mut trial, index, curves, modes[0], tol, 0, false, None))
                    .find(|cons| !cons.is_empty());
            }
            'tables: for stable in [false, true] {
                if placed.is_some() {
                    break;
                }
                // the point handles' curve ids first; the curve records' own ids only when
                // nothing validates (a relation's handle can use either numbering)
                if stable && sk.srec_of.is_empty() {
                    break;
                }
                for &cdelta in &shifts {
                    if stable && cdelta != 0 {
                        break;
                    }
                    // the curve handles' numbering can be shifted like the points'; the file's own
                    // numbering (0) is tried first and a shifted reading only when nothing validates
                    for tol in [1e-9, 5e-5] {
                        // exact first; the 0.05 mm pass only when no reading holds exactly (see the Python)
                        let mut matches: IndexMap<String, Vec<Map<String, Value>>> = IndexMap::new();
                        for mode in modes {
                            let mut trial = sk.clone();
                            trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![grp.clone()] }];
                            let cons = relation_constraints_mode(&mut trial, index, curves, mode, tol, cdelta, stable, None);
                            if !cons.is_empty() {
                                matches.entry(serde_json::to_string(&cons).unwrap()).or_insert(cons);
                                if mode == modes[0] {
                                    break;
                                }
                            }
                        }
                        if matches.len() == 1 {
                            written = Some(matches.into_iter().next().unwrap().1);
                            shift = cdelta;
                            break 'tables;
                        }
                        if !matches.is_empty() {
                            ambiguous = true;
                            break;   // ambiguous at this tolerance: more tolerance won't disambiguate
                        }
                    }
                    if written.is_some() || ambiguous {
                        break;       // written, or ambiguous: another reading must not override either
                    }
                }
                if written.is_some() || ambiguous {
                    break;
                }
            }
            // a relation can number one curve by the point handles and another by the curve
            // records (measured on the samples): every mixed assignment is tried, and only one
            // may validate across all of them
            if written.is_none() && !ambiguous && placed.is_none() {
                let cvs: Vec<(String, u16)> = grp.iter().filter(|h| h.cls == "line" || h.cls == "arc").map(|h| (h.cls.clone(), h.id as u16)).collect();
                if cvs.len() >= 2 {
                    let avail: Vec<Vec<bool>> = cvs.iter().map(|kh| {
                        [false, true].iter().copied().filter(|&u| {
                            if u { sk.srec_of.contains_key(kh) } else { sk.curve_of.contains_key(&(kh.0.clone(), kh.1)) }
                        }).collect()
                    }).collect();
                    if avail.iter().all(|a| !a.is_empty()) {
                        let n = cvs.len();
                        let mut mixed: IndexMap<String, Vec<Map<String, Value>>> = IndexMap::new();
                        for mask in 0..(1usize << n) {
                            let combo: Vec<bool> = (0..n).map(|b| (mask >> b) & 1 == 1).collect();
                            if combo.iter().all(|&u| u) || combo.iter().all(|&u| !u) {
                                continue;   // the uniform readings already ran
                            }
                            let smap: HashMap<(String, u16), bool> = cvs.iter().cloned().zip(combo.iter().copied()).collect();
                            for tol in [1e-9, 5e-5] {
                                let mut mm: IndexMap<String, Vec<Map<String, Value>>> = IndexMap::new();
                                for mode in modes.iter().copied() {
                                    let mut trial = sk.clone();
                                    trial.relations = vec![crate::features::Relation { kind: rel.kind, groups: vec![grp.clone()] }];
                                    let got = relation_constraints_mode(&mut trial, index, curves, mode, tol, 0, false, Some(&smap));
                                    if !got.is_empty() {
                                        mm.entry(serde_json::to_string(&got).unwrap()).or_insert(got);
                                        if mode == modes[0] {
                                            break;
                                        }
                                    }
                                }
                                if !mm.is_empty() {
                                    mixed.extend(mm);
                                    break;
                                }
                            }
                        }
                        if mixed.len() == 1 {
                            written = Some(mixed.into_iter().next().unwrap().1);
                        }
                    }
                }
            }
            if let Some(cons) = written {
                found.push((cons, shift, grp.iter().any(|h| h.cls != "point")));
                sk.relations_written += 1;
            } else if !ambiguous && placed.is_none() && matches!(kind, 4 | 5 | 6 | 7 | 8 | 9 | 11 | 12 | 13 | 14 | 25 | 26 | 27 | 28 | 56 | 57)
                && grp.iter().all(|h| relation_operand_resolves(sk, h, &shifts)) {
                retry.push((kind, grp));
            } else if let Some(c) = record_line_tangent(sk, curves, kind, &grp) {
                found.push((vec![c], 0, true));
                sk.relations_written += 1;
            } else {
                skipped += 1;
            }
        }
    }
    for (got, &(rel_kind, ref grp)) in retry_relation_shifts(sk, index, curves, &retry, &modes).into_iter().zip(&retry) {
        if let Some((cons, shift)) = got {
            found.push((cons, shift, grp.iter().any(|h| h.cls != "point")));
            sk.relations_written += 1;
        } else if let Some(c) = record_line_tangent(sk, curves, rel_kind, grp) {
            found.push((vec![c], 0, true));
            sk.relations_written += 1;
        } else {
            skipped += 1;
        }
    }
    // A handle whose curve was not read can still land on some curve one number along where the
    // relation happens to hold. Where nearly all of the sketch reads at the file's own numbers,
    // such a reading names the wrong curve.
    let mut support: HashMap<i64, usize> = HashMap::new();
    for (_, shift, _) in found.iter().filter(|f| f.2) { *support.entry(*shift).or_default() += 1; }
    let own = support.get(&0).copied().unwrap_or(0);
    let mut out = Vec::new();
    for (cons, shift, _) in found {
        // (a tangent to a construction circle moves no curve of the profile: it sizes a polygon's
        // inscribed circle, and holds whichever side is named)
        let sizes_guide = cons.iter().all(|c| c.get("type").is_some_and(|t| t == "tangent")
            && ["a", "b"].iter().any(|k| c.get(*k).and_then(Value::as_u64)
                .and_then(|i| curves.get(i as usize))
                .is_some_and(|curve| curve["type"] == "circle" && curve["construction"] == true)));
        if shift != 0 && !sizes_guide && own >= (4 * support.get(&shift).copied().unwrap_or(0)).max(5) {
            sk.relations_written -= 1;
            skipped += 1;
            continue;
        }
        out.extend(cons);
    }
    sk.relations_skipped = skipped;
    let mut seen: HashSet<String> = HashSet::new();
    out.into_iter()
        .filter(|c| {
            let mut items: Vec<(&String, &Value)> = c.iter().collect();
            items.sort_by(|a, b| a.0.cmp(b.0));
            seen.insert(serde_json::to_string(&items).unwrap())
        })
        .collect()
}

/// The two loose ends of a sketch whose drawn curves make no closed loop but one open chain,
/// each as (point id, the way out of the chain there, a unit vector). SolidWorks cuts one side
/// of such a profile, its ends on the part's outline; SolidCraft needs it closed.
pub fn open_chain_ends(sk: &Sketch) -> Option<[(u32, (f64, f64)); 2]> {
    if !sk.circles.is_empty() || !sk.ellipses.is_empty() || !sk.conics.is_empty() || !sk.splines.is_empty() || !loops(sk).is_empty() {
        return None;
    }
    let p = &sk.points;
    let mut at: IndexMap<(i64, i64), Vec<(u32, (f64, f64))>> = IndexMap::new();
    let unit = |x: f64, y: f64| {
        let l = x.hypot(y);
        (l > 1e-12).then(|| (x / l, y / l))
    };
    for (n, &(a, c)) in sk.lines.iter().enumerate() {
        if sk.construction.contains(&n) {
            continue;
        }
        for (e, o) in [(a, c), (c, a)] {
            let u = unit(p[&e].0 - p[&o].0, p[&e].1 - p[&o].1)?;
            at.entry(key9(p[&e])).or_default().push((e, u));
        }
    }
    for (n, &(a, c, ctr)) in sk.arcs.iter().enumerate() {
        if construction_arc(sk, n) {
            continue;
        }
        for (e, o) in [(a, c), (c, a)] {
            // the tangent at the end, leaving the arc
            let (rx, ry) = (p[&e].0 - p[&ctr].0, p[&e].1 - p[&ctr].1);
            let mut u = unit(-ry, rx)?;
            if u.0 * (p[&e].0 - p[&o].0) + u.1 * (p[&e].1 - p[&o].1) < 0.0 {
                u = (-u.0, -u.1);
            }
            at.entry(key9(p[&e])).or_default().push((e, u));
        }
    }
    let ends: Vec<(u32, (f64, f64))> = at.values().filter(|v| v.len() == 1).map(|v| v[0]).collect();
    if ends.len() != 2 || at.values().any(|v| v.len() > 2) {
        return None;
    }
    Some([ends[0], ends[1]])
}

/// Closes an open chain (see `open_chain_ends`) on one side: each end carried on far past the
/// sketch, then round on the side `side` (+1: left of the line from the first end to the
/// second, −1: right). The cut then takes everything on that side, as SolidWorks does where the
/// ends lie on the part's outline. False where the sketch is no such chain.
///
/// With `side` ±2 the ends are carried on along the line through them instead, away from each
/// other: a half circle's ends both leave it the same way, and carried on along it they close
/// nothing (a cut through a slot's middle on its arc, keeping the round end).
pub fn close_open_chain(sk: &mut Sketch, side: f64) -> bool {
    let Some([(a, mut ua), (b, mut ub)]) = open_chain_ends(sk) else { return false };
    let p = sk.points.clone();
    let side = if side.abs() > 1.5 {
        let (dx, dy) = (p[&a].0 - p[&b].0, p[&a].1 - p[&b].1);
        let l = dx.hypot(dy);
        if l < 1e-12 {
            return false;
        }
        ua = (dx / l, dy / l);
        ub = (-dx / l, -dy / l);
        side.signum()
    } else {
        side
    };
    let (mut lo, mut hi) = ((f64::INFINITY, f64::INFINITY), (f64::NEG_INFINITY, f64::NEG_INFINITY));
    for (x, y) in p.values() {
        lo = (lo.0.min(*x), lo.1.min(*y));
        hi = (hi.0.max(*x), hi.1.max(*y));
    }
    // ten times the sketch, at least 1 m: past any part it is drawn on
    let far = 10.0 * (hi.0 - lo.0).max(hi.1 - lo.1).max(0.1);
    let (pa, pb) = (p[&a], p[&b]);
    let (cx, cy) = (pb.0 - pa.0, pb.1 - pa.1);
    let l = cx.hypot(cy);
    if l < 1e-12 {
        return false;
    }
    let n = (-cy / l * side, cx / l * side);
    let a1 = (pa.0 + ua.0 * far, pa.1 + ua.1 * far);
    let b1 = (pb.0 + ub.0 * far, pb.1 + ub.1 * far);
    let a2 = (a1.0 + n.0 * 2.0 * far, a1.1 + n.1 * 2.0 * far);
    let b2 = (b1.0 + n.0 * 2.0 * far, b1.1 + n.1 * 2.0 * far);
    let base = sk.points.keys().copied().max().unwrap_or(0).max(30_000_000) + 1;
    let ids = [base, base + 1, base + 2, base + 3];
    for (id, q) in ids.iter().zip([a1, a2, b2, b1]) {
        sk.points.insert(*id, q);
    }
    for (s, e) in [(a, ids[0]), (ids[0], ids[1]), (ids[1], ids[2]), (ids[2], ids[3]), (ids[3], b)] {
        sk.lines.push((s, e));
    }
    true
}

/// An open contour's curves: those joined end to end with the most of them (a contour flange takes
/// one chain; a line apart from it, such as a centreline the file doesn't mark, is construction).
fn main_chain(sk: &Sketch, cur: Vec<String>) -> Vec<String> {
    // the curves' ends, by where they are (two points of one place are one end)
    let at = |p: u32| sk.points.get(&p).map(|(u, v)| ((u * 1e7).round() as i64, (v * 1e7).round() as i64));
    let ends: Vec<Option<(Option<(i64, i64)>, Option<(i64, i64)>)>> = cur
        .iter()
        .map(|c| {
            let n: usize = c[1..].parse().ok()?;
            match &c[..1] {
                "l" => sk.lines.get(n - 1).map(|l| (at(l.0), at(l.1))),
                "a" => sk.arcs.get(n - 1).map(|a| (at(a.0), at(a.1))),
                "s" => sk.splines.get(n - 1).and_then(|s| Some((at(*s.first()?), at(*s.last()?)))),
                _ => None,
            }
        })
        .collect();
    if ends.iter().any(|e| e.is_none_or(|(a, b)| a.is_none() || b.is_none())) {
        return cur;
    }
    let ends: Vec<((i64, i64), (i64, i64))> = ends.into_iter().map(|e| { let (a, b) = e.unwrap(); (a.unwrap(), b.unwrap()) }).collect();
    let mut group: Vec<usize> = (0..cur.len()).collect();
    let find = |g: &Vec<usize>, mut i: usize| { while g[i] != i { i = g[i]; } i };
    for i in 0..cur.len() {
        for j in i + 1..cur.len() {
            let (a, b) = (ends[i], ends[j]);
            if a.0 == b.0 || a.0 == b.1 || a.1 == b.0 || a.1 == b.1 {
                let (ri, rj) = (find(&group, i), find(&group, j));
                group[rj] = ri;
            }
        }
    }
    let roots: Vec<usize> = (0..cur.len()).map(|i| find(&group, i)).collect();
    let mut count: HashMap<usize, usize> = HashMap::new();
    for r in &roots {
        *count.entry(*r).or_default() += 1;
    }
    if count.len() < 2 {
        return cur;
    }
    // the largest, where one is larger than every other
    let mut sizes: Vec<(usize, usize)> = count.into_iter().map(|(r, n)| (n, r)).collect();
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    if sizes[0].0 == sizes[1].0 {
        return cur;
    }
    cur.into_iter().zip(roots).filter(|(_, r)| *r == sizes[0].1).map(|(c, _)| c).collect()
}

/// (start, end) so that the arc runs anticlockwise from start to end as drawn.
pub fn arc_ends(sk: &Sketch, a: u32, c: u32, ctr: u32) -> (u32, u32) {
    let mut matching = sk.arcs.iter().enumerate().filter(|(_, &(x, y, q))|
        q == ctr && ((x == a && y == c) || (x == c && y == a))).map(|(n, _)| n);
    let index = matching.next().filter(|_| matching.next().is_none());
    if let Some(start) = index.and_then(|n| sk.arc_starts.get(&n)) {
        return if *start == a { (a, c) } else { (c, a) };   // its record says which way it is drawn
    }
    let (ends, along) = arc_turn(sk, a, c, ctr);
    let long = !along && index.is_some_and(|n| sk.long_arcs.contains(&n));
    if long { (ends.1, ends.0) } else { ends }
}

pub(crate) fn arc_ends_at(sk: &Sketch, n: usize) -> (u32, u32) {
    let (a, c, ctr) = sk.arcs[n];
    if let Some(start) = sk.arc_starts.get(&n) {
        return if *start == a { (a, c) } else { (c, a) };
    }
    let (ends, along) = arc_turn(sk, a, c, ctr);
    if !along && sk.long_arcs.contains(&n) { (ends.1, ends.0) } else { ends }
}

/// The arcs whose way round no line along them at either end settles (they run the shorter way
/// unless turned): the ones the search may also try the long way round.
pub fn short_arcs(sk: &Sketch) -> Vec<usize> {
    sk.arcs
        .iter()
        .enumerate()
        .filter(|(n, x)| !construction_arc(sk, *n) && !sk.arc_starts.contains_key(n) && key9(sk.points[&x.0]) != key9(sk.points[&x.1]) &&!arc_turn(sk, x.0, x.1, x.2).1)
        .map(|(n, _)| n)
        .collect()
}

/// arc_ends as drawn, and whether a line along the arc at one of its ends settled it.
fn arc_turn(sk: &Sketch, a: u32, c: u32, ctr: u32) -> ((u32, u32), bool) {
    let p = &sk.points;
    let key = |pid: u32| key9(p[&pid]);
    let (cx, cy) = p[&ctr];
    for (e, other) in [(a, c), (c, a)] {
        for &(l1, l2) in &sk.lines {
            if key(e) != key(l1) && key(e) != key(l2) {
                continue;
            }
            let o = if key(e) == key(l1) { l2 } else { l1 };
            let (dx, dy) = (p[&e].0 - p[&o].0, p[&e].1 - p[&o].1);
            let (rx, ry) = (p[&e].0 - cx, p[&e].1 - cy);
            let l = dx.hypot(dy) * rx.hypot(ry);
            if l == 0.0 || (dx * rx + dy * ry).abs() > 1e-6 * l {
                continue;
            }
            let ccw_leaves = -ry * dx + rx * dy > 0.0;
            return (if ccw_leaves { (e, other) } else { (other, e) }, true);
        }
    }
    let ((ax, ay), (bx, by)) = (p[&a], p[&c]);
    let sweep = ((by - cy).atan2(bx - cx) - (ay - cy).atan2(ax - cx)).rem_euclid(2.0 * std::f64::consts::PI);
    let short = if sweep > std::f64::consts::PI + 1e-12 { (c, a) } else { (a, c) };
    // Prefer the far-side sweep when two parallel sides extend away from
    // the recorded centre. Both sweeps can close the profile, and the search
    // can try the complementary sweep.
    if !sk.srec_geom.iter().any(|((kind, _), &(x, y, q))| kind == "arc" &&
        q == Some(ctr) && ((x == a && y == c) || (x == c && y == a))) {
        return (short, false);
    }
    let mut sides = Vec::new();
    for e in [a, c] {
        let incident: Vec<u32> = sk.lines.iter().enumerate()
            .filter(|(n, _)| !sk.construction.contains(n))
            .filter_map(|(_, &(l1, l2))| {
                if key(e) == key(l1) { Some(l2) }
                else if key(e) == key(l2) { Some(l1) } else { None }
            }).collect();
        if incident.len() != 1 {
            return (short, false);
        }
        let (dx, dy) = (p[&incident[0]].0 - p[&e].0, p[&incident[0]].1 - p[&e].1);
        let (rx, ry) = (p[&e].0 - cx, p[&e].1 - cy);
        let (length, radius) = (dx.hypot(dy), rx.hypot(ry));
        if length < crate::features::TOL || radius < crate::features::TOL ||
            dx * rx + dy * ry <= 1e-6 * length * radius {
            return (short, false);
        }
        sides.push((dx / length, dy / length));
    }
    if (sides[0].0 - sides[1].0).hypot(sides[0].1 - sides[1].1) <= 1e-6 {
        ((short.1, short.0), false)
    } else {
        (short, false)
    }
}

pub type Poly = Vec<(f64, f64)>;

/// Points along an arc from its start to its end (counterclockwise), an eighth of a turn apart at most.
fn arc_poly(sk: &Sketch, n: usize) -> Poly {
    use std::f64::consts::PI;
    let (a, _c, ctr) = sk.arcs[n];
    let p = &sk.points;
    let (cx, cy) = p[&ctr];
    let r = (p[&a].0 - cx).hypot(p[&a].1 - cy);
    let (a2, c2) = arc_ends_at(sk, n);
    let t0 = (p[&a2].1 - cy).atan2(p[&a2].0 - cx);
    let mut t1 = (p[&c2].1 - cy).atan2(p[&c2].0 - cx);
    if t1 <= t0 {
        t1 += 2.0 * PI;
    }
    let k = 2.max(((t1 - t0) / (PI / 8.0)).ceil() as usize);
    (0..=k)
        .map(|i| {
            let t = t0 + (t1 - t0) * i as f64 / k as f64;
            (cx + r * t.cos(), cy + r * t.sin())
        })
        .collect()
}

/// Closed loops of the sketch's curves: (curve ids as sketch_feature names them, a polygon
/// through the loop for nesting tests).
pub fn loops(sk: &Sketch) -> Vec<(Vec<String>, Poly)> {
    use std::f64::consts::PI;
    let p = &sk.points;
    let mut edges: Vec<(String, u32, u32, Poly)> = Vec::new();
    for (n, &(a, c)) in sk.lines.iter().enumerate() {
        if !sk.construction.contains(&n) {
            edges.push((format!("l{}", n + 1), a, c, vec![p[&a], p[&c]]));
        }
    }
    for (n, &(a, c, _)) in sk.arcs.iter().enumerate() {
        if construction_arc(sk, n) {
            continue; // construction arcs bound no profile, as construction lines
        }
        edges.push((format!("a{}", n + 1), a, c, arc_poly(sk, n)));
    }
    for (n, &(a, b, apex, rho)) in sk.conics.iter().enumerate() {
        // the rational quadratic from a to b about the apex, its weight rho / (1 - rho)
        let w = rho / (1.0 - rho);
        let (pa, pb, px) = (p[&a], p[&b], p[&apex]);
        let poly = (0..=8).map(|i| {
            let t = i as f64 / 8.0;
            let (k0, k1, k2) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t) * w, t * t);
            let s = k0 + k1 + k2;
            ((k0 * pa.0 + k1 * px.0 + k2 * pb.0) / s, (k0 * pa.1 + k1 * px.1 + k2 * pb.1) / s)
        });
        edges.push((format!("n{}", n + 1), a, b, poly.collect()));
    }
    let mut out: Vec<(Vec<String>, Poly)> = Vec::new();
    for (n, fit) in sk.splines.iter().enumerate() {
        let mut poly = if sk.construction_splines.contains(&n) { Vec::new() } else { crate::features::splines::outline(sk, n) };
        if poly.is_empty() {
            continue;
        }
        let (a, c) = (fit[0], *fit.last().unwrap());
        if (p[&a].0 - p[&c].0).hypot(p[&a].1 - p[&c].1) < crate::features::TOL {      // (closed)
            poly.pop();
            out.push((vec![format!("s{}", n + 1)], poly));
        } else {
            edges.push((format!("s{}", n + 1), a, c, poly));
        }
    }
    for (n, &(ctr, r)) in sk.circles.iter().enumerate() {
        if sk.construction_circles.contains(&n) {
            continue; // construction circles bound no profile either
        }
        let (cx, cy) = p[&ctr];
        out.push((
            vec![format!("c{}", n + 1)],
            (0..16).map(|k| (cx + r * (2.0 * PI * k as f64 / 16.0).cos(), cy + r * (2.0 * PI * k as f64 / 16.0).sin())).collect(),
        ));
    }
    for (n, &(ctr, maj, r)) in sk.ellipses.iter().enumerate() {
        let (c, m) = (p[&ctr], p[&maj]);
        let a = (m.0 - c.0).hypot(m.1 - c.1);
        let (ex, ey) = ((m.0 - c.0) / a, (m.1 - c.1) / a);
        let at = |t: f64| (c.0 + a * t.cos() * ex - r * t.sin() * ey, c.1 + a * t.cos() * ey + r * t.sin() * ex);
        out.push((vec![format!("e{}", n + 1)], (0..32).map(|k| at(2.0 * PI * k as f64 / 32.0)).collect()));
    }
    let key = |pid: u32| key9(p[&pid]);
    let mut at: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, e) in edges.iter().enumerate() {
        at.entry(key(e.1)).or_default().push(i);
        at.entry(key(e.2)).or_default().push(i);
    }
    let mut used: HashSet<String> = HashSet::new();
    for e in &edges {
        if used.contains(&e.0) {
            continue;
        }
        let mut ids = vec![e.0.clone()];
        let mut poly = e.3.clone();
        let mut here = key(e.2);
        used.insert(e.0.clone());
        let start = key(e.1);
        let mut ok = false;
        for _ in 0..edges.len() {
            if here == start {
                ok = true;
                break;
            }
            let nxt: Vec<usize> = at.get(&here).map_or(vec![], |v| v.iter().copied().filter(|&i| !used.contains(&edges[i].0)).collect());
            if nxt.len() != 1 {
                break;
            }
            let x = &edges[nxt[0]];
            used.insert(x.0.clone());
            ids.push(x.0.clone());
            let fwd = key(x.1) == here;
            if fwd {
                poly.extend(x.3.iter().copied());
            } else {
                poly.extend(x.3.iter().rev().copied());
            }
            here = if fwd { key(x.2) } else { key(x.1) };
        }
        if ok {
            out.push((ids, poly));
        }
    }
    out
}

/// Exterior boundaries of line networks with internal dividing lines. This is
/// an alternative profile, checked against the rebuilt solid by the search.
pub fn outer_line_loops(sk: &Sketch) -> Option<Vec<(Vec<String>, Poly)>> {
    type K = (i64, i64);
    if !sk.arcs.is_empty() || !sk.circles.is_empty() || !sk.splines.is_empty() || sk.lines.len() > 128 {
        return None;
    }
    let mut points: HashMap<K, (f64, f64)> = HashMap::new();
    let mut edges: HashMap<(K, K), String> = HashMap::new();
    let mut adjacent: HashMap<K, Vec<K>> = HashMap::new();
    let mut vertices = Vec::new();
    let mut directed = Vec::new();
    let mut segments = Vec::new();
    for (i, &(a, b)) in sk.lines.iter().enumerate() {
        if sk.construction.contains(&i) { continue; }
        let (&pa, &pb) = (sk.points.get(&a)?, sk.points.get(&b)?);
        let (u, v) = (key9(pa), key9(pb));
        if u == v || edges.contains_key(&(u, v)) { return None; }
        for (k, p) in [(u, pa), (v, pb)] {
            if !adjacent.contains_key(&k) { vertices.push(k); }
            points.insert(k, p);
            adjacent.entry(k).or_default();
        }
        let name = format!("l{}", i + 1);
        edges.insert((u, v), name.clone());
        edges.insert((v, u), name);
        adjacent.get_mut(&u)?.push(v);
        adjacent.get_mut(&v)?.push(u);
        directed.extend([(u, v), (v, u)]);
        segments.push((u, v));
    }
    if !adjacent.values().any(|ns| ns.len() > 2) || adjacent.values().any(|ns| ns.len() < 2) { return None; }
    let xy = |p: K| (p.0 as f64 * 1e-9, p.1 as f64 * 1e-9);
    let cross = |a: K, b: K, c: K| {
        let (a, b, c) = (xy(a), xy(b), xy(c));
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    for (i, &(a, b)) in segments.iter().enumerate() {
        for &(c, d) in &segments[i + 1..] {
            let shared = [a, b].into_iter().find(|p| *p == c || *p == d);
            if let Some(p) = shared {
                let q = if a == p { b } else { a };
                let r = if c == p { d } else { c };
                let (p0, q0, r0) = (xy(p), xy(q), xy(r));
                if cross(p, q, r).abs() < 1e-18 && (q0.0-p0.0)*(r0.0-p0.0)+(q0.1-p0.1)*(r0.1-p0.1) > 0.0 { return None; }
            } else {
                let (a0, b0, c0, d0) = (xy(a), xy(b), xy(c), xy(d));
                if a0.0.max(b0.0) >= c0.0.min(d0.0) && c0.0.max(d0.0) >= a0.0.min(b0.0)
                    && a0.1.max(b0.1) >= c0.1.min(d0.1) && c0.1.max(d0.1) >= a0.1.min(b0.1)
                    && cross(a,b,c)*cross(a,b,d) <= 0.0 && cross(c,d,a)*cross(c,d,b) <= 0.0 { return None; }
            }
        }
    }
    for (&p, ns) in &mut adjacent {
        ns.sort_by(|&a, &b| ((a.1-p.1) as f64).atan2((a.0-p.0) as f64).total_cmp(&((b.1-p.1) as f64).atan2((b.0-p.0) as f64)));
    }
    let mut visited = HashSet::new();
    let mut faces = Vec::new();
    for &(a, b) in &directed {
        if visited.contains(&(a, b)) { continue; }
        let (mut u, mut v) = (a, b);
        let mut ring = Vec::new();
        let mut area = 0.0;
        while visited.insert((u, v)) {
            ring.push((u, v));
            let (p, q) = (xy(u), xy(v));
            area += p.0*q.1 - q.0*p.1;
            let ns = adjacent.get(&v)?;
            let pos = ns.iter().position(|&x| x == u)?;
            (u, v) = (v, ns[(pos + ns.len() - 1) % ns.len()]);
        }
        if (u, v) != (a, b) { return None; }
        faces.push((ring, area / 2.0));
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for p in vertices {
        if seen.contains(&p) { continue; }
        let mut component = HashSet::new();
        let mut todo = vec![p];
        while let Some(q) = todo.pop() {
            if component.insert(q) { todo.extend(adjacent.get(&q)?.iter().copied()); }
        }
        seen.extend(component.iter().copied());
        let (ring, area) = faces.iter().filter(|(r, _)| component.contains(&r[0].0))
            .reduce(|a, b| if b.1.abs() > a.1.abs() { b } else { a })?;
        if area.abs() < 1e-18 || ring.iter().map(|(a, _)| *a).collect::<HashSet<_>>().len() != ring.len() { return None; }
        let ids: Option<Vec<_>> = ring.iter().map(|e| edges.get(e).cloned()).collect();
        let poly: Option<Vec<_>> = ring.iter().map(|(a, _)| points.get(a).copied()).collect();
        result.push((ids?, poly?));
    }
    Some(result)
}

pub fn inside(pt: (f64, f64), poly: &[(f64, f64)]) -> bool {
    let (x, y) = pt;
    let mut c = false;
    let n = poly.len();
    for i in 0..n {
        let ((x1, y1), (x2, y2)) = (poly[i], poly[(i + 1) % n]);
        let dy = if y2 - y1 != 0.0 { y2 - y1 } else { 1e-30 };
        if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / dy + x1 {
            c = !c;
        }
    }
    c
}

/// Lines a revolve can turn about, with origin-aligned lines considered first.
pub fn revolve_axes(sk: &Sketch) -> Vec<String> {
    let in_loops: HashSet<String> = loops(sk).into_iter().flat_map(|(ids, _)| ids).collect();
    let mut free: Vec<usize> = (0..sk.lines.len()).filter(|n| !in_loops.contains(&format!("l{}", n + 1))).collect();
    let origin_axis = |n: usize| {
        let (a, b) = sk.lines[n];
        let (Some(&(ax, ay)), Some(&(bx, by))) = (sk.points.get(&a), sk.points.get(&b)) else { return false };
        let length = (bx - ax).hypot(by - ay);
        length > 1e-12 && ax.hypot(ay).min(bx.hypot(by)) <= 1e-9
            && (bx - ax).abs().min((by - ay).abs()) <= length * 1e-4
    };
    free.sort_by_key(|n| (!origin_axis(*n), !sk.construction.contains(n))); // stable
    free.into_iter().map(|n| format!("l{}", n + 1)).collect()
}

/// What a revolve may turn about, most likely first.
pub fn revolve_axis_options(sk: &Sketch) -> Vec<Value> {
    let free = revolve_axes(sk);
    let in_loops: BTreeSet<String> = loops(sk).into_iter().flat_map(|(ids, _)| ids).filter(|c| c.starts_with('l')).collect();
    let mut out: Vec<Value> = free.iter().map(|c| json!({"type": "sketch_line", "curve": c})).collect();
    out.push(json!({"type": "sketch_axis", "axis": "x"}));
    out.push(json!({"type": "sketch_axis", "axis": "y"}));
    out.extend(in_loops.iter().map(|c| json!({"type": "sketch_line", "curve": c})));
    out
}

/// A construction line on a sketch axis can close an otherwise open revolved profile.
/// Only offer a unique connected path on one side of the axis. The caller verifies the solid.
pub fn revolve_closures(sk: &Sketch) -> Vec<(usize, &'static str, Vec<String>)> {
    if !profile_loops(sk).is_empty() { return vec![]; }
    axis_paths(sk, false)
}

/// A profile drawn on both sides of a line on a sketch axis, with that line's ends part way along
/// other lines: those lines split there, and the outline on one side (either turns into the same
/// solid). Returns the axis line, the sketch axis, the splits and the half's curves.
pub fn revolve_halves(sk: &Sketch) -> Vec<(usize, &'static str, crate::line_regions::Splits, Vec<String>)> {
    let mut out = Vec::new();
    for line in 0..sk.lines.len() {
        let (a, b) = sk.lines[line];
        let (Some(&pa), Some(&pb)) = (sk.points.get(&a), sk.points.get(&b)) else { continue };
        let Some(coord) = [1usize, 0].into_iter().find(|&c| {
            let v = |p: (f64, f64)| if c == 0 { p.0 } else { p.1 };
            v(pa).abs() <= 1e-9 && v(pb).abs() <= 1e-9
        }) else { continue };
        let mut splits = Vec::new();
        for (i, &(p, q)) in sk.lines.iter().enumerate().filter(|(i, _)| *i != line && !sk.construction.contains(i)) {
            let (Some(&u), Some(&v)) = (sk.points.get(&p), sk.points.get(&q)) else { continue };
            let d = (v.0 - u.0, v.1 - u.1);
            let len2 = d.0 * d.0 + d.1 * d.1;
            if len2 <= 1e-18 { continue; }
            let mut on: Vec<_> = [(a, pa), (b, pb)].into_iter().filter_map(|(id, at)| {
                let w = (at.0 - u.0, at.1 - u.1);
                let t = (w.0 * d.0 + w.1 * d.1) / len2;
                ((w.0 * d.1 - w.1 * d.0).abs() <= 1e-9 * len2.sqrt() && t > 1e-6 && t < 1.0 - 1e-6).then_some((t, id))
            }).collect();
            if on.is_empty() { continue; }
            on.sort_by(|x, y| x.0.total_cmp(&y.0));
            let mut pts = vec![p];
            pts.extend(on.into_iter().map(|x| x.1));
            pts.push(q);
            splits.push((i, pts));
        }
        if splits.is_empty() { continue; }
        let mut cut = sk.clone();
        cut.construction.insert(line);
        for (i, pts) in &splits {
            cut.construction.insert(*i);
            for pair in pts.windows(2) { cut.lines.push((pair[0], pair[1])); }
        }
        let axis = if coord == 1 { "x" } else { "y" };
        if let Some((_, _, curves)) = axis_paths(&cut, true).into_iter().find(|x| x.0 == line && x.1 == axis) {
            out.push((line, axis, splits, curves));
        }
    }
    out
}

/// The paths that close along a construction line on a sketch axis: a unique one, or with
/// `either`, the first of one on each side.
fn axis_paths(sk: &Sketch, either: bool) -> Vec<(usize, &'static str, Vec<String>)> {
    if sk.lines.len() + sk.arcs.len() > 128 { return vec![]; }
    type K = (i64, i64);
    #[derive(Clone)]
    struct Edge { id: String, a: K, b: K, side: i8 }
    fn paths(at: K, end: K, side: i8, edges: &[Edge], visited: &mut HashSet<K>,
             path: &mut Vec<String>, found: &mut Vec<Vec<String>>, budget: &mut usize) {
        if found.len() >= 2 || *budget == 0 || path.len() > 64 { return; }
        *budget -= 1;
        if at == end {
            if path.len() >= 2 { found.push(path.clone()); }
            return;
        }
        for e in edges.iter().filter(|e| e.side == side && (e.a == at || e.b == at)) {
            let next = if e.a == at { e.b } else { e.a };
            if !visited.insert(next) { continue; }
            path.push(e.id.clone());
            paths(next, end, side, edges, visited, path, found, budget);
            path.pop();
            visited.remove(&next);
        }
    }
    let mut out = Vec::new();
    for &line in &sk.construction {
        let Some(&(a, b)) = sk.lines.get(line) else { continue };
        let (Some(&a), Some(&b)) = (sk.points.get(&a), sk.points.get(&b)) else { continue };
        let (ka, kb) = (key9(a), key9(b));
        if ka == kb { continue; }
        for (axis, coord) in [("x", 1usize), ("y", 0usize)] {
            let component = |p: (f64, f64)| if coord == 0 { p.0 } else { p.1 };
            if component(a).abs() > 1e-9 || component(b).abs() > 1e-9 { continue; }
            let mut edges = Vec::new();
            let mut add_edge = |id: String, p: (f64, f64), q: (f64, f64), samples: Vec<(f64, f64)>| {
                let side = if samples.iter().all(|&p| component(p) >= -1e-9) && samples.iter().any(|&p| component(p) > 1e-9) { 1 }
                    else if samples.iter().all(|&p| component(p) <= 1e-9) && samples.iter().any(|&p| component(p) < -1e-9) { -1 } else { 0 };
                if side != 0 && key9(p) != key9(q) { edges.push(Edge { id, a: key9(p), b: key9(q), side }); }
            };
            for (i, &(p, q)) in sk.lines.iter().enumerate().filter(|(i, _)| !sk.construction.contains(i)) {
                if let (Some(&p), Some(&q)) = (sk.points.get(&p), sk.points.get(&q)) { add_edge(format!("l{}", i + 1), p, q, vec![p, q]); }
            }
            for (i, &(p, q, _)) in sk.arcs.iter().enumerate().filter(|(i, _)| !construction_arc(sk, *i)) {
                if let (Some(&p0), Some(&q0)) = (sk.points.get(&p), sk.points.get(&q)) {
                    add_edge(format!("a{}", i + 1), p0, q0, arc_poly(sk, i));
                }
            }
            let mut found = Vec::new();
            let mut budget = 512;
            for side in [-1, 1] {
                let mut visited = HashSet::from([ka]);
                paths(ka, kb, side, &edges, &mut visited, &mut Vec::new(), &mut found, &mut budget);
            }
            if budget > 0 && (found.len() == 1 || (either && found.len() == 2)) {
                let mut path = found.swap_remove(0);
                path.push(format!("l{}", line + 1));
                out.push((line, axis, path));
            }
        }
    }
    out.sort_by_key(|x| x.0);
    out
}

/// The loops to extrude: those nested inside an even number of others.
pub fn profile_loops(sk: &Sketch) -> Vec<Vec<String>> {
    profile_loops_skip(sk, &[])
}

/// Construction flags can disagree with the endpoint handles. Offer only isolated,
/// unbranched straight cycles with at least half of their sides already drawn.
/// The rebuild search still has to verify the resulting solid against the reference.
pub fn recoverable_profile_lines(sk: &Sketch) -> Vec<usize> {
    if !sk.arcs.is_empty() || !sk.circles.is_empty() || !sk.ellipses.is_empty()
        || !sk.conics.is_empty() || !sk.splines.is_empty() || sk.lines.len() > 128 {
        return vec![];
    }
    type K = (i64, i64);
    let mut occupied: HashSet<K> = HashSet::new();
    for (ids, _) in loops(sk) {
        for id in ids {
            if let Some(n) = id.strip_prefix('l').and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1)) {
                if let Some(&(a, b)) = sk.lines.get(n) {
                    if let (Some(a), Some(b)) = (sk.points.get(&a), sk.points.get(&b)) {
                        occupied.extend([key9(*a), key9(*b)]);
                    }
                }
            }
        }
    }
    if occupied.is_empty() {
        let on = continued_chain(sk);
        if !on.is_empty() {
            return on;
        }
    }
    let mut edges: Vec<(usize, K, K)> = Vec::new();
    let mut seen = HashSet::new();
    for (i, &(a, b)) in sk.lines.iter().enumerate() {
        let (Some(&a), Some(&b)) = (sk.points.get(&a), sk.points.get(&b)) else { return vec![] };
        if ![a.0, a.1, b.0, b.1].iter().all(|x| x.is_finite()) { return vec![]; }
        let (a, b) = (key9(a), key9(b));
        if a == b || occupied.contains(&a) || occupied.contains(&b) { continue; }
        if !seen.insert(if a < b { (a, b) } else { (b, a) }) { return vec![]; }
        edges.push((i, a, b));
    }
    // Remove dangling lines, including construction diagonals that end outside a cycle.
    loop {
        let mut degree: HashMap<K, usize> = HashMap::new();
        for &(_, a, b) in &edges { *degree.entry(a).or_default() += 1; *degree.entry(b).or_default() += 1; }
        let before = edges.len();
        edges.retain(|(_, a, b)| degree[a] >= 2 && degree[b] >= 2);
        if edges.len() == before { break; }
    }
    let mut remaining: HashSet<usize> = edges.iter().map(|e| e.0).collect();
    let mut promoted = Vec::new();
    while let Some(&start) = remaining.iter().min() {
        let mut vertices: HashSet<K> = HashSet::new();
        let mut component = Vec::new();
        let first = edges.iter().find(|e| e.0 == start).unwrap();
        vertices.extend([first.1, first.2]);
        loop {
            let before = component.len();
            for &(i, a, b) in &edges {
                if remaining.contains(&i) && (vertices.contains(&a) || vertices.contains(&b)) {
                    remaining.remove(&i);
                    vertices.extend([a, b]);
                    component.push((i, a, b));
                }
            }
            if component.len() == before { break; }
        }
        let mut degree: HashMap<K, usize> = HashMap::new();
        for &(_, a, b) in &component { *degree.entry(a).or_default() += 1; *degree.entry(b).or_default() += 1; }
        let drawn = component.iter().filter(|(i, _, _)| !sk.construction.contains(i)).count();
        if component.len() >= 3 && degree.values().all(|&n| n == 2) && drawn >= 2 && drawn * 2 >= component.len() {
            promoted.extend(component.iter().filter(|(i, _, _)| sk.construction.contains(i)).map(|e| e.0));
        }
    }
    promoted.sort_unstable();
    promoted
}

/// Where a sketch draws one open chain and a single construction line runs on from an end of it to
/// a point of no other drawn line: that line may be the chain's last side, its flag misleading.
fn continued_chain(sk: &Sketch) -> Vec<usize> {
    let mut ends = Vec::new();
    for &(a, b) in &sk.lines {
        let (Some(&a), Some(&b)) = (sk.points.get(&a), sk.points.get(&b)) else { return vec![] };
        ends.push((key9(a), key9(b)));
    }
    let drawn: Vec<usize> = (0..ends.len()).filter(|i| !sk.construction.contains(i)).collect();
    let mut degree: HashMap<(i64, i64), usize> = HashMap::new();
    for &i in &drawn {
        *degree.entry(ends[i].0).or_default() += 1;
        *degree.entry(ends[i].1).or_default() += 1;
    }
    let open: Vec<(i64, i64)> = degree.iter().filter(|(_, &n)| n == 1).map(|(k, _)| *k).collect();
    let Some(&first) = drawn.first() else { return vec![] };
    let mut reached = HashSet::from([ends[first].0, ends[first].1]);
    for _ in &drawn {
        for &i in &drawn {
            if reached.contains(&ends[i].0) || reached.contains(&ends[i].1) {
                reached.extend([ends[i].0, ends[i].1]);
            }
        }
    }
    if open.len() != 2 || degree.values().any(|&n| n > 2) || reached.len() != degree.len() {
        return vec![];
    }
    let mut found = Vec::new();
    for end in open {
        let on: Vec<usize> = sk.construction.iter().copied().filter(|&i| {
            ends.get(i).is_some_and(|&(a, b)| (a == end && !degree.contains_key(&b)) || (b == end && !degree.contains_key(&a)))
        }).collect();
        if let [one] = on[..] {
            found.push(one);
        }
    }
    found.sort_unstable();
    found
}

#[cfg(test)]
mod profile_line_tests {
    use super::*;

    #[test]
    fn revolve_considers_origin_aligned_lines_before_diagonals() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(3.,0.0001)),(3,(1.,2.)),(4,(4.,5.))]);
        sk.lines = vec![(3,4),(1,2)];
        sk.construction.insert(0);
        assert_eq!(revolve_axes(&sk), vec!["l2", "l1"]);
        sk.points.insert(2, (3., 1.));
        assert_eq!(revolve_axes(&sk), vec!["l1", "l2"]);
    }

    #[test]
    fn isolated_cycles_can_recover_conflicting_side_flags() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(4.,0.)),(3,(4.,4.)),(4,(0.,4.)),
                          (5,(6.,0.)),(6,(8.,0.)),(7,(8.,2.)),(8,(6.,2.))]);
        sk.lines = vec![(1,2),(2,3),(3,4),(4,1),(5,6),(6,7),(7,8),(8,5)];
        sk.construction.extend([5,7]);
        assert_eq!(recoverable_profile_lines(&sk), vec![5,7]);
        sk.construction.insert(6);
        assert!(recoverable_profile_lines(&sk).is_empty());
        sk.lines.push((5,7));
        assert!(recoverable_profile_lines(&sk).is_empty());
    }

    #[test]
    fn a_construction_line_running_on_from_an_open_chain_may_be_its_last_side() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(4.,0.)),(3,(16.,13.)),(4,(53.,16.)),(5,(48.,13.))]);
        sk.lines = vec![(1,2),(2,3),(3,4)];
        sk.construction.insert(2);
        assert_eq!(recoverable_profile_lines(&sk), vec![2]);
        // two construction lines at that end: which one is the side isn't known
        sk.lines.push((3,5));
        sk.construction.insert(3);
        assert!(recoverable_profile_lines(&sk).is_empty());
    }

    #[test]
    fn a_profile_on_both_sides_of_a_line_on_the_axis_gives_one_half() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(0.,4.)),(3,(1.,-2.)),(4,(1.,2.)),(5,(0.,2.)),(6,(0.,-2.))]);
        sk.points.insert(1, (1., 0.));
        sk.points.insert(2, (3., 0.));
        // a square astride the x axis, and a line along the axis from one side to the other
        sk.points.extend([(7,(1.,2.)),(8,(3.,2.)),(9,(3.,-2.)),(10,(1.,-2.))]);
        sk.lines = vec![(7,8),(8,9),(9,10),(10,7),(1,2)];
        let got = revolve_halves(&sk);
        assert_eq!(got.len(), 1);
        let (line, axis, splits, curves) = &got[0];
        assert_eq!((*line, *axis, curves.len()), (4, "x", 4));
        assert_eq!(splits, &vec![(1, vec![8, 2, 9]), (3, vec![10, 1, 7])]);
        sk.lines.pop();
        assert!(revolve_halves(&sk).is_empty());
    }
    #[test]
    fn revolve_closes_only_a_unique_path_on_one_side_of_the_axis() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1,(0.,0.)),(2,(0.,3.)),(3,(2.,0.)),(4,(2.,3.)),(5,(1.,1.))]);
        sk.lines = vec![(1,2),(1,3),(3,4),(4,2)];
        sk.construction.insert(0);
        assert_eq!(revolve_closures(&sk), vec![(0,"y",vec!["l2".into(),"l3".into(),"l4".into(),"l1".into()])]);
        sk.lines.extend([(1,5),(5,2)]);
        assert!(revolve_closures(&sk).is_empty());
    }
}

/// Write recorded sweep path curves, including a sole full circle.
/// The plane square to a sweep's path where it starts (an end no other curve shares, else the
/// first curve's start): origin (mm) and axes.
fn path_start_frame(sk: &Sketch) -> Option<([f64; 3], [f64; 3], [f64; 3])> {
    // (each curve's two ends, with the direction it leaves that end in, in the sketch plane)
    let mut ends: Vec<((f64, f64), (f64, f64))> = Vec::new();
    for id in sweep_path_curves(sk) {
        let n = id.get(1..)?.parse::<usize>().ok()?.checked_sub(1)?;
        if id.starts_with('l') {
            let (a, c) = *sk.lines.get(n)?;
            let (p, q) = (*sk.points.get(&a)?, *sk.points.get(&c)?);
            ends.push((p, (q.0 - p.0, q.1 - p.1)));
            ends.push((q, (p.0 - q.0, p.1 - q.1)));
        } else if id.starts_with('a') {
            let (a, c, ctr) = *sk.arcs.get(n)?;
            let o = *sk.points.get(&ctr)?;
            for k in [a, c] {
                let p = *sk.points.get(&k)?;
                ends.push((p, (o.1 - p.1, p.0 - o.0)));
            }
        }
    }
    let shared = |p: (f64, f64)| ends.iter().filter(|e| (e.0 .0 - p.0).hypot(e.0 .1 - p.1) < 1e-7).count() > 1;
    let &(p, d) = ends.iter().find(|e| !shared(e.0)).or_else(|| ends.first())?;
    let ([x, y, normal], o) = sk.plane()?;
    let len = d.0.hypot(d.1);
    if len < 1e-12 {
        return None;
    }
    let along = [0, 1, 2].map(|k| (d.0 * x[k] + d.1 * y[k]) / len);
    let across = [along[1] * normal[2] - along[2] * normal[1], along[2] * normal[0] - along[0] * normal[2], along[0] * normal[1] - along[1] * normal[0]];
    let origin = [0, 1, 2].map(|k| round(1000.0 * (o[k] + p.0 * x[k] + p.1 * y[k]), 9));
    Some((origin, across, normal))
}

/// Whether a loft through three or more sections has guide curves that each run straight from
/// one section to the next: its walls are then ruled, one piece between each two sections.
pub(crate) fn ruled_loft(f: &Feature, sk_of: &HashMap<String, Sketch>) -> bool {
    f.sections.len() > 2 && !f.guides.is_empty() && f.guides.iter().all(|s| {
        sk_of.get(s).is_some_and(|sk| {
            let chains = guide_curves(sk);
            !sk.spatial_lines.is_empty() && !chains.is_empty() && chains.iter().all(|c| c.len() == f.sections.len() - 1)
        })
    })
}

/// The guide curves drawn in a sketch, each one's curves in order: a 3D sketch's lines end to
/// end (several guides are usually drawn in one), a 2D sketch's curves as one guide.
fn guide_curves(sk: &Sketch) -> Vec<Vec<String>> {
    if sk.spatial_lines.is_empty() {
        let curves = sweep_path_curves(sk);
        return if curves.is_empty() { vec![] } else { vec![curves] };
    }
    let same = |a: &[f64; 3], b: &[f64; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-7);
    let lines = &sk.spatial_lines;
    let ends_at = |p: &[f64; 3]| lines.iter().filter(|l| same(&l.1, p) || same(&l.2, p)).count();
    let mut left: Vec<usize> = (0..lines.len()).collect();
    let mut out = Vec::new();
    // each chain from a free end (a closed one, which is no guide, is left out)
    while let Some(at) = left.iter().position(|&i| ends_at(&lines[i].1) == 1 || ends_at(&lines[i].2) == 1) {
        let mut i = left.remove(at);
        let mut end = if ends_at(&lines[i].1) == 1 { lines[i].2 } else { lines[i].1 };
        let mut chain = vec![format!("w{}", lines[i].0 as u32 + 1)];
        while let Some(n) = left.iter().position(|&j| same(&lines[j].1, &end) || same(&lines[j].2, &end)) {
            i = left.remove(n);
            end = if same(&lines[i].1, &end) { lines[i].2 } else { lines[i].1 };
            chain.push(format!("w{}", lines[i].0 as u32 + 1));
        }
        out.push(chain);
    }
    out
}

fn sweep_path_curves(sk: &Sketch) -> Vec<String> {
    // (the sketch's own chain is the path where it reads: a sketch can hold other curves besides)
    if !sk.chain_curves.is_empty() {
        return sk.chain_curves.clone();
    }
    let mut curves: Vec<String> = (0..sk.lines.len()).filter(|n| !sk.construction.contains(n)).map(|n| format!("l{}", n + 1)).collect();
    curves.extend((0..sk.arcs.len()).filter(|n| !construction_arc(sk, *n)).map(|n| format!("a{}", n + 1)));
    curves.extend((0..sk.splines.len()).filter(|n| !sk.construction_splines.contains(n)).map(|n| format!("s{}", n + 1)));
    curves.extend(sk.spatial_lines.iter().map(|(id, _, _)| format!("w{}", *id as u32 + 1)));
    let circles: Vec<_> = sk.circles.iter().enumerate().filter(|(n, _)| !sk.construction_circles.contains(n)).collect();
    if curves.is_empty() && circles.len() == 1 {
        let (n, &(centre, radius)) = circles[0];
        if sk.points.contains_key(&centre) && radius.is_finite() && radius > 0.0 {
            curves.push(format!("c{}", n + 1));
        }
    }
    curves
}

/// Disconnected curve components from a 2D path sketch, each in connected order. Branches and
/// incomplete components are omitted because SolidCraft accepts one unambiguous chain per path.
pub fn connected_curve_chains(sk: &Sketch) -> Vec<Vec<String>> {
    #[derive(Clone)]
    struct Curve { id: String, ends: [u32; 2] }
    let mut curves = Vec::new();
    for (i, &(a, b)) in sk.lines.iter().enumerate() {
        if !sk.construction.contains(&i) { curves.push(Curve { id: format!("l{}", i + 1), ends: [a, b] }); }
    }
    for (i, &(a, b, _)) in sk.arcs.iter().enumerate() {
        if !sk.construction_arcs.contains(&i) && !sk.arc_construction.contains(&i) { curves.push(Curve { id: format!("a{}", i + 1), ends: [a, b] }); }
    }
    for (i, points) in sk.splines.iter().enumerate() {
        if !sk.construction_splines.contains(&i) && points.len() >= 2 { curves.push(Curve { id: format!("s{}", i + 1), ends: [points[0], *points.last().unwrap()] }); }
    }
    if curves.is_empty() { return Vec::new(); }

    // SolidWorks may store coincident endpoints as different point records. Cluster them at a
    // tenth of a micron so both those and shared handles form the same graph vertex.
    let mut nodes: Vec<(u32, (f64, f64))> = Vec::new();
    let mut ends = Vec::with_capacity(curves.len());
    let mut valid_curves = Vec::new();
    for curve in curves {
        let Some(a) = sk.points.get(&curve.ends[0]).copied() else { continue };
        let Some(b) = sk.points.get(&curve.ends[1]).copied() else { continue };
        if ![a.0, a.1, b.0, b.1].iter().all(|v| v.is_finite()) { continue; }
        let node = |p: (f64, f64), nodes: &mut Vec<(u32, (f64, f64))>, point: u32| {
            if let Some(i) = nodes.iter().position(|(_, q)| (q.0 - p.0).hypot(q.1 - p.1) <= 1e-7) {
                nodes[i].0 = nodes[i].0.min(point);
                i
            } else {
                nodes.push((point, p));
                nodes.len() - 1
            }
        };
        ends.push([node(a, &mut nodes, curve.ends[0]), node(b, &mut nodes, curve.ends[1])]);
        valid_curves.push(curve);
    }
    if ends.is_empty() { return Vec::new(); }
    let curves = valid_curves;
    let mut adjacency = vec![Vec::<usize>::new(); nodes.len()];
    for (i, edge) in ends.iter().enumerate() { adjacency[edge[0]].push(i); adjacency[edge[1]].push(i); }

    let mut components = Vec::new();
    let mut seen = vec![false; curves.len()];
    for seed in 0..curves.len() {
        if seen[seed] { continue; }
        let mut stack = vec![seed];
        let mut edge_ids = Vec::new();
        while let Some(e) = stack.pop() {
            if seen[e] { continue; }
            seen[e] = true;
            edge_ids.push(e);
            for n in ends[e] { for &next in &adjacency[n] { if !seen[next] { stack.push(next); } } }
        }
        let in_component = |e: usize| edge_ids.contains(&e);
        let component_nodes: Vec<usize> = edge_ids.iter().flat_map(|&e| ends[e]).collect();
        if component_nodes.iter().any(|&n| adjacency[n].iter().filter(|&&e| in_component(e)).count() > 2) { continue; }
        let open: Vec<usize> = component_nodes.iter().copied().filter(|&n| adjacency[n].iter().filter(|&&e| in_component(e)).count() == 1).collect();
        if !open.is_empty() && open.len() != 2 { continue; }
        let start = if open.len() == 2 {
            *open.iter().min_by_key(|&&n| nodes[n].0).unwrap()
        } else {
            ends[*edge_ids.iter().min().unwrap()][0]
        };
        let mut ordered = Vec::new();
        let mut used = Vec::new();
        let mut at = start;
        while ordered.len() < edge_ids.len() {
            let Some(edge) = adjacency[at].iter().copied().filter(|e| in_component(*e) && !used.contains(e)).min() else { break };
            used.push(edge);
            ordered.push(curves[edge].id.clone());
            at = if ends[edge][0] == at { ends[edge][1] } else { ends[edge][0] };
        }
        if ordered.len() == edge_ids.len() { components.push((nodes[start].0, ordered)); }
    }
    components.sort_by_key(|(point, _)| *point);
    components.into_iter().map(|(_, curves)| curves).collect()
}

/// A sweep cut of one round profile along a path that lies in the profile's own plane, which
/// SolidCraft's sweep refuses ("the profile lies along the path"). The fix: sweep a synthetic
/// profile on a plane SQUARE to the path at its start instead — the native sweep then computes
/// the mitre exactly. Returns (origin mm, x_dir, y_dir, [cx, cy] mm, radius mm, ordered path
/// curve ids) for that perpendicular profile and the full path, or None when it isn't this case.
/// Both planes come from the sketches' chosen planes, so they follow the rebuild's plane choices.
/// Python `_sweep_perp_profile`.
#[allow(clippy::type_complexity)]
fn sweep_perp_profile(prof: &Sketch, path: &Sketch) -> Option<([f64; 3], [f64; 3], [f64; 3], [f64; 2], f64, Vec<String>)> {
    if prof.circles.len() != 1 || (0..prof.lines.len()).any(|n| !prof.construction.contains(&n)) || !prof.arcs.is_empty() || !prof.splines.is_empty() {
        return None;
    }
    let ([px, py, pn], pt) = prof.plane()?;
    let ([qx, qy, _qn], qt) = path.plane()?;
    if !path.arcs.is_empty() || !path.splines.is_empty() {
        return None;
    }
    let lines: Vec<(usize, (f64, f64), (f64, f64))> =
        (0..path.lines.len()).filter(|n| !path.construction.contains(n)).map(|n| (n, path.points[&path.lines[n].0], path.points[&path.lines[n].1])).collect();
    if lines.is_empty() {
        return None;
    }
    let dot = |a: [f64; 3], c: [f64; 3]| a[0] * c[0] + a[1] * c[1] + a[2] * c[2];
    let sub = |a: [f64; 3], c: [f64; 3]| [a[0] - c[0], a[1] - c[1], a[2] - c[2]];
    let cross = |a: [f64; 3], c: [f64; 3]| [a[1] * c[2] - a[2] * c[1], a[2] * c[0] - a[0] * c[2], a[0] * c[1] - a[1] * c[0]];
    let d3 = |a: [f64; 3], c: [f64; 3]| dot(sub(a, c), sub(a, c)).sqrt();
    let pworld = |p: (f64, f64)| [0, 1, 2].map(|k| qt[k] + p.0 * qx[k] + p.1 * qy[k]);
    let segs3d: Vec<(usize, [f64; 3], [f64; 3])> = lines.iter().map(|&(n, a, b)| (n, pworld(a), pworld(b))).collect();
    for (_, a, b) in &segs3d {
        let d = sub(*b, *a);
        let l = dot(d, d).sqrt();
        if l < 1e-12 || dot(d, pn).abs() > 1e-6 * l {
            return None;
        }
    }
    let mut chain = vec![segs3d[0]];
    let mut rest: Vec<(usize, [f64; 3], [f64; 3])> = segs3d[1..].to_vec();
    while !rest.is_empty() {
        let end = chain.last().unwrap().2;
        let pos = rest.iter().position(|s| d3(s.1, end) < 1e-9 || d3(s.2, end) < 1e-9)?;
        let mut nxt = rest.remove(pos);
        if d3(nxt.2, end) < 1e-9 {
            nxt = (nxt.0, nxt.2, nxt.1);
        }
        chain.push(nxt);
    }
    let (ctr, radius) = prof.circles[0];
    let c3d = [0, 1, 2].map(|k| pt[k] + prof.points[&ctr].0 * px[k] + prof.points[&ctr].1 * py[k]);
    if d3(chain.last().unwrap().2, c3d) < d3(chain[0].1, c3d) {
        chain = chain.into_iter().rev().map(|(n, a, b)| (n, b, a)).collect();
    }
    let start = chain[0].1;
    let d = sub(chain[0].2, start);
    let l = dot(d, d).sqrt();
    let dirv = [d[0] / l, d[1] / l, d[2] / l];
    let refv = if dirv[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let xd = cross(dirv, refv);
    let xn = dot(xd, xd).sqrt();
    let x_dir = [xd[0] / xn, xd[1] / xn, xd[2] / xn];
    let y_dir = cross(dirv, x_dir);
    let off = sub(c3d, start);
    let cx = dot(off, x_dir) * 1000.0;
    let cy = dot(off, y_dir) * 1000.0;
    let path_ids: Vec<String> = chain.iter().map(|(n, _a, _b)| format!("l{}", n + 1)).collect();
    Some((start.map(|c| c * 1000.0), x_dir.map(|c| round(c, 12)), y_dir.map(|c| round(c, 12)), [round(cx, 9), round(cy, 9)], round(radius * 1000.0, 9), path_ids))
}

/// `profile_loops` with the loops using a curve in `skip` left out before the nesting is worked out.
pub fn profile_loops_skip(sk: &Sketch, skip: &[String]) -> Vec<Vec<String>> {
    profile_loops_from(loops(sk), skip)
}

pub fn profile_loops_outer_skip(sk: &Sketch, skip: &[String]) -> Vec<Vec<String>> {
    profile_loops_from(outer_line_loops(sk).unwrap_or_else(|| loops(sk)), skip)
}

fn profile_loops_from(lps: Vec<(Vec<String>, Poly)>, skip: &[String]) -> Vec<Vec<String>> {
    let lps: Vec<(Vec<String>, Poly)> = lps.into_iter().filter(|(ids, _)| !ids.iter().any(|c| skip.contains(c))).collect();
    let mut out = Vec::new();
    for (i, (ids, poly)) in lps.iter().enumerate() {
        let mut probe = poly[0];
        let n = poly.len();
        'edges: for j in 0..n {
            let ((x1, y1), (x2, y2)) = (poly[j], poly[(j + 1) % n]);
            let l = (x2 - x1).hypot(y2 - y1);
            if l < 1e-9 {
                continue;
            }
            let (mx, my, nx, ny) = ((x1 + x2) / 2.0, (y1 + y2) / 2.0, -(y2 - y1) / l, (x2 - x1) / l);
            for sgn in [1.0, -1.0] {
                let q = (mx + sgn * nx * 1e-6, my + sgn * ny * 1e-6);
                if inside(q, poly) {
                    probe = q;
                    break 'edges;
                }
            }
        }
        let depth = lps.iter().enumerate().filter(|(j, (_, p2))| *j != i && inside(probe, p2)).count();
        if depth % 2 == 0 {
            out.push(ids.clone());
        }
    }
    out
}

/// An extrude: `to` up to a face (a point on it), else through all or the feature's depth.
pub fn extrude_feature(f: &Feature, fid: i64, sketch_id: i64, direction: &str, operation: &str, lps: &[Vec<String>], to: Option<&Value>) -> Value {
    let direction = if f.mid_plane { "symmetric" } else { direction };
    let prof = if lps.is_empty() { json!({"type": "all"}) } else { json!({"type": "curves", "loops": lps}) };
    let mut extent = if let Some(to) = to {
        let distance = if f.end_type == Some(5) { f.depth_mm.map(|d| repr(round(d, 9))).unwrap_or_else(|| "0".into()) } else { "0".into() };
        json!({"convention": "total_distance", "direction": direction, "distance": distance, "to": to})
    } else if f.through_all {
        json!({"convention": "total_distance", "direction": direction, "distance": "0", "through_all": true})
    } else {
        json!({"convention": "total_distance", "direction": direction, "distance": repr(round(f.depth_mm.unwrap_or(0.0), 9))})
    };
    if to.is_none() && !f.through_all && matches!(direction, "positive" | "negative") {
        if let Some(depth2) = both_ways_depth2(f) {
            extent["distance2"] = json!(repr(round(depth2, 9)));
        }
    }
    let mut g = json!({"id": fid, "name": f.name, "type": "extrude", "sketch": sketch_id, "suppressed": false,
                       "operation": operation, "profiles": prof, "extent": extent});
    if operation == "new_body" {
        g["body_names"] = json!([f.name]);
    }
    g
}

#[allow(clippy::too_many_arguments)]
fn pending(
    name: &str,
    feats: &mut [Feature],
    planes: &HashMap<String, usize>,
    choices: &Choices,
    constraints: bool,
    selected: &HashMap<String, Vec<Vec<String>>>,
    face_of: &HashMap<String, ([f64; 3], [f64; 3])>,
    mut out: Vec<Value>,
    mut nid: i64,
    f: &str,
) -> Value {
    // the sketches after the pending feature too: a sketch makes no solid, so the design still
    // evaluates the same, and the sketches' dimensions are delivered rather than counted missing
    let have: std::collections::HashSet<String> = out.iter().filter_map(|g| g["name"].as_str().map(String::from)).collect();
    for fi in 0..feats.len() {
        if feats[fi].kind != "sketch" || feats[fi].sketch.is_none() || have.contains(&feats[fi].name) {
            continue;
        }
        let choice = planes.get(&feats[fi].name).copied().unwrap_or(0);
        let flips: Vec<usize> = choices.get(&format!("arcs:{}", feats[fi].name)).and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(|x| x.as_u64().map(|v| v as usize)).collect());
        let fm = &mut feats[fi];
        let skm = fm.sketch.as_mut().unwrap();
        skm.choice = choice;
        let mut sk = with_centres(skm, &flips);
        if let Some(loops) = selected.get(&fm.name) {
            sk = select_sketch_loops(&sk, loops);
        }
        if sk.planes.is_empty() {
            continue;
        }
        let body = out.iter().find_map(|g| g.get("body_names").and_then(|b| b.get(0)).and_then(Value::as_str).map(String::from));
        match (face_of.get(&fm.name), body) {
            (Some((p, n)), Some(body)) => {
                let g = face_sketch(&fm.name, nid, *p, *n, &body);
                sketch_feature(&mut sk, nid, constraints); // (its params as for any sketch)
                out.push(g);
            }
            _ => out.push(sketch_feature(&mut sk, nid, constraints)),
        }
        skm.params = sk.params.clone();
        skm.relations_written = skm.relations_written.max(sk.relations_written);
        skm.relations_skipped = sk.relations_skipped;
        nid += 1;
    }
    let mut d = design_tail(name, feats, out, nid);
    d["pending"] = json!(f);
    d
}


/// A single-body SolidCraft design from fully decoded features. `choices` gives each extrude's
/// [direction, operation] by name (default positive, new body first then join / cut); `upto`
/// stops after that feature. A feature whose choice the rebuild check makes in the design so far
/// (a fillet's edges, a mirror's plane …) and that isn't in `picks` ends the design there, with
/// `"pending": <its name>`.
/// A sketch on a flat face of the body, its outline projected from the face: an extrude of model
/// edges a SolidWorks sketch selects (see the Python). `p` a point on the face, `n` its normal, mm.
fn face_sketch(name: &str, fid: i64, p: [f64; 3], n: [f64; 3], body: &str) -> Value {
    let a = if n[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let x = [a[1] * n[2] - a[2] * n[1], a[2] * n[0] - a[0] * n[2], a[0] * n[1] - a[1] * n[0]];
    let ln = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
    let x = [x[0] / ln, x[1] / ln, x[2] / ln];
    let y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]];
    json!({"id": fid, "name": name, "type": "sketch", "suppressed": false,
           "plane": {"type": "custom", "plane": {"origin": p, "x_dir": x, "y_dir": y}},
           "sketch": {"points": [{"id": "origin", "pos": [0.0, 0.0], "fixed": true}], "curves": [], "constraints": [],
                      "links": [{"id": "j1", "kind": "project", "source": {"type": "face", "body": body, "at": p}}],
                      "counters": {"j": 1, "l": 0, "p": 0}}})
}

/// The name's ending of the round [`meeting_round`] takes out of a fillet.
pub const MEETING: &str = " (meeting)";

/// What the second radius of a meeting pair is times the first: SolidCraft rolls two rounds of one
/// radius off the face between them as one round, where SolidWorks leaves both, meeting in a crease.
const MEETING_APART: &str = "1.000001";

/// A fillet `g` with the edges of `pairs` (each two edge names whose rounds run into each other)
/// taken into a round of their own, each edge at its own size: (what is left of it, that round).
/// SolidCraft builds rounds that meet in a crease only where no other kind of edge is picked
/// with them. None where nothing would be left or nothing taken.
fn meeting_round(g: &Value, pairs: &[Value]) -> Option<(Value, Value)> {
    let names = g["edge_names"].as_array()?;
    let edges = g["edges"].as_array()?;
    let second: HashSet<&str> = pairs.iter().filter_map(|p| p[1].as_str()).collect();
    let taken: HashSet<&str> = pairs.iter().filter_map(|p| p[0].as_str()).chain(second.iter().copied()).collect();
    let (mut rest, mut meeting) = (g.clone(), g.clone());
    for (part, mine) in [(&mut rest, false), (&mut meeting, true)] {
        let at: Vec<usize> = (0..names.len().min(edges.len())).filter(|&i| names[i].as_str().is_some_and(|n| taken.contains(n)) == mine).collect();
        if at.is_empty() {
            return None;
        }
        part["edges"] = json!(at.iter().map(|&i| edges[i].clone()).collect::<Vec<_>>());
        part["edge_names"] = json!(at.iter().map(|&i| names[i].clone()).collect::<Vec<_>>());
        let size = |i: usize| g["edge_radii"].get(i).or(Some(&g["radius"])).and_then(Value::as_str).unwrap_or_default().to_string();
        if mine {
            let sizes: Vec<String> = at.iter().map(|&i| {
                if names[i].as_str().is_some_and(|n| second.contains(n)) { format!("({}) * {MEETING_APART}", size(i)) } else { size(i) }
            }).collect();
            part["radius"] = json!(size(at[0]));
            part["edge_radii"] = json!(sizes);
        } else if g.get("edge_radii").is_some() {
            part["edge_radii"] = json!(at.iter().map(|&i| size(i)).collect::<Vec<_>>());
        }
    }
    meeting["name"] = json!(format!("{}{MEETING}", g["name"].as_str().unwrap_or("")));
    Some((rest, meeting))
}

/// A chamfer `g` with the edges named in `turned` taken into one of their own, its sides the other
/// way round: (what is left of it, if anything, that chamfer). None where it has none of them.
fn turned_chamfer(g: &Value, turned: &[Value]) -> Option<(Option<Value>, Value)> {
    let names = g["edge_names"].as_array()?;
    let edges = g["edges"].as_array()?;
    let second: HashSet<&str> = turned.iter().filter_map(Value::as_str).collect();
    let part = |theirs: bool| {
        let at: Vec<usize> = (0..names.len().min(edges.len())).filter(|&i| names[i].as_str().is_some_and(|n| second.contains(n)) == theirs).collect();
        (!at.is_empty()).then(|| {
            let mut part = g.clone();
            part["edges"] = json!(at.iter().map(|&i| edges[i].clone()).collect::<Vec<_>>());
            part["edge_names"] = json!(at.iter().map(|&i| names[i].clone()).collect::<Vec<_>>());
            part
        })
    };
    let (rest, mut other) = (part(false), part(true)?);
    other["flip"] = json!(true);
    if rest.is_some() {
        other["name"] = json!(format!("{} turned", g["name"].as_str().unwrap_or("")));
    }
    Some((rest, other))
}

/// mm: half the side of the square a flipped cut takes from (past any part).
pub const FLIP_SQUARE: f64 = 10000.0;

/// Whether every selected fillet edge has the same source face pair.
/// SolidCraft adds a split-number suffix to distinguish multiple edges with that pair, and that
/// generated suffix can change when an upstream sketch dimension moves a boundary. Keep the picked
/// points for positional selection instead of freezing the suffix.
fn repeated_face_pair_edges(f: &Feature) -> bool {
    if f.kind != "fillet" || f.full_round || !f.variable_radii_mm.is_empty() || f.edges.len() < 2 {
        return false;
    }
    let ordered = |(a, b): &crate::features::Edge| if a <= b { (*a, *b) } else { (*b, *a) };
    let main = ordered(&f.edges[0]);
    f.edges.iter().all(|edge| ordered(edge) == main)
}

pub fn design(name: &str, feats: &mut [Feature], choices: &Choices, planes: &HashMap<String, usize>, constraints: bool, picks: &Picks, upto: Option<&str>) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let mut ids: HashMap<String, i64> = HashMap::new();
    let mut sk_of: HashMap<String, Sketch> = HashMap::new();
    let mut rounded_loops: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    let mut embedded: BTreeSet<String> = BTreeSet::new();
    let mut nid: i64 = 1;
    let mut first = true;
    let mut path_sketches_emitted: HashSet<String> = HashSet::new();
    let mut selected: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    for f in feats.iter() {
        if let (Some(profile), Some(loops)) = (f.profile.as_ref(), f.selected_loops.as_ref()) {
            if !profile.is_empty() {
                selected.insert(profile.clone(), loops.clone());
            }
        }
    }
    let pick = |k: &str| picks.get(k).filter(|v| !v.is_null());
    // the face each extrude of model edges is of (chosen in the rebuild), by its sketch
    let three = |v: &Value| -> Option<[f64; 3]> {
        let a = v.as_array()?;
        Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
    };
    let mut face_of: HashMap<String, ([f64; 3], [f64; 3])> = HashMap::new();
    for f in feats.iter() {
        if f.from_face && (f.kind == "boss" || f.kind == "cut") {
            if let (Some(prof), Some(v)) = (f.profile.as_ref(), pick(&format!("face:{}", f.name))) {
                if let (Some(p), Some(n)) = (v.get(0).and_then(three), v.get(1).and_then(three)) {
                    face_of.insert(prof.clone(), (p, n));
                }
            }
        }
    }
    // the body a cut was made on as a solid (see `solid:`), until a sheet metal feature needs it
    // as sheet metal again
    let mut solid_copy: Option<String> = None;
    let mut copies: Vec<(usize, String, String)> = Vec::new();
    // the features each mirror or pattern put down itself for the ones SolidCraft doesn't repeat
    let mut repeats: HashMap<String, Vec<i64>> = HashMap::new();
    // (those of them that add nothing, left out: the search finds which)
    let idle = |n: &str| pick(&format!("idle:{n}")).and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(Value::as_i64).collect::<Vec<i64>>());
    // a sheet metal feature that goes before the solid copy made ahead of it: from here on it
    let mut early: Option<usize> = None;
    for fi in 0..feats.len() {
        if let Some(at) = early.take() {
            before_solid(&mut out, &mut copies, at);
        }
        let f = &feats[fi];
        let kind = f.kind.clone();
        if kind == "fillet" && fi + 1 == feats.len() && fi > 0
            && pick(&format!("round_boss:{}", f.name)).and_then(Value::as_bool) == Some(true) {
            if let Some(after) = rounded_boss::replace(&mut out, nid, &feats[fi-1], f) {
                nid = after;
                continue;
            }
        }
        // a cut SolidCraft refuses on sheet metal (across a bend, or leaving walls not square to
        // the sheet), as SolidWorks cuts the folded part: on a solid copy of the sheet's body (a
        // box intersected with it), the sheet then gone
        if let Some(body) = pick(&format!("solid:{}", f.name)).and_then(Value::as_str) {
            let copy = format!("{body} solid");
            out.push(json!({"id": nid, "name": format!("{} (solid)", f.name), "type": "box", "suppressed": false,
                            "corner": [-5000, -5000, -5000], "length": "10000", "width": "10000", "height": "10000",
                            "operation": "new_body", "body_names": [copy]}));
            nid += 1;
            out.push(json!({"id": nid, "name": format!("{} (solid body)", f.name), "type": "combine", "suppressed": false,
                            "target": copy, "tools": [body], "operation": "intersect", "keep_tools": false}));
            nid += 1;
            copies.push((out.len(), body.to_string(), copy.clone()));
            solid_copy = Some(copy);
        }
        // a tab as a block on the solid copy, the way it goes from its sketch
        let block = pick(&format!("block:{}", f.name)).and_then(Value::as_str).map(String::from);
        if kind.starts_with("sheet") && kind != "sheetrule" && block.is_none() {
            // (sheet metal again, for a sheet metal feature after it; or, where SolidCraft can't make
            // it sheet metal again, the feature put before the solid copy)
            if solid_copy.is_some() && pick(&format!("early:{}", f.name)).is_some() {
                early = Some(out.len());
            } else if let Some(copy) = solid_copy.take() {
                out.push(json!({"id": nid, "name": format!("{} (sheet)", f.name), "type": "sheet_recognize", "suppressed": false, "body": copy}));
                nid += 1;
            }
        }
        match kind.as_str() {
            "sketch" => {
                if path_sketches_emitted.contains(&f.name) { continue; }
                let choice = planes.get(&f.name).copied().unwrap_or(0);
                let flips: Vec<usize> = choices.get(&format!("arcs:{}", f.name)).and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(|x| x.as_u64().map(|v| v as usize)).collect());
                // an open chain a cut uses, closed on the side the search picks
                let open = pick(&format!("open:{}", f.name)).and_then(Value::as_f64);
                // arcs the search turns the long way round
                let long: BTreeSet<usize> = pick(&format!("long:{}", f.name)).and_then(Value::as_array).map_or(BTreeSet::new(), |a| a.iter().filter_map(|x| x.as_u64().map(|v| v as usize)).collect());
                // moved in its plane (see below)
                let shift = pick(&format!("shift:{}", f.name)).and_then(Value::as_array).cloned();
                let with_edges = pick(&format!("edges:{}", f.name)).and_then(|way| {
                    let (sk, regions) = &**feats.iter().find_map(|g| g.edge_regions.as_ref().filter(|_| g.profile.as_ref() == Some(&f.name)))?;
                    crate::edge_regions::apply(sk, regions, way)
                });
                let has_rounds = picks.v.keys().any(|k| k.starts_with("round_revolve:") || k.starts_with("round_cut:"));
                let unique_profile = has_rounds && feats.iter().filter(|op|
                    op.profile.as_ref() == Some(&f.name)).count() == 1;
                let round_sources: Vec<(Feature, Feature, Option<Feature>)> = feats.iter()
                    .filter(|_| unique_profile)
                    .filter(|op| op.profile.as_ref() == Some(&f.name))
                    .filter_map(|op| {
                        if matches!(op.kind.as_str(), "revolve" | "revcut") {
                            let (a,b) = feats.iter().find_map(|a| {
                                let b = pick(&format!("round_revolve:{}", a.name))?.as_str()?;
                                Some((a, feats.iter().find(|f| f.name == b)?))
                            })?;
                            Some((op.clone(), a.clone(), Some(b.clone())))
                        } else if op.kind == "cut" {
                            None
                        } else { None }
                    }).collect();
                let cut_sources: Vec<(Feature, Feature)> = feats.iter()
                    .filter(|_| unique_profile)
                    .filter(|op| op.kind == "cut" && op.profile.as_ref() == Some(&f.name))
                    .flat_map(|op| feats.iter().filter_map(|fil| {
                        (pick(&format!("round_cut:{}", fil.name)).and_then(Value::as_str) == Some(op.name.as_str()))
                            .then(|| (op.clone(), fil.clone()))
                    })).collect();
                let fm = &mut feats[fi];
                let skm = fm.sketch.as_mut().unwrap();
                skm.choice = choice;
                let mut sk = with_centres(skm, &flips);
                if let Some((e, _)) = with_edges {
                    (sk.points, sk.lines, sk.arcs, sk.circles, sk.arc_starts) = (e.points, e.lines, e.arcs, e.circles, e.arc_starts);
                    (sk.construction, sk.construction_arcs, sk.arc_construction, sk.construction_circles) =
                        (e.construction, e.construction_arcs, e.arc_construction, e.construction_circles);
                }
                sk.long_arcs = long;
                if let Some(loops) = selected.get(&fm.name) {
                    sk = select_sketch_loops(&sk, loops);
                }
                // A candidate can recover a closed contour when some of its sides were
                // classified as construction. The original decoded sketch remains unchanged.
                if let Some(lines) = pick(&format!("profile_lines:{}", fm.name)).and_then(Value::as_array) {
                    for n in lines.iter().filter_map(Value::as_u64) {
                        sk.construction.remove(&(n as usize));
                    }
                }
                if let Some(line) = pick(&format!("revolve_closure:{}", fm.name)).and_then(Value::as_u64) {
                    sk.construction.remove(&(line as usize));
                }
                if sk.planes.is_empty() {
                    let why = format!("{} (no sketch plane)", fm.name);
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &why);
                }
                if let Some(side) = open {
                    close_open_chain(&mut sk, side);
                }
                let revolve_plans: Vec<_> = round_sources.iter().filter_map(|(op,a,b)| {
                    let b = b.as_ref()?;
                    Some((op.name.clone(), a.name.clone(), b.name.clone(),
                        crate::round_profiles::revolve_plan(op, &sk, a, b)?))
                }).collect();
                let cut_plans: Vec<_> = cut_sources.iter().filter_map(|(op,fil)| {
                    Some((op.name.clone(), fil.name.clone(), crate::round_profiles::cut_plan(op, &sk, fil)?))
                }).collect();
                let original_loops = if !revolve_plans.is_empty() || !cut_plans.is_empty() { profile_loops(&sk) } else { vec![] };
                let mut g = sketch_feature(&mut sk, nid, constraints);
                for (op,a,b,plan) in revolve_plans {
                    let mut trial = g["sketch"].clone();
                    if let Some(loops) = crate::round_profiles::apply_revolve(&mut trial, &original_loops, &plan, &mut sk) {
                        g["sketch"] = trial;
                        rounded_loops.insert(op, loops);
                        embedded.extend([a,b]);
                    }
                }
                for (op,fil,plan) in cut_plans {
                    let mut trial = g["sketch"].clone();
                    if let Some(loops) = crate::round_profiles::apply_cut(&mut trial, &original_loops, &plan) {
                        g["sketch"] = trial;
                        rounded_loops.insert(op, loops);
                        embedded.insert(fil);
                    }
                }
                if pick("dimensions_only").and_then(Value::as_bool) == Some(true) {
                    retain_sketch_dimensions(&mut g);
                }
                if pick(&format!("line_region:{}", fm.name)).is_some() {
                    if let Some((splits, _)) = crate::line_regions::line_regions(&sk) {
                        crate::line_regions::apply_line_regions(&mut g, &sk, &splits, constraints);
                    }
                }
                if let Some(mode) = pick(&format!("tangent_region:{}", fm.name)).and_then(Value::as_str) {
                    crate::tangent_regions::apply_tangent_region(&mut g, &sk, mode);
                }
                // moved in its plane (mm along its x and y), where the origin the file gives for a
                // sketch on a face puts it off its place (the search reads where from the part)
                if let Some(s) = shift.as_ref() {
                    let (du, dv) = (s[0].as_f64().unwrap_or(0.0), s[1].as_f64().unwrap_or(0.0));
                    let p = &mut g["plane"]["plane"];
                    let (x, y) = (v3_of(&p["x_dir"]), v3_of(&p["y_dir"]));
                    let o = v3_of(&p["origin"]);
                    p["origin"] = json!([0, 1, 2].map(|k| o[k] + du * x[k] + dv * y[k]));
                }
                // a sketch of model edges on a face: its outline projected from the face (its
                // params as for any sketch)
                let body = out.iter().find_map(|g| g.get("body_names").and_then(|b| b.get(0)).and_then(Value::as_str).map(String::from));
                match (face_of.get(&fm.name), body) {
                    (Some((p, n)), Some(body)) => out.push(face_sketch(&fm.name, nid, *p, *n, &body)),
                    _ => out.push(g),
                }
                // (a copy with an arc turned holds them)
                skm.params = sk.params.clone();
                skm.dims_skipped = sk.dims_skipped.clone();
                skm.offsets = sk.offsets.clone();
                skm.relations_skipped = sk.relations_skipped;
                skm.relations_written = skm.relations_written.max(sk.relations_written);
                ids.insert(fm.name.clone(), nid);
                sk_of.insert(fm.name.clone(), sk);
            }
            "boss" | "cut" => {
                // A direct conversion has no search picks. Preserve the decoded two-sided
                // span here too, without overriding an explicit search candidate.
                let default_span = if !choices.contains_key(&f.name) && pick(&format!("span:{}", f.name)).is_none() {
                    both_ways_spans(f)
                } else { None };
                let (d, op) = match choices.get(&f.name).and_then(Value::as_array) {
                    None if default_span.is_some() => ("symmetric".to_string(), None),
                    Some(a) => (a[0].as_str().unwrap_or("positive").to_string(), a.get(1).and_then(Value::as_str).map(String::from)),
                    None => ("positive".to_string(), None),
                };
                let op = op.unwrap_or_else(|| if first || f.own_body && f.kind == "boss" { "new_body".into() } else if f.kind == "cut" { "cut".into() } else { "join".into() });
                if matches!(f.end_type, Some(2..=5)) && pick(&format!("to:{}", f.name)).is_none() && pick(&format!("span:{}", f.name)).is_none() {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &f.name.clone());
                }
                let prof = f.profile.clone().unwrap_or_default();
                let sk = &sk_of[&prof];
                // loops the search leaves out (a stray curve reaching past the part)
                let skip: Vec<String> = pick(&format!("drop:{}", f.name))
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                // Through-all and offset end references retain their recorded semantics.
                let mut profiles = if pick(&format!("outer:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                    profile_loops_outer_skip(sk, &skip)
                } else {
                    profile_loops_skip(sk, &skip)
                };
                if let Some(n) = pick(&format!("line_region:{prof}")).and_then(Value::as_u64) {
                    if let Some((_, outlines)) = crate::line_regions::line_regions(sk) {
                        if let Some(outline) = outlines.get(n as usize) { profiles = vec![outline.clone()]; }
                    }
                }
                let to = pick(&format!("to:{}", f.name));
                let all = to.is_some_and(|t| t.as_str() == Some("all"));
                if let Some(loops) = rounded_loops.get(&f.name) { profiles = loops.clone(); }
                let mut g = extrude_feature(f, nid, ids[&prof], &d, &op, &profiles, to.filter(|_| !all));
                match pick(&format!("tangent_region:{prof}")).and_then(Value::as_str) {
                    Some("annulus") => g["profiles"] = json!({"type":"drawn_material"}),
                    Some("outer") => if let Some(plan) = crate::tangent_regions::tangent_regions(sk) {
                        let mut curves: Vec<String> = plan.lines.iter().map(|i| format!("l{}", i+1)).collect();
                        curves.extend(["a1".into(), "a2".into()]);
                        g["profiles"] = json!({"type":"curves", "loops":[curves]});
                    },
                    _ => (),
                }
                if let Some(regions) = &f.regions {     // the record says which parts of the sketch
                    g["profiles"] = crate::features::regions::profiles(sk, regions, pick(&format!("curves:{}", f.name)).is_some());
                }
                if let (Some(way), Some(e)) = (pick(&format!("edges:{prof}")), &f.edge_regions) {
                    if let Some((drawn, regions)) = crate::edge_regions::apply(&e.0, &e.1, way) {
                        g["profiles"] = crate::features::regions::profiles(&drawn, &regions, way.get("half").is_none());
                    }
                }
                if all {
                    g["extent"] = json!({"convention": "total_distance", "direction": d, "distance": "0", "through_all": true});
                }
                if let Some(offset) = pick(&format!("tooffset:{}", f.name)).and_then(Value::as_f64) {
                    if g["extent"].get("to").is_some() {
                        g["extent"]["to_offset"] = json!(repr(round(offset, 9)));
                    }

                }
                if f.kind == "cut" && pick(&format!("flipside:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                    // flip side to cut: the profile kept, the rest taken. A square far round the
                    // sketch's loops makes them holes in one region, cut instead (see the Python)
                    if let Some(mut sk_g) = out.iter().find(|x| x["id"] == json!(ids[&prof])).cloned() {
                        sk_g["id"] = json!(nid);
                        sk_g["name"] = json!(format!("{} outside", f.name));
                        let sq = FLIP_SQUARE;
                        let k0 = sk_g["sketch"]["points"].as_array().map_or(0, |a| a.len());
                        let nl = sk_g["sketch"]["counters"]["l"].as_i64().unwrap_or(0);
                        for (n, (a, b)) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].into_iter().enumerate() {
                            sk_g["sketch"]["points"].as_array_mut().unwrap().push(json!({"fixed": true, "id": format!("q{n}"), "pos": [a * sq, b * sq]}));
                        }
                        for n in 0..4 {
                            sk_g["sketch"]["curves"].as_array_mut().unwrap().push(json!({"a": k0 + n, "b": k0 + (n + 1) % 4, "construction": false,
                                                                                         "id": format!("l{}", nl + n as i64 + 1), "type": "line"}));
                        }
                        sk_g["sketch"]["counters"]["l"] = json!(nl + 4);
                        out.push(sk_g);
                        nid += 1;
                        g["id"] = json!(nid);
                        g["sketch"] = json!(nid - 1);
                        g["profiles"] = json!({"type": "curves", "loops": [(0..4).map(|n| format!("l{}", nl + n + 1)).collect::<Vec<_>>()]});
                    }
                }
                if let Some(span) = pick(&format!("span:{}", f.name)).and_then(Value::as_f64).or(default_span) {
                    g["extent"] = json!({"convention": "total_distance", "direction": d, "distance": repr(round(span, 9))});
                    if f.kind == "cut" && matches!(f.end_type, Some(2..=5)) && span == 0.0 {
                        // up to a face, by going all the way
                        g["extent"]["distance"] = json!("0");
                        g["extent"]["through_all"] = json!(true);
                    }
                }
                if let Some(start) = pick(&format!("start:{}", f.name)).and_then(Value::as_f64) {
                    // starting at a face of the body so far (verify)
                    g["extent"]["start_offset"] = json!(repr(round(start, 9)));
                }
                // a second direction's depth (a thin extrude's D2): the other way from the sketch
                if let Some(d2) = f.hole.get("depth2_mm").and_then(Value::as_f64) {
                    let e = &g["extent"];
                    let plain = e.get("to").is_none() && e.get("through_all").is_none() && e["direction"].as_str() != Some("symmetric");
                    if plain {
                        g["extent"]["distance2"] = json!(repr(round(d2, 9)));
                    }
                }
                if let Some([one, two]) = f.draft_deg_sides {
                    // walls that lean: inwards unless the search found them leaning out
                    let sign = if pick(&format!("draftout:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) { "" } else { "-" };
                    let lean = |v: Option<f64>, k: &str| v.map_or("0 deg".to_string(), |_| format!("{sign}{}", param_name(&f.name, k)));
                    g["extent"]["taper"] = json!(lean(one, "D3"));
                    if g["extent"].get("distance2").is_some() {
                        g["extent"]["taper2"] = json!(lean(two, "D4"));
                    }
                }
                if f.kind == "cut" && !f.scope.is_empty() {
                    // only the bodies its scope names, when each is one a feature here made
                    let named: Vec<Value> = f.scope.iter().filter_map(|fid| {
                        let made = feats.iter().find(|x| x.fid == *fid)?;
                        out.iter().find(|x| x["name"] == json!(made.name))?.get("body_names")?.get(0).cloned()
                    }).collect();
                    if named.len() == f.scope.len() {
                        g["targets"] = json!(named);
                    }
                }
                if let Some(th) = f.thin_mm.filter(|v| *v != 0.0) {
                    let mut cur: Vec<String> = (0..sk.lines.len()).filter(|n| !sk.construction.contains(n)).map(|n| format!("l{}", n + 1)).collect();
                    cur.extend((0..sk.arcs.len()).filter(|n| !construction_arc(sk, *n)).map(|n| format!("a{}", n + 1)));
                    cur.extend((0..sk.circles.len()).map(|n| format!("c{}", n + 1)));
                    let side = pick(&format!("thin:{}", f.name)).and_then(Value::as_str).unwrap_or("center").to_string();
                    g["thin"] = json!({"curves": cur, "thickness": repr(th), "side": side});
                    g["profiles"] = json!({"type": "all"});
                }
                out.push(g);
                first = false;
            }
            "revolve" | "revcut" => {
                let prof = f.profile.clone().unwrap_or_default();
                let sk = &sk_of[&prof];
                let axes = revolve_axis_options(sk);
                let chosen = choices.get(&f.name).and_then(Value::as_array);
                let (ai, sign) = match chosen {
                    Some(a) => (a[0].as_i64().unwrap_or(0), a[1].as_f64().unwrap_or(1.0)),
                    None => (0, 1.0),
                };
                let recorded_axis = if chosen.is_none() { f.revolve_axis.and_then(|(fid, handle)| {
                    let owner = feats.iter().find(|g| g.kind == "sketch" && g.fid == fid)?;
                    let sketch_id = ids.get(&owner.name)?;
                    let curve = owner.sketch.as_ref()?.curve_of.get(&("line".into(), handle))?;
                    Some(json!({"type": "sketch_line", "sketch": sketch_id, "curve": curve}))
                }) } else { None };
                let op = if first { "new_body" } else if f.kind == "revcut" { "cut" } else { "join" };
                let mut g = json!({"id": nid, "name": f.name, "type": "revolve", "sketch": ids[&prof], "suppressed": false,
                                   "operation": op, "profiles": {"type": "curves", "loops": profile_loops(sk)},
                                   "axis": recorded_axis.unwrap_or_else(|| axes[ai.rem_euclid(axes.len() as i64) as usize].clone()),
                                   "angle": repr(round(sign * f.angle_deg, 9)), "convention": "sketch_normal"});
                if let Some(n) = pick(&format!("line_region:{prof}")).and_then(Value::as_u64) {
                    if let Some((_, outlines)) = crate::line_regions::line_regions(sk) {
                        if let Some(outline) = outlines.get(n as usize) {
                            g["profiles"] = json!({"type": "curves", "loops": [outline]});
                        }
                    }
                }
                if let Some(loops) = rounded_loops.get(&f.name) {
                    g["profiles"] = json!({"type": "curves", "loops": loops});
                    g["axis"] = json!({"type": "sketch_axis", "axis": "y"});
                }
                if let Some(p) = pick(&format!("revolve_profile:{}", f.name)) {
                    g["profiles"] = json!({"type": "curves", "loops": [p["loop"]]});
                    g["axis"] = json!({"type": "sketch_axis", "axis": p["axis"]});
                    if let Ok(splits) = serde_json::from_value::<crate::line_regions::Splits>(p["splits"].clone()) {
                        if let Some(sketch) = out.iter_mut().find(|x| x["id"] == json!(ids[&prof])) {
                            crate::line_regions::apply_line_regions(sketch, sk, &splits, constraints);
                        }
                    }
                }
                if op == "new_body" {
                    g["body_names"] = json!([f.name]);
                }
                out.push(g);
                first = false;
            }
            "fillet" | "chamfer" => {
                if embedded.contains(&f.name) {
                    out.push(json!({"id": nid, "name": f.name, "type": "fillet", "suppressed": true,
                        "edges": [], "edge_names": [], "radius": param_name(&f.name, "D1")}));
                    nid += 1;
                    continue;
                }
                let Some(picked) = pick(&f.name).and_then(Value::as_array) else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                // an edge two SolidWorks faces share: once (the last of each name, in first order)
                let mut once: IndexMap<String, Value> = IndexMap::new();
                for e in picked {
                    once.insert(e[1].as_str().unwrap_or("").to_string(), e[0].clone());
                }
                // (no edges: one whose edges a round before it took, kept suppressed, as it does
                // nothing in SolidWorks either)
                // (or one SolidCraft can't build: `left_out`)
                let left_out = pick(&format!("leave:{}", f.name)).and_then(Value::as_bool).unwrap_or(false);
                let positional_picks = repeated_face_pair_edges(f)
                    && once.len() == picked.len()
                    && picked.len() == f.edges.len();
                let edge_names = if positional_picks {
                    vec![String::new(); once.len()]
                } else {
                    once.keys().cloned().collect()
                };
                let mut g = json!({"id": nid, "name": f.name, "type": f.kind, "suppressed": picked.is_empty() || left_out,
                                   "edges": once.values().cloned().collect::<Vec<_>>(), "edge_names": edge_names});
                if f.kind == "fillet" {
                    g["tangent_chain"] = json!(positional_picks);
                    // (a full round has no dimension: half the distance between its edges, as built)
                    g["radius"] = if f.full_round {
                        json!(repr(pick(&format!("round:{}", f.name)).and_then(Value::as_f64).unwrap_or(0.0)))
                    } else if pick(&format!("ease:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                        json!(format!("{} - {}", param_name(&f.name, "D1"), crate::left_out::EASE_MM))
                    } else {
                        json!(param_name(&f.name, "D1"))
                    };
                    // a size to each edge, as the rebuild settles which takes which
                    if let Some(which) = pick(&format!("radii:{}", f.name)).and_then(Value::as_array) {
                        let names: Vec<String> = std::iter::once("D1".to_string()).chain(f.variable_radii_mm.iter().map(|r| r.0.clone())).collect();
                        g["edge_radii"] = json!(which.iter().filter_map(Value::as_u64)
                            .filter_map(|n| names.get(n as usize)).map(|n| param_name(&f.name, n)).collect::<Vec<_>>());
                    }
                } else {
                    g["distance"] = json!(param_name(&f.name, "D1"));
                    if f.chamfer_mm2.is_some() {
                        g["distance2"] = json!(param_name(&f.name, f.chamfer_dim2));
                    } else if let Some(a) = f.chamfer_deg.filter(|a| (a - 45.0).abs() > 1e-9 || pick(&format!("angled:{}", f.name)).and_then(Value::as_bool).unwrap_or(false)) {
                        g["angle"] = json!(format!("{} deg", repr(round(a, 9))));
                    }
                    if pick(&format!("flip:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                        g["flip"] = json!(true);
                    }
                    if pick(&format!("nochain:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                        g["tangent_chain"] = json!(false);
                    }
                }
                // two rounds that meet in a crease across the face between them: a round of their own
                // a chamfer some of whose edges take its two sides the other way round: theirs is
                // a chamfer of its own (SolidCraft has one direction for a feature)
                if let Some((rest, turned)) = pick(&format!("flip:{}", f.name)).and_then(Value::as_array).and_then(|a| turned_chamfer(&g, a)) {
                    if let Some(rest) = rest {
                        out.push(rest);
                        nid += 1;
                    }
                    g = turned;
                    g["id"] = json!(nid);
                }
                let pairs = pick(&format!("meet:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                match meeting_round(&g, &pairs) {
                    Some((rest, mut meeting)) => {
                        out.push(rest);
                        nid += 1;
                        meeting["id"] = json!(nid);
                        out.push(meeting);
                    }
                    None => out.push(g),
                }
            }
            "sheetedge" => {
                // an edge flange: its edge as a fillet's are found, its position and side tried
                let Some(picked) = pick(&f.name).and_then(Value::as_array) else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let mut once: IndexMap<String, Value> = IndexMap::new();
                for e in picked {
                    once.insert(e[1].as_str().unwrap_or("").to_string(), e[0].clone());
                }
                let how: Vec<Value> = pick(&format!("edgeopt:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                let mut g = json!({"id": nid, "name": f.name, "type": "sheet_flange", "suppressed": false,
                                   "edges": once.values().cloned().collect::<Vec<_>>(), "edge_names": once.keys().cloned().collect::<Vec<_>>(),
                                   // (a height made up to something: the one the rebuild measured, or
                                   // a trial one)
                                   "height": repr(round(pick(&format!("edgeh:{}", f.name)).and_then(Value::as_f64).or(f.depth_mm).unwrap_or(10.0), 9)),
                                   "angle": format!("{} deg", repr(round(f.angle_deg, 9))),
                                   "position": how.first().and_then(Value::as_str).unwrap_or("inside")});
                if how.get(1).and_then(Value::as_bool).unwrap_or(false) {
                    g["flip"] = json!(true);
                }
                // its offset (D6), where the search took it
                if pick(&format!("edgeoff:{}", f.name)).and_then(Value::as_bool).unwrap_or(false) {
                    if let Some(o) = f.hole.get("offset_mm").and_then(Value::as_f64) {
                        g["offset"] = json!(repr(round(o, 9)));
                    }
                }
                // its own bend radius, where it doesn't use the sheet's
                if let Some(rad) = f.radius_mm {
                    g["radius"] = json!(repr(round(rad, 9)));
                }
                // ended where its edges end at rounds (without a setback SolidCraft runs on to the
                // sharp corner past them): [start, end] for each edge picked, and the relief cut
                // beside them (a tear: none). SolidCraft's setbacks hold for all of a feature's
                // flanges, so where the edges' differ, a flange for each edge
                if let Some(r) = how.get(3).and_then(Value::as_str).filter(|r| !r.is_empty()) {
                    g["bend_relief_shape"] = json!(r);
                }
                let backs: Vec<(f64, f64)> = how.get(2).and_then(Value::as_array).map_or(vec![], |a| {
                    a.iter().map(|p| (p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0))).collect()
                });
                let set = |g: &mut Value, b: (f64, f64)| {
                    for (s, key) in [(b.0, "start_setback"), (b.1, "end_setback")] {
                        if s > 0.0 {
                            g[key] = json!(repr(round(s, 9)));
                        }
                    }
                };
                if backs.len() != picked.len() || backs.iter().all(|b| *b == backs[0]) {
                    if let Some(b) = backs.first() {
                        set(&mut g, *b);
                    }
                    out.push(g);
                } else {
                    for (k, (e, b)) in picked.iter().zip(&backs).enumerate() {
                        if k > 0 {
                            nid += 1;
                        }
                        let mut h = g.clone();
                        h["id"] = json!(nid);
                        if k > 0 {
                            h["name"] = json!(format!("{} ({})", f.name, k + 1));
                        }
                        h["edges"] = json!([e[0]]);
                        h["edge_names"] = json!([e[1]]);
                        set(&mut h, *b);
                        out.push(h);
                    }
                }
            }
            "sheetunfold" | "sheetrefold" => {
                let mut g = json!({"id": nid, "name": f.name, "suppressed": false, "type": "sheet_unfold"});
                if f.kind == "sheetrefold" {
                    g["refold"] = json!(true);
                }
                out.push(g);
            }
            "sheetclose" => {
                // closed corner: a corner join for each pair of bends the rebuild picks (the
                // covering flange's inner bend edge, then the covered one's)
                let Some(pairs) = pick(&f.name).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let kind = pick(&format!("closekind:{}", f.name)).and_then(Value::as_str).unwrap_or("butt").to_string();
                for (k, p) in pairs.iter().enumerate() {
                    if k > 0 {
                        nid += 1;
                    }
                    let nm = if k == 0 { f.name.clone() } else { format!("{} ({})", f.name, k + 1) };
                    out.push(json!({"id": nid, "name": nm, "type": "sheet_corner_join", "suppressed": false,
                                    "covering": p[0], "covered": p[1], "kind": kind, "gap": "0.1 mm"}));
                }
            }
            "sheetfold" => {
                // sketched bend: a fold along the sketch's line; where the line sits in the bend,
                // the side that stays and the way it folds as the rebuild found them
                let prof = f.profile.clone().unwrap_or_default();
                let Some(sk) = sk_of.get(&prof) else {
                    nid += 1;
                    continue;
                };
                let Some(n) = (0..sk.lines.len()).find(|n| !sk.construction.contains(n)) else {
                    nid += 1;
                    continue;
                };
                let how: Vec<Value> = pick(&format!("fold:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                // the line's ends in the world, as SolidCraft keeps them beside the curve: from the
                // sketch as written (its plane and its points in it)
                let curve = format!("l{}", n + 1);
                let Some(skj) = out.iter().find(|x| x["id"] == json!(ids[&prof])) else {
                    nid += 1;
                    continue;
                };
                let v3 = |v: &Value| -> [f64; 3] { [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0)) };
                let pl = &skj["plane"]["plane"];
                let (o, x, y) = (v3(&pl["origin"]), v3(&pl["x_dir"]), v3(&pl["y_dir"]));
                let line = skj["sketch"]["curves"].as_array().and_then(|c| c.iter().find(|c| c["id"] == json!(curve))).cloned().unwrap_or_default();
                let at = |k: &str| -> Value {
                    let p = &skj["sketch"]["points"][line[k].as_u64().unwrap_or(0) as usize]["pos"];
                    let (u, v) = (p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0));
                    json!([0, 1, 2].map(|i| round(o[i] + u * x[i] + v * y[i], 9)))
                };
                let (a, b) = (at("a"), at("b"));
                let mut g = json!({"id": nid, "name": f.name, "type": "sheet_fold", "suppressed": false, "sketch": ids[&prof],
                                   "curve": curve, "a": a, "b": b, "angle": repr(round(f.angle_deg, 9)),
                                   "position": how.first().and_then(Value::as_str).unwrap_or("centerline")});
                if let Some(s) = how.get(1).and_then(Value::as_str) {
                    g["stays"] = json!(s);
                }
                // its own radius (a sharp bend as SolidCraft's tiny one, as the rule's)
                if let Some(rad) = f.radius_mm {
                    g["radius"] = json!(repr(round(rad.max(0.001), 9)));
                }
                if how.get(2).and_then(Value::as_bool) == Some(true) {
                    g["flip"] = json!(true);
                }
                out.push(g);
            }
            "sheetcorner" => {
                // break corner: a round or a chamfer of the corners the rebuild finds
                let Some(picked) = pick(&f.name).and_then(Value::as_array) else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let edges: Vec<Value> = picked.iter().map(|e| e[0].clone()).collect();
                let names: Vec<Value> = picked.iter().map(|e| e[1].clone()).collect();
                let size = repr(round(f.radius_mm.unwrap_or(0.0), 9));
                let mut g = json!({"id": nid, "name": f.name, "suppressed": false, "edges": edges, "edge_names": names});
                if f.chamfer_deg.is_some() {
                    g["type"] = json!("chamfer");
                    g["distance"] = json!(size);
                } else {
                    g["type"] = json!("fillet");
                    g["radius"] = json!(size);
                }
                out.push(g);
            }
            "draft" | "moveface" => {
                // its faces are found in the design so far (search)
                let Some(got) = pick(&format!("{}:{}", f.kind, f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let num = |v: &Value| v.as_f64().unwrap_or(0.0);
                if got.is_object() {
                    // a draft: the face the rebuild picked, tilted about the plane of the face
                    // beside it
                    let n: [f64; 3] = [0, 1, 2].map(|i| got["normal"][i].as_f64().unwrap_or(0.0));
                    // the plane's axes: x square to its normal, y = normal × x
                    let k = (0..3).min_by(|a, b| n[*a].abs().total_cmp(&n[*b].abs())).unwrap_or(0);
                    let mut x = [0.0; 3];
                    x[k] = 1.0;
                    let d = x[k] * n[k];
                    let x = [0, 1, 2].map(|i| x[i] - d * n[i]);
                    let ln = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
                    let x = x.map(|v| v / ln);
                    let y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]];
                    out.push(json!({"id": nid, "name": f.name, "type": "draft", "suppressed": false, "faces": [got["face"]],
                                    "angle": format!("{} deg", repr(round(f.angle_deg, 9))),
                                    "neutral": {"type": "custom", "plane": {"origin": got["origin"], "x_dir": x.map(|v| round(v, 12)), "y_dir": y.map(|v| round(v, 12))}},
                                    "pull": got["pull"]}));
                } else if f.kind == "draft" {
                    // [faces, a point on the neutral plane, pull]: the angle the draft's own (D1)
                    let pull: Vec<f64> = got[2].as_array().map(|a| a.iter().map(num).collect()).unwrap_or_default();
                    if pull.len() < 3 {
                        nid += 1;
                        continue;
                    }
                    let a = if pull[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                    let dot: f64 = (0..3).map(|k| a[k] * pull[k]).sum();
                    let x0 = [0, 1, 2].map(|k| a[k] - dot * pull[k]);
                    let ln = x0.iter().map(|c| c * c).sum::<f64>().sqrt();
                    let x = x0.map(|c| c / ln);
                    let y = [pull[1] * x[2] - pull[2] * x[1], pull[2] * x[0] - pull[0] * x[2], pull[0] * x[1] - pull[1] * x[0]];
                    out.push(json!({"id": nid, "name": f.name, "type": "draft", "suppressed": false,
                                    "faces": got[0], "angle": param_name(&f.name, "D1"),
                                    "neutral": {"type": "custom", "plane": {"origin": got[1], "x_dir": x, "y_dir": y}},
                                    "pull": got[2]}));
                } else {
                    let p = param_name(&f.name, "D1");
                    out.push(json!({"id": nid, "name": f.name, "type": "offset_face", "suppressed": false,
                                    "faces": got[0], "distance": if num(&got[1]) > 0.0 { p } else { format!("-{p}") }}));
                }
            }
            "sheetconvert" => {
                // the body so far made sheet metal: first its faces cut open along its rip
                // sketches (each split on the faces the rebuild found the sketch's lines run
                // across), then the face the rebuild picked, the bends round it, the sheet to the
                // side it picked
                let rips: Vec<Value> = pick(&format!("rips:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                for r in &rips {
                    let (Some(sk), Some(faces)) = (r[0].as_str().and_then(|s| ids.get(s)), r[1].as_array()) else { continue };
                    if faces.is_empty() {
                        continue;
                    }
                    out.push(json!({"id": nid, "name": format!("{} ({})", f.name, r[0].as_str().unwrap_or("")), "type": "split_face",
                                    "suppressed": false, "faces": faces, "sketch": sk,
                                    // (the plane SolidCraft keeps beside a split by a sketch, unused)
                                    "plane": {"name": "XY", "type": "origin"}}));
                    nid += 1;
                }
                let Some(got) = pick(&format!("convert:{}", f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).cloned());
                if got["recognize"].as_bool() == Some(true) {
                    // (a body bent already, its bends not read: taken as it is)
                    let rule = feats.iter().find(|x| x.kind == "sheetrule").map(|x| x.name.clone());
                    out.push(json!({"id": nid, "name": f.name, "type": "sheet_recognize", "suppressed": false,
                                    "body": body.unwrap_or(json!("Body1")), "rule": rule}));
                } else {
                    out.push(json!({"id": nid, "name": f.name, "type": "sheet_convert", "suppressed": false,
                                    "body": body.unwrap_or(json!("Body1")), "face": got["face"], "bends": got["bends"],
                                    "direction": got["direction"]}));
                }
            }
            "shell" => {
                if pick(&format!("shell_cylinder:{}", f.name)).and_then(Value::as_bool) == Some(true) {
                    if let Some((sketch, cavity, _)) = crate::shell_cylinder::shell_cylinder(feats, &out, f, nid) {
                        out.extend([sketch, cavity]);
                        nid += 2;
                        if Some(f.name.as_str()) == upto { break; }
                        continue;
                    }
                }
                let Some(got) = pick(&format!("shell:{}", f.name)) else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                out.push(json!({"id": nid, "name": f.name, "type": "shell", "suppressed": false,
                                "faces": got, "thickness": repr(f.thin_mm.unwrap_or(0.0))}));
            }
            "loft" | "loftcut" => {
                let guides: Vec<(&String, Vec<String>)> = f.guides.iter()
                    .flat_map(|s| guide_curves(&sk_of[s]).into_iter().map(move |curves| (s, curves)))
                    .collect();
                // how its guides are followed: straight from section to section ("ruled"), as
                // guide rails ("rails") or not at all ("plain")
                let way = pick(&format!("loft:{}", f.name)).and_then(Value::as_str)
                    .unwrap_or(if ruled_loft(f, &sk_of) { "ruled" } else { "rails" });
                let sections: Vec<Value> = f.sections.iter().map(|s| {
                    let loops = profile_loops(&sk_of[s]);
                    let profiles = if loops.is_empty() { json!({"type": "all"}) } else { json!({"type": "curves", "loops": loops}) };
                    json!({"sketch": ids[s], "profiles": profiles})
                }).collect();
                // ruled: a loft of its own between each two sections, joined
                let pieces: Vec<&[Value]> = if way == "ruled" { sections.windows(2).collect() } else { vec![&sections[..]] };
                let count = pieces.len();
                for (n, piece) in pieces.into_iter().enumerate() {
                    let op = if first { "new_body" } else if f.kind == "loftcut" { "cut" } else { "join" };
                    let title = if n + 1 == count { f.name.clone() } else { format!("{} part {}", f.name, n + 1) };
                    let mut g = json!({"id": nid, "name": title, "type": "loft", "suppressed": false, "sections": piece, "operation": op});
                    if way == "rails" && !guides.is_empty() {
                        g["rails"] = json!(guides.iter().map(|(s, curves)| json!({"sketch": ids[*s], "curves": curves})).collect::<Vec<_>>());
                    }
                    if first {
                        g["body_names"] = json!([f.name]);
                    }
                    out.push(g);
                    first = false;
                    if n + 1 < count {
                        nid += 1;
                    }
                }
            }
            "sweep" | "sweepcut" => {
                if let Some((pitch, turns)) = f.helix {
                    let Some(chosen) = pick(&format!("helix:{}", f.name)).and_then(Value::as_array) else {
                        return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &f.name.clone());
                    };
                    let sign = chosen.first().and_then(Value::as_f64).unwrap_or(-1.0);
                    let clockwise = chosen.get(1).and_then(Value::as_bool).unwrap_or(false);
                    let path = &sk_of[f.path.as_ref().unwrap()];
                    let (axes, origin) = path.plane().unwrap();
                    let c = path.points[&path.circles[0].0];
                    // The emitted path sketch may have been shifted in its selected plane.
                    let shift = pick(&format!("shift:{}", f.path.as_ref().unwrap())).and_then(Value::as_array);
                    let du = shift.and_then(|s| s.first()).and_then(Value::as_f64).unwrap_or(0.0);
                    let dv = shift.and_then(|s| s.get(1)).and_then(Value::as_f64).unwrap_or(0.0);
                    let base = [0, 1, 2].map(|k| round(1000.0 * (origin[k] + c.0 * axes[0][k] + c.1 * axes[1][k])
                        + du * axes[0][k] + dv * axes[1][k], 9));
                    let axis = axes[2].map(|x| sign * x);
                    let loops = profile_loops(&sk_of[f.profile.as_ref().unwrap()]);
                    let profiles = if loops.is_empty() { json!({"type": "all"}) } else { json!({"type": "curves", "loops": loops}) };
                    let op = if first { "new_body" } else if f.kind == "sweepcut" { "cut" } else { "join" };
                    let mut g = json!({"id": nid, "name": f.name, "type": "coil", "suppressed": false,
                        "sketch": ids[f.profile.as_ref().unwrap()], "profiles": profiles, "base": base, "axis": axis,
                        "pitch": repr(round(pitch, 9)), "turns": repr(round(turns, 9)), "clockwise": clockwise, "operation": op});
                    if first { g["body_names"] = json!([f.name]); }
                    out.push(g);
                    first = false;
                    nid += 1;
                    if Some(f.name.as_str()) == upto { break; }
                    continue;
                }
                if let Some(across) = f.circle_mm {
                    // a circle square to the path at one of its ends
                    let path = f.path.clone().unwrap_or_default();
                    let psk = &sk_of[&path];
                    let Some((origin, x_dir, y_dir)) = path_start_frame(psk) else {
                        return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &f.name.clone());
                    };
                    let apart = pick(&format!("apart:{}", f.name)).and_then(Value::as_bool).unwrap_or(false);
                    let pname = param_name(&f.name, f.thread.get("dim").and_then(Value::as_str).unwrap_or("D1"));
                    out.push(json!({"id": nid, "name": format!("{} profile", f.name), "type": "sketch", "suppressed": false,
                                    "plane": {"type": "custom", "plane": {"origin": origin, "x_dir": x_dir, "y_dir": y_dir}},
                                    "sketch": {"constraints": [{"id": "k1", "type": "diameter", "c": 0, "param": pname, "value": round(across, 9)}],
                                               "points": [{"fixed": true, "id": "origin", "pos": [0.0, 0.0]}],
                                               "curves": [{"c": 0, "construction": false, "id": "c1", "r": round(across / 2.0, 9), "type": "circle"}]}}));
                    let prof_id = nid;
                    nid += 1;
                    let op = if first || apart { "new_body" } else if f.kind == "sweepcut" { "cut" } else { "join" };
                    let mut g = json!({"id": nid, "name": f.name, "type": "sweep", "suppressed": false, "sketch": prof_id,
                                       "profiles": {"type": "curves", "loops": [["c1"]]},
                                       "path_sketch": ids[&path], "path": sweep_path_curves(psk), "operation": op});
                    if op == "new_body" {
                        g["body_names"] = json!([f.name]);
                    }
                    out.push(g);
                    first = false;
                    nid += 1;
                    if Some(f.name.as_str()) == upto { break; }
                    continue;
                }
                let swap = pick(&format!("swap:{}", f.name)).and_then(Value::as_bool).unwrap_or(false);
                let (prof, path) = if swap { (f.path.clone(), f.profile.clone()) } else { (f.profile.clone(), f.path.clone()) };
                let (prof, path) = (prof.unwrap_or_default(), path.unwrap_or_default());
                let psk = &sk_of[&path];
                let path_curves = sweep_path_curves(psk);
                // a sweep not merged into what it touches is a body of its own
                let apart = f.kind == "sweep" && pick(&format!("apart:{}", f.name)).and_then(Value::as_bool).unwrap_or(false);

                let op = if first || apart { "new_body" } else if f.kind == "sweepcut" { "cut" } else { "join" };
                let perp = if f.kind == "sweepcut" && !first { sweep_perp_profile(&sk_of[&prof], psk) } else { None };
                if let Some((origin, x_dir, y_dir, [cx, cy], rad, path_ids)) = perp {
                    // the path lies in the profile's plane, which SolidCraft's sweep refuses: sweep
                    // a synthetic profile square to the path at its start instead, and the native
                    // sweep computes the mitre exactly
                    let on_origin = cx.abs() < 1e-9 && cy.abs() < 1e-9;
                    let mut pts = vec![json!({"fixed": true, "id": "origin", "pos": [0.0, 0.0]})];
                    if !on_origin {
                        pts.push(json!({"fixed": false, "id": "p1", "pos": [cx, cy]}));
                    }
                    out.push(json!({"id": nid, "name": format!("{} profile", f.name), "type": "sketch", "suppressed": false,
                                    "plane": {"type": "custom", "plane": {"origin": origin, "x_dir": x_dir, "y_dir": y_dir}},
                                    "sketch": {"constraints": [], "points": pts,
                                               "curves": [{"c": if on_origin { 0 } else { 1 }, "construction": false, "id": "c1", "r": rad, "type": "circle"}]}}));
                    let prof_id = nid;
                    nid += 1;
                    out.push(json!({"id": nid, "name": f.name, "type": "sweep", "suppressed": false, "sketch": prof_id,
                                    "profiles": {"type": "curves", "loops": [["c1"]]},
                                    "path_sketch": ids[&path], "path": path_ids, "operation": op}));
                } else {
                    let lps = profile_loops(&sk_of[&prof]);
                    let profiles = if lps.is_empty() { json!({"type": "all"}) } else { json!({"type": "curves", "loops": lps}) };
                    let mut g = json!({"id": nid, "name": f.name, "type": "sweep", "suppressed": false, "sketch": ids[&prof],
                                       "profiles": profiles, "path_sketch": ids[&path], "path": path_curves, "operation": op});
                    if op == "new_body" {
                        g["body_names"] = json!([f.name]);
                    }
                    out.push(g);
                }
                first = false;
            }
            "move" => {
                // the part's body moved as SolidWorks moved it (rotation, then translation)
                let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).cloned());
                let rotation = f.rotation.unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
                let t = f.translate.unwrap_or([0.0; 3]);
                if (0..9).any(|k| (rotation[k] - if k % 4 == 0 { 1.0 } else { 0.0 }).abs() > 1e-9) {
                    out.push(json!({"id": nid, "name": f.name, "type": "move", "suppressed": false,
                        "bodies": body.map_or(vec![], |b| vec![b]),
                        "matrix": [rotation[0..3].iter().copied().chain([t[0]]).collect::<Vec<_>>(),
                                   rotation[3..6].iter().copied().chain([t[1]]).collect::<Vec<_>>(),
                                   rotation[6..9].iter().copied().chain([t[2]]).collect::<Vec<_>>(), [0.0, 0.0, 0.0, 1.0]]}));
                } else {
                    out.push(json!({"id": nid, "name": f.name, "type": "move", "suppressed": false,
                        "bodies": body.map_or(vec![], |b| vec![b]), "translate": t.map(|x| repr(round(x, 9)))}));
                }
            }
            "thicken" => {
                // a closed surface's volume taken out of (or added to) a solid: the surface sewn
                // into a solid, then combined with the one it works on (as the rebuild found them)
                let Some(got) = pick(&format!("thicken:{}", f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                out.push(json!({"id": nid, "name": format!("{} (stitch)", f.name), "type": "stitch", "suppressed": false,
                                "bodies": [got["tool"]], "tolerance": "0"}));
                nid += 1;
                out.push(json!({"id": nid, "name": f.name, "type": "combine", "suppressed": false, "target": got["target"],
                                "tools": [got["tool"]], "operation": got["op"], "keep_tools": false}));
            }
            "combine" => {
                // the bodies the rebuild found it takes, and how
                let Some(got) = pick(&format!("combine:{}", f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                out.push(json!({"id": nid, "name": f.name, "type": "combine", "suppressed": false, "target": got["target"],
                                "tools": got["tools"], "operation": got["op"], "keep_tools": false}));
            }
            "deletebody" => {
                // the bodies the rebuild found it removes (either search pick: `delete:` or
                // `deletebody:`)
                let Some(got) = pick(&format!("delete:{}", f.name)).or_else(|| pick(&format!("deletebody:{}", f.name))).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let bodies = if got.is_array() { got } else { json!([got]) };
                out.push(json!({"id": nid, "name": f.name, "type": "remove", "suppressed": false, "bodies": bodies}));
            }
            "scale" => {
                let Some(got) = pick(&format!("scale:{}", f.name)).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let bodies = pick(&format!("scalebodies:{}", f.name)).filter(|b| b.as_array().is_some_and(|b| !b.is_empty())).cloned().unwrap_or_else(|| {
                    let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).cloned());
                    json!(body.map_or(vec![], |b| vec![b]))
                });
                let [sx, sy, sz] = f.scale.unwrap_or([1.0; 3]);
                // (`factor` is read even where `factors` gives one for each axis)
                let mut g = json!({"id": nid, "name": f.name, "type": "scale", "suppressed": false,
                                   "bodies": bodies, "factor": "1", "origin": got});
                if (sx - sy).abs() < 1e-12 && (sx - sz).abs() < 1e-12 {
                    g["factor"] = json!(repr(sx));
                } else {
                    g["factors"] = json!([repr(sx), repr(sy), repr(sz)]);
                }
                out.push(g);
            }
            "dome" => {
                let Some(got) = pick(&format!("dome:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                // SolidCraft has no dome feature; it makes domes as a revolve of an arc: a quarter
                // profile on a plane through the face's axis, turned about it
                let v3 = |v: &Value| -> [f64; 3] { [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0)) };
                let (c, n, r) = (v3(&got[0]), v3(&got[1]), got[2].as_f64().unwrap_or(0.0));
                let h = f.dome_mm.unwrap_or(0.0);
                let u0 = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                let dt = u0[0] * n[0] + u0[1] * n[1] + u0[2] * n[2];
                let u = [u0[0] - dt * n[0], u0[1] - dt * n[1], u0[2] - dt * n[2]];
                let ln = (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]).sqrt();
                let u = [u[0] / ln, u[1] / ln, u[2] / ln];
                let big = (r * r + h * h) / (2.0 * h);
                out.push(json!({"id": nid, "name": format!("{} profile", f.name), "type": "sketch", "suppressed": false,
                    "plane": {"type": "custom", "plane": {"origin": c, "x_dir": u, "y_dir": n}},
                    "sketch": {"constraints": [], "curves": [
                        {"a": 0, "b": 1, "construction": false, "id": "l1", "type": "line"},
                        {"a": 1, "b": 2, "c": 3, "construction": false, "id": "a1", "type": "arc"},
                        {"a": 2, "b": 0, "construction": false, "id": "l2", "type": "line"}],
                      "points": [{"fixed": true, "id": "origin", "pos": [0.0, 0.0]}, {"fixed": false, "id": "rim", "pos": [r, 0.0]},
                                 {"fixed": false, "id": "apex", "pos": [0.0, h]}, {"fixed": false, "id": "ctr", "pos": [0.0, h - big]}],
                      "counters": {"a": 1, "c": 0, "k": 0, "l": 2}}}));
                nid += 1;
                out.push(json!({"id": nid, "name": f.name, "type": "revolve", "sketch": nid - 1, "suppressed": false,
                    "operation": "join", "profiles": {"type": "curves", "loops": [["l1", "a1", "l2"]]},
                    "axis": {"type": "sketch_line", "curve": "l2"}, "angle": "360", "convention": "sketch_normal"}));
            }
            "rib" => {
                // a wall from its sketch's open chain to the body. Its side of the sketch is
                // recorded (tried in the rebuild where it isn't); which way it fills, and whether
                // its ends run on, is chosen in the rebuild
                let got = pick(&format!("rib:{}", f.name)).and_then(Value::as_array).cloned();
                let flip = got.as_ref().and_then(|g| g.first()).and_then(Value::as_bool).unwrap_or(false);
                let extend = got.as_ref().and_then(|g| g.get(1)).and_then(Value::as_bool).unwrap_or(true);
                let tried = got.as_ref().and_then(|g| g.get(2)).and_then(Value::as_i64).map(|s| s as i32);
                let prof = f.profile.clone().unwrap_or_default();
                let sk = &sk_of[&prof];
                let how = match (&f.rib, sk.plane()) {
                    (Some(sides), Some(plane)) if tried.is_none() => ribs::wall_side(sides, f.thin_mm.unwrap_or(0.0), &plane, sk),
                    _ => Some(ribs::Wall::Across(tried.unwrap_or(0))),
                };
                let Some(how) = how else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let mut chain = if f.rib_walls.is_empty() { ribs::open_chain(sk).unwrap_or_default() } else { f.rib_walls.clone() };
                let (pname, mut sid) = (param_name(&f.name, "D1"), ids[&prof]);
                if let ribs::Wall::Across(side @ (1 | -1)) | ribs::Wall::Along(side @ (1 | -1)) = how {
                    // SolidCraft's wall is always midway: its sketch stands half the thickness off,
                    // or its contour does within the sketch (a copy of it where another feature
                    // uses the sketch too)
                    let mut n = out.iter().position(|g| g["id"] == json!(sid)).unwrap();
                    if feats.iter().enumerate().any(|(k, g)| k != fi && (g.profile.as_ref() == Some(&prof) || g.path.as_ref() == Some(&prof))) {
                        let mut copy = out[n].clone();
                        copy["id"] = json!(nid);
                        copy["name"] = json!(format!("{} profile", f.name));
                        out.push(copy);
                        (n, sid) = (out.len() - 1, nid);
                        nid += 1;
                    }
                    if matches!(how, ribs::Wall::Along(_)) {
                        let half = f.thin_mm.unwrap_or(0.0) / 2.0;
                        let Some(set_over) = ribs::write_beside(&mut out[n]["sketch"], &chain, side, half, &format!("{pname}_half"), &format!("r{nid}_")) else {
                            return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                        };
                        chain = set_over;
                    } else {
                        let base = out[n]["plane"].clone();
                        out[n]["plane"] = json!({"type": "offset", "base": base, "distance": format!("{}{pname} / 2", if side < 0 { "-" } else { "" })});
                    }
                }
                let mut g = json!({"id": nid, "name": f.name, "type": "rib", "sketch": sid, "suppressed": false,
                    "curves": chain, "thickness": pname, "whole_curves": true});
                if matches!(how, ribs::Wall::Along(_)) {
                    g["normal"] = json!(true);
                }
                if !f.rib_walls.is_empty() {
                    g["web"] = json!(true);   // separate lines, one wall each
                }
                if flip {
                    g["flip"] = json!(true);
                }
                if extend {
                    g["extend"] = json!(true);
                }
                if f.draft_deg.is_some() {
                    let lean = got.as_ref().and_then(|g| g.get(3)).and_then(Value::as_bool).unwrap_or(false);
                    g["draft"] = json!(format!("{}{}", if lean { "-" } else { "" }, param_name(&f.name, "D3")));
                    // SolidWorks sizes a drafted wall at its sketch line, SolidCraft midway between
                    // the contour's ends: an in-plane wall is widened by what the draft takes over that rise
                    if matches!(how, ribs::Wall::Across(0)) {
                        let h = out.iter().find(|x| x["id"] == json!(sid)).map_or(0.0, |x| ribs::rise(&x["sketch"], &chain));
                        if h > 0.0 {
                            let (sign, wide) = (if lean { '-' } else { '+' }, (2.0 * h * 1e9).round() / 1e9);
                            g["thickness"] = json!(format!("{pname} {sign} {wide} mm * tan({})", param_name(&f.name, "D3")));
                        }
                    }
                }
                out.push(g);
            }
            "pattern" => {
                let Some(got) = pick(&format!("pattern:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let moves = row_moves(&got[0]);
                let mut pattern = got[0].clone();
                let path_curves = pattern.get("path_curves").and_then(Value::as_array).cloned();
                if let Some(obj) = pattern.as_object_mut() { obj.remove("path_curves"); }
                let mut g = json!({"id": nid, "name": f.name, "type": "pattern", "suppressed": false, "features": [], "pattern": pattern});
                if got[0]["type"] == "path" {
                    // (the sketch its record names, and the tested connected component)
                    if let Some(path) = f.path.as_ref() {
                        if !out.iter().any(|x| x["name"] == json!(path) && x["type"] == "sketch") {
                            if let Some(mut psk) = sk_of.get(path).cloned().or_else(|| feats.iter().find(|x| x.name == *path).and_then(|x| x.sketch.clone())) {
                                psk.choice = planes.get(path).copied().unwrap_or(psk.choice);
                                let path_feature = sketch_feature(&mut psk, nid, constraints);
                                out.push(path_feature);
                                ids.insert(path.clone(), nid);
                                sk_of.insert(path.clone(), psk);
                                path_sketches_emitted.insert(path.clone());
                                nid += 1;
                            }
                        }
                        if let Some(path_id) = out.iter().find(|x| x["name"] == json!(path) && x["type"] == "sketch").and_then(|x| x["id"].as_i64()) {
                            g["pattern"]["path_sketch"] = json!(path_id);
                            let curves = path_curves.unwrap_or_else(|| connected_curve_chains(&sk_of[path]).into_iter().next().unwrap_or_default().into_iter().map(Value::String).collect());
                            g["pattern"]["path"] = json!(curves);
                        }
                    }
                }
                let put = repeat_sheet(&mut out, &mut ids, &mut sk_of, &mut copies, &mut repeats, &mut nid, &g, &got[1], &moves, &idle(&f.name));
                let mut feats_ids = repeated_by_solidcraft(&out, &got[1], put.as_deref());
                // (the rounds among them on their own, after the pattern: one for each copy, as
                // SolidCraft fails on all of them at once)
                let mut rounds: Vec<Value> = Vec::new();
                let how = pick(&format!("rounds:{}", f.name)).and_then(Value::as_str);
                if how.is_some() {
                    rounds = out.iter().filter(|x| feats_ids.contains(&x["id"]) && matches!(x["type"].as_str(), Some("fillet" | "chamfer"))).cloned().collect();
                    feats_ids.retain(|id| !rounds.iter().any(|x| x["id"] == *id));
                }
                if put.is_none() || !feats_ids.is_empty() {
                    g["id"] = json!(nid);
                    g["features"] = json!(feats_ids);
                    let rows = if pick(&format!("split:{}", f.name)).is_some() { both_rows(&g, nid + 1) } else { None };
                    if let Some(rows) = rows {
                        nid += 1;
                        out.extend(rows);
                    } else {
                        out.push(g);
                    }
                }
                for x in rounds.into_iter().filter(|_| how != Some("none")) {
                    let mut seen: Vec<[f64; 3]> = vec![[0.0; 3]];
                    for mv in &moves {
                        let by = mv.point([0.0; 3]);
                        if seen.iter().any(|s| (0..3).all(|k| (s[k] - by[k]).abs() < 1e-6)) {
                            continue;
                        }
                        seen.push(by);
                        nid += 1;
                        let mut c = x.clone();
                        c["id"] = json!(nid);
                        let n = if seen.len() == 2 { String::new() } else { format!(" {}", seen.len() - 1) };
                        c["name"] = json!(format!("{} {}{n}", x["name"].as_str().unwrap_or(""), f.name));
                        c["edges"] = json!(x["edges"].as_array().map_or(vec![], |e| e.iter().map(|p| mv.point(v3_of(p))).collect::<Vec<_>>()));
                        c["edge_names"] = json!([]);
                        out.push(c);
                    }
                }
            }
            "thread" => {
                let Some(got) = pick(&format!("thread:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let t = &f.thread;
                let num = |k: &str| t.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                let mut g = json!({"id": nid, "name": f.name, "type": "thread", "suppressed": false, "face": got[0], "from": got[1],
                                   "designation": format!("M{}x{}", g(num("diameter")), g(num("pitch")))});
                if let Some(l) = t.get("length").and_then(Value::as_f64) {
                    g["length"] = json!(repr(l));
                }
                g["modeled"] = json!(true);
                g["continuous_flanks"] = json!(true);
                if let Some(hand) = got.get(2).and_then(Value::as_str) {
                    match crate::thread_profiles::profile(feats, f).filter(|_| got.get(3).is_some()) {
                        Some(form) => {
                            form.write(&mut g, num("diameter"), hand);
                            g["_source_profile_bore"] = json!(true);
                        }
                        None => g["_source_profile_hand"] = json!(hand),
                    }
                }
                out.push(g);
            }
            "mirror" => {
                let Some(got) = pick(&format!("mirror:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let (plane, what) = (&got[0], &got[1]);
                let (x, y) = (v3_of(&plane["x_dir"]), v3_of(&plane["y_dir"]));
                let mv = Move::Mirror(v3_of(&plane["origin"]), [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]]);
                let mut g = json!({"id": nid, "name": f.name, "type": "mirror", "suppressed": false, "plane": {"type": "custom", "plane": plane}});
                let put = repeat_sheet(&mut out, &mut ids, &mut sk_of, &mut copies, &mut repeats, &mut nid, &g, what, &[mv], &idle(&f.name));
                g["id"] = json!(nid);
                if what.as_str() == Some("body") {
                    let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).cloned());
                    g["features"] = json!([]);
                    g["bodies"] = json!(body.map_or(vec![], |b| vec![b]));
                    g["combine"] = json!(true);
                } else {
                    g["features"] = json!(repeated_by_solidcraft(&out, what, put.as_deref()));
                }
                if put.is_none() || g["features"].as_array().is_some_and(|a| !a.is_empty()) {
                    out.push(g);
                }
            }
            "split" => {
                let Some(got) = pick(&format!("split:{}", f.name)).and_then(Value::as_array).cloned() else {
                    return pending(name, feats, planes, choices, constraints, &selected, &face_of, loose_curves(out, &ids, &sk_of), nid, &feats[fi].name.clone());
                };
                let (tool, keep) = (&got[0], got[1].as_i64());
                // (the search names the body where the part has several)
                let body = got.get(2).and_then(Value::as_str).map(str::to_string)
                    .or_else(|| out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).and_then(Value::as_str).map(str::to_string))).unwrap_or_default();
                let mut g = json!({"id": nid, "name": f.name, "type": "split", "suppressed": false, "body": body,
                                   "plane": {"type": "origin", "name": "XY"}});
                if let Some(line) = tool.get("line") {
                    g["sketch"] = json!(ids[f.profile.as_deref().unwrap_or("")]);
                    g["line"] = line.clone();
                    if let Some(curves) = tool.get("curves") { g["curves"] = curves.clone(); }
                } else if let Some(face) = tool.get("tool") {
                    g["tool"] = face.clone();
                } else {
                    g["plane"] = json!({"type": "custom", "plane": tool["plane"]});
                }
                let mut body = body;
                if let Some(then) = tool.get("then") {
                    // the first of two separate lines: its other piece removed, the second line
                    // then splitting the piece left
                    let k = tool["first_keep"].as_i64().unwrap_or(0);
                    let other = format!("{body} (1)");
                    let (left, gone) = if k == 0 { (body, other) } else { (other, body) };
                    g["name"] = json!(format!("{} (first line)", f.name));
                    let mut second = g.clone();
                    out.push(g);
                    nid += 1;
                    out.push(json!({"id": nid, "name": format!("{} (first removed)", f.name), "type": "remove", "suppressed": false, "bodies": [gone]}));
                    nid += 1;
                    second["id"] = json!(nid);
                    second["name"] = json!(f.name);
                    second["body"] = json!(left);
                    second["line"] = then.clone();
                    body = left;
                    g = second;
                }
                out.push(g);
                if let Some(k) = keep {
                    // the other piece removed (SolidCraft names it "<body> (1)")
                    nid += 1;
                    let gone = if k == 0 { format!("{body} (1)") } else { body.clone() };
                    out.push(json!({"id": nid, "name": format!("{} (removed)", f.name), "type": "remove", "suppressed": false, "bodies": [gone]}));
                }
            }
            "surfcut" => {
                // the cutting sheets imported (the first under the boundary surface's name where
                // it made it), the solid split by each in turn; the pieces all stay — the delete
                // body feature after it removes what SolidWorks removed
                let imp_nm = feats[..fi].iter().rev().find(|x| x.cls == "moNetBlend_c").map(|x| x.name.clone()).unwrap_or_else(|| format!("{} surface", f.name));
                let body = out.iter().find_map(|x| x.get("body_names").and_then(|b| b.get(0)).and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
                for (k, (txt, pt)) in f.sheets.iter().enumerate() {
                    let nm_k = if k == 0 { imp_nm.clone() } else { format!("{} ({})", imp_nm, k + 1) };
                    out.push(json!({"id": nid, "name": nm_k, "type": "import", "suppressed": false, "file": format!("{nm_k}.step"), "step": txt}));
                    nid += 1;
                    let sp_name = if k == 0 { f.name.clone() } else { format!("{} ({})", f.name, k + 1) };
                    out.push(json!({"id": nid, "name": sp_name, "type": "split", "suppressed": false, "body": body,
                                    "plane": {"type": "origin", "name": "XY"}, "tool": {"body": nm_k, "point": pt}}));
                    nid += 1;
                }
                nid -= 1; // the shared increment below counts the last one
            }
            "hole" => {
                let (through, flip) = match pick(&format!("hole:{}", f.name)).and_then(Value::as_array) {
                    Some(a) => (a[0].as_bool().unwrap_or(false), a[1].as_bool().unwrap_or(false)),
                    None => (false, false),
                };
                let h = &f.hole;
                let deg = |v: Option<&Value>, dflt: &str| v.map_or(dflt.to_string(), crate::pyfmt::str_num);
                if !f.points3d.is_empty() {
                    // one SolidCraft hole per 3D placement point (the face isn't a sketch plane),
                    // each on the axis the part's own solid gives it (hole_point_axes)
                    for (k, (pt, a)) in f.hole_axes.iter().enumerate() {
                        let mut g = json!({"id": nid, "name": if k == 0 { f.name.clone() } else { format!("{} ({})", f.name, k + 1) },
                                           "type": "hole", "suppressed": false, "diameter": param_name(&f.name, "diameter"),
                                           "direction": if flip { a.map(|c| -c) } else { *a },
                                           "position": pt.map(|c| c * 1000.0)});
                        if h.contains_key("depth") && !through {
                            g["depth"] = json!(param_name(&f.name, "depth"));
                        }
                        if h.contains_key("cs_diameter") {
                            g["hole"] = json!({"type": "countersink", "cs_diameter": param_name(&f.name, "cs_diameter"),
                                               "cs_angle": format!("{} deg", deg(h.get("cs_angle"), "90"))});
                        } else if h.contains_key("cb_diameter") {
                            g["hole"] = json!({"type": "counterbore", "cb_diameter": param_name(&f.name, "cb_diameter"),
                                               "cb_depth": param_name(&f.name, "cb_depth")});
                        }
                        if h.contains_key("tip_angle") && g.get("depth").is_some() {
                            if g.get("hole").is_none() {
                                g["hole"] = json!({"type": "drilled"});
                            }
                            g["hole"]["tip_angle"] = json!(format!("{} deg", deg(h.get("tip_angle"), "")));
                        }
                        out.push(g);
                        nid += 1;
                    }
                    if Some(feats[fi].name.as_str()) == upto {
                        break;
                    }
                    continue;
                }
                let prof = f.profile.clone().unwrap_or_default();
                let sk = &sk_of[&prof];
                let ([px, py, nrm], t) = sk.plane().unwrap();
                let mut pids: Vec<u32> = sk.points.keys().copied().collect();
                pids.sort();
                pids.retain(|q| !(*q == 1 && sk.points[q].0.abs().max(sk.points[q].1.abs()) < 1e-12));
                // the hole points are the sketch's own points, not the ends or centres of curves
                let on_curve: HashSet<u32> = sk.lines.iter().flat_map(|l| [l.0, l.1]).chain(sk.arcs.iter().flat_map(|a| [a.0, a.1, a.2])).chain(sk.circles.iter().map(|c| c.0)).collect();
                let own: Vec<u32> = pids.iter().copied().filter(|q| !on_curve.contains(q)).collect();
                if !own.is_empty() {
                    pids = own;
                }
                let mut at_origin = None;
                if let Some(chosen) = pick(&format!("holepts:{}", f.name)).and_then(Value::as_array) {
                    let ch: Vec<u32> = chosen.iter().filter_map(|x| x.as_u64().map(|v| v as u32)).collect();
                    let sel: Vec<u32> = pids.iter().copied().filter(|q| ch.contains(q)).collect();
                    if !sel.is_empty() {
                        pids = sel;
                    }
                    if !ch.is_empty() && ch.iter().all(|q| sk.placed_points.contains(q)) {
                        // the record marks these as the user's points, so all are drilled, wherever they lie
                        let origin = sk.origin_point();
                        at_origin = Some(origin.is_some_and(|q| ch.contains(&q)));
                        pids = ch.into_iter().filter(|q| Some(*q) != origin).collect();
                        pids.sort();
                    }
                }
                // a point at the sketch's origin (a hole on a part's axis): SolidCraft's fixed origin point
                let at_origin = at_origin.unwrap_or(pids.is_empty() && sk.points.contains_key(&1));
                // (its sketch moved in its plane, mm: see the sketch's)
                let mv = pick(&format!("shift:{prof}")).and_then(Value::as_array).map_or((0.0, 0.0), |s| (s[0].as_f64().unwrap_or(0.0), s[1].as_f64().unwrap_or(0.0)));
                let position: Value = if let Some(q) = pids.first() {
                    let (u, v) = sk.points[q];
                    json!((0..3).map(|k| t[k] * 1000.0 + (u * 1000.0 + mv.0) * px[k] + (v * 1000.0 + mv.1) * py[k]).collect::<Vec<f64>>())
                } else if at_origin {
                    json!((0..3).map(|k| t[k] * 1000.0).collect::<Vec<f64>>())
                } else {
                    json!([0, 0, 0])
                };
                let mut hole_ids: Vec<String> = pids.iter().map(|q| format!("p{q}")).collect();
                if at_origin {
                    hole_ids.push("origin".into());
                }
                let mut points = json!({"sketch": ids[&prof], "ids": hole_ids});
                if flip {
                    points["flip"] = json!(true);
                }
                let mut direction = json!([-nrm[0], -nrm[1], -nrm[2]]);
                // one point of a 3D sketch: a single hole, drilled into the face the point is on
                if let Some(ax) = pick(&format!("holedir:{}", f.name)).filter(|_| pids.len() == 1) {
                    points["single"] = json!(true);
                    direction = ax.clone();
                }
                let mut g = json!({"id": nid, "name": f.name, "type": "hole", "suppressed": false,
                                   "diameter": param_name(&f.name, "diameter"), "direction": direction,
                                   "position": position, "points": points});
                if h.contains_key("depth") && !through {
                    g["depth"] = json!(param_name(&f.name, "depth"));
                }
                if h.contains_key("cs_diameter") {
                    g["hole"] = json!({"type": "countersink", "cs_diameter": param_name(&f.name, "cs_diameter"),
                                       "cs_angle": format!("{} deg", deg(h.get("cs_angle"), "90"))});
                } else if h.contains_key("cb_diameter") {
                    g["hole"] = json!({"type": "counterbore", "cb_diameter": param_name(&f.name, "cb_diameter"),
                                       "cb_depth": param_name(&f.name, "cb_depth")});
                }
                if h.contains_key("tip_angle") && g.get("depth").is_some() {
                    if g.get("hole").is_none() {
                        g["hole"] = json!({"type": "drilled"});
                    }
                    g["hole"]["tip_angle"] = json!(format!("{} deg", deg(h.get("tip_angle"), "")));
                }
                out.push(g);
            }
            "sheetbase" | "sheettab" => {
                let prof = f.profile.clone().unwrap_or_default();
                let Some(sk) = sk_of.get(&prof) else {
                    nid += 1;
                    continue;
                };
                let lps = profile_loops(sk);
                // how the search placed it: [extent, orientation] for a contour, [flip] for a plate
                let how: Vec<Value> = pick(&format!("sheet:{}", f.name)).and_then(Value::as_array).cloned().unwrap_or_default();
                let mut g = json!({"id": nid, "name": f.name, "suppressed": false, "sketch": ids[&prof]});
                if f.kind == "sheettab" && how.first().and_then(Value::as_str) == Some("split") && lps.len() > 1 {
                    // its outlines on faces of their own (SolidCraft takes a tab's outlines to one
                    // face): a tab for each
                    for (k, lp) in lps.iter().enumerate() {
                        if k > 0 {
                            nid += 1;
                        }
                        let nm = if k == 0 { f.name.clone() } else { format!("{} ({})", f.name, k + 1) };
                        out.push(json!({"id": nid, "name": nm, "suppressed": false, "sketch": ids[&prof], "type": "sheet_tab",
                                        "profiles": {"type": "curves", "loops": [lp]}}));
                    }
                    first = false;
                    nid += 1;
                    if Some(f.name.as_str()) == upto {
                        break;
                    }
                    continue;
                } else if let (Some(way), true) = (&block, f.kind == "sheettab") {
                    let thick = feats.iter().find(|x| x.kind == "sheetrule").and_then(|x| x.thin_mm).unwrap_or(1.0);
                    g["type"] = json!("extrude");
                    g["operation"] = json!("join");
                    g["profiles"] = json!({"type": "curves", "loops": lps});
                    g["extent"] = json!({"convention": "total_distance", "direction": way, "distance": repr(round(thick, 9))});
                } else if f.kind == "sheettab" {
                    g["type"] = json!("sheet_tab");
                    g["profiles"] = json!({"type": "all"});
                } else if !lps.is_empty() {
                    g["type"] = json!("sheet_base");
                    // the loops read, or (where SolidCraft closes the sketch's profiles otherwise)
                    // every profile, nested ones as holes
                    g["profiles"] = if how.get(1).and_then(Value::as_str) == Some("all") {
                        json!({"type": "all"})
                    } else {
                        json!({"type": "curves", "loops": lps})
                    };
                    g["flip"] = json!(how.first().and_then(Value::as_bool).unwrap_or(false));
                    g["body_names"] = json!([f.name]);
                } else {
                    let mut cur: Vec<String> = (0..sk.lines.len()).filter(|n| !sk.construction.contains(n)).map(|n| format!("l{}", n + 1)).collect();
                    cur.extend((0..sk.arcs.len()).filter(|n| !construction_arc(sk, *n)).map(|n| format!("a{}", n + 1)));
                    let cur = main_chain(sk, cur);
                    let extent = how.first().and_then(Value::as_str).unwrap_or("symmetric");
                    let depth = f.depth_mm.unwrap_or(0.0);
                    let (dist, sym, rev) = match extent {
                        "symmetric" => (depth / 2.0, true, false),
                        "symmetric_each" => (depth, true, false),
                        "negative" => (depth, false, true),
                        _ => (depth, false, false),
                    };
                    g["type"] = json!("sheet_contour");
                    g["curves"] = json!(cur);
                    g["distance"] = json!(repr(round(dist, 9)));
                    g["symmetric"] = json!(sym);
                    g["reverse"] = json!(rev);
                    g["orientation"] = json!(how.get(1).and_then(Value::as_str).unwrap_or("side1"));
                    g["body_names"] = json!([f.name]);
                }
                out.push(g);
                first = false;
            }
            "import" => {
                // the body as it was imported, the features after it built on it
                let fm = &mut feats[fi];
                if fm.import_step.is_none() {
                    if let Some(body) = &fm.import_body {
                        fm.import_step = Some(crate::step::body_step(body, &fm.name).unwrap_or_default());
                    }
                }
                out.push(json!({"id": nid, "name": fm.name, "type": "import", "suppressed": false,
                                "file": format!("{}.step", fm.name), "step": fm.import_step.clone().unwrap_or_default()}));
                first = false;
            }
            "plane" => {
                let ([x, y, _n], t) = f.frame.unwrap();
                let base = json!({"type": "custom", "plane": {"origin": [t[0] * 1000.0, t[1] * 1000.0, t[2] * 1000.0], "x_dir": x, "y_dir": y}});
                out.push(json!({"id": nid, "name": f.name, "type": "construction_plane", "suppressed": false,
                                "plane": {"type": "offset", "base": base, "distance": "0"}}));
            }
            _ => {}
        }
        nid += 1;
        if Some(feats[fi].name.as_str()) == upto {
            break;
        }
    }
    if let Some(at) = early {
        before_solid(&mut out, &mut copies, at);
    }
    // the features after a solid copy name it where they name the body it was made of
    for (from, body, copy) in &copies {
        for v in out.iter_mut().skip(*from) {
            rename_body(v, body, copy);
        }
    }
    design_tail(name, feats, loose_curves(out, &ids, &sk_of), nid)
}

/// The features from `at` on, and the sketches they are drawn on, moved ahead of the last solid copy
/// of the sheet.
fn before_solid(out: &mut Vec<Value>, copies: &mut [(usize, String, String)], at: usize) {
    let Some(to) = out[..at.min(out.len())].iter().rposition(|g| g["type"].as_str() == Some("box") && g["name"].as_str().is_some_and(|n| n.ends_with(" (solid)"))) else { return };
    let moved: Vec<Value> = out.drain(at..).collect();
    let drawn: Vec<i64> = moved.iter().filter_map(|g| g["sketch"].as_i64()).collect();
    let mut first: Vec<Value> = Vec::new();
    for k in (to..out.len()).rev() {
        if out[k]["id"].as_i64().is_some_and(|id| drawn.contains(&id)) {
            first.insert(0, out.remove(k));
        }
    }
    first.extend(moved);
    for c in copies.iter_mut().filter(|c| c.0 > to) {
        c.0 += first.len();
    }
    out.splice(to..to, first);
}

/// Where a mirror or a pattern puts what it copies.
#[derive(Clone, Copy, Debug)]
enum Move {
    /// Mirrored about the plane through this point with this normal.
    Mirror([f64; 3], [f64; 3]),
    /// Moved by this.
    Shift([f64; 3]),
}

impl Move {
    fn dir(&self, v: [f64; 3]) -> [f64; 3] {
        match self {
            Move::Mirror(_, n) => {
                let d: f64 = (0..3).map(|k| v[k] * n[k]).sum();
                [0, 1, 2].map(|k| v[k] - 2.0 * d * n[k])
            }
            Move::Shift(_) => v,
        }
    }
    fn point(&self, p: [f64; 3]) -> [f64; 3] {
        match self {
            Move::Mirror(o, _) => {
                let v = self.dir([0, 1, 2].map(|k| p[k] - o[k]));
                [0, 1, 2].map(|k| o[k] + v[k])
            }
            Move::Shift(s) => [0, 1, 2].map(|k| p[k] + s[k]),
        }
    }
}

/// The moves to each copy of a row or grid (the seed itself left out).
fn row_moves(pattern: &Value) -> Vec<Move> {
    let num = |k: &str| pattern[k].as_str().and_then(|s| s.parse::<f64>().ok());
    if pattern["type"].as_str() != Some("rectangular") {
        return vec![];
    }
    let (Some(n1), Some(s1)) = (num("count1"), num("spacing1")) else { return vec![] };
    let (n2, s2) = (num("count2").unwrap_or(1.0), num("spacing2").unwrap_or(0.0));
    let (a, b) = (v3_of(&pattern["dir1"]), if pattern["dir2"].is_array() { v3_of(&pattern["dir2"]) } else { [0.0; 3] });
    let skipped = skipped_steps(pattern);
    let mut out = Vec::new();
    for j in 0..n2.max(1.0) as i64 {
        for i in 0..n1.max(1.0) as i64 {
            if i + j > 0 && !skipped.contains(&(i, j)) {
                out.push(Move::Shift([0, 1, 2].map(|k| i as f64 * s1 * a[k] + j as f64 * s2 * b[k])));
            }
        }
    }
    out
}

/// The copies a pattern leaves out, as its steps along each direction (SolidCraft's `skip`: each
/// `[[0, i, j]]`).
fn skipped_steps(pattern: &Value) -> Vec<(i64, i64)> {
    pattern["skip"].as_array().into_iter().flatten().filter_map(|s| s.get(0).and_then(Value::as_array)).filter_map(|s| Some((s.get(1)?.as_i64()?, s.get(2)?.as_i64()?))).collect()
}

/// Where a row or grid puts its copies (microns, in order), the same for every way of writing it:
/// both its directions swapped, or a row both ways begun at its other side. None for another.
pub(crate) fn copies_at(pattern: &Value) -> Option<Vec<[i64; 3]>> {
    let mut at: Vec<[i64; 3]> = row_moves(pattern).iter().map(|m| m.point([0.0; 3]).map(|x| (x * 1000.0).round() as i64)).collect();
    at.sort();
    at.dedup();
    (!at.is_empty()).then_some(at)
}

/// Feature types SolidCraft's own mirror and pattern don't take ("cannot be patterned or mirrored
/// yet"), that a copy of them moved does as well.
const COPIED: &[&str] = &["sheet_tab", "sheet_flange"];

/// The features named, for SolidCraft's mirror or pattern: where those it doesn't take are put down
/// as copies, without them and without those `put` says are repeated already. A row both ways put
/// down as two (`both_rows`) is both.
fn repeated_by_solidcraft(out: &[Value], what: &Value, put: Option<&[i64]>) -> Vec<Value> {
    let bn: HashMap<&str, &Value> = out.iter().map(|x| (x["name"].as_str().unwrap_or(""), x)).collect();
    what.as_array().map_or(vec![], |w| {
        w.iter().filter_map(Value::as_str).flat_map(|n| [bn.get(n), bn.get(format!("{n} (back)").as_str())]).flatten().filter(|g| put.is_none_or(|p| !COPIED.contains(&g["type"].as_str().unwrap_or("")) && !p.contains(&g["id"].as_i64().unwrap_or(0)))).map(|g| g["id"].clone()).collect()
    })
}

/// A row both ways from its seed as two rows, the second numbered `id`: as one grid, SolidCraft
/// makes copies that fall on each other and on the seed, and its cuts can fail on them.
fn both_rows(g: &Value, id: i64) -> Option<[Value; 2]> {
    let p = &g["pattern"];
    if !p["dir2"].is_array() {
        return None;
    }
    // (each row with the copies left out along it)
    let skipped = skipped_steps(p);
    let row = |dir: &str, count: &str, spacing: &str, second: bool| {
        let mut r = json!({"type": "rectangular", "dir1": p[dir], "count1": p[count], "spacing1": p[spacing]});
        let skip: Vec<Value> = skipped.iter().filter(|(i, j)| if second { *i == 0 && *j > 0 } else { *j == 0 && *i > 0 }).map(|(i, j)| json!([[0, i.max(j), 0]])).collect();
        if !skip.is_empty() {
            r["skip"] = json!(skip);
        }
        r
    };
    let (mut one, mut back) = (g.clone(), g.clone());
    one["pattern"] = row("dir1", "count1", "spacing1", false);
    back["pattern"] = row("dir2", "count2", "spacing2", true);
    back["id"] = json!(id);
    back["name"] = json!(format!("{} (back)", g["name"].as_str().unwrap_or("")));
    Some([one, back])
}

/// Puts down a copy of every tab and edge flange among the features `what` names, for each of
/// `moves`: a tab as the same outline on its sketch's plane moved, a flange at its edges moved.
/// A copy goes last, or, where its original was built before a cut on a solid copy of the sheet,
/// just before that (the solid takes no tab). Those numbered in `idle` are left out. The
/// features among them built before the first tab or flange (a cut that makes room for it) are
/// repeated before the copies, by SolidCraft's own, as `own` says (its mirror or pattern). Returns
/// those, or None where there was nothing to copy.
#[allow(clippy::too_many_arguments)]
fn repeat_sheet(out: &mut Vec<Value>, ids: &mut HashMap<String, i64>, sk_of: &mut HashMap<String, Sketch>, copies: &mut [(usize, String, String)], repeats: &mut HashMap<String, Vec<i64>>, nid: &mut i64, own: &Value, what: &Value, moves: &[Move], idle: &[i64]) -> Option<Vec<i64>> {
    let name = own["name"].as_str().unwrap_or("");
    let mut from: Vec<i64> = Vec::new();
    for s in what.as_array().into_iter().flatten().filter_map(Value::as_str) {
        // (a feature put down as several has the others numbered: `Tab1 (2)`)
        let more = format!("{s} (");
        from.extend(out.iter().filter(|g| COPIED.contains(&g["type"].as_str().unwrap_or("")) && g["name"].as_str().is_some_and(|n| n == s || (n.starts_with(&more) && n[more.len()..].trim_end_matches(')').parse::<u32>().is_ok()))).filter_map(|g| g["id"].as_i64()));
        from.extend(repeats.get(s).into_iter().flatten());
    }
    if from.is_empty() || moves.is_empty() {
        return None;
    }
    // where an original's copy goes
    let place = |out: &[Value], at: usize| out[at..].iter().position(|g| g["type"].as_str() == Some("box") && g["name"].as_str().is_some_and(|n| n.ends_with(" (solid)"))).map_or(out.len(), |k| at + k);
    let mut before: Vec<i64> = Vec::new();
    if let Some(at) = from.iter().filter_map(|id| out.iter().position(|g| g["id"].as_i64() == Some(*id))).min() {
        before = repeated_by_solidcraft(&out[..at], what, Some(&[])).iter().filter_map(Value::as_i64).collect();
        if !before.is_empty() {
            let mut g = own.clone();
            g["id"] = json!(*nid);
            g["name"] = json!(format!("{name} (before)"));
            g["features"] = json!(before);
            *nid += 1;
            let to = place(out, at);
            for c in copies.iter_mut().filter(|c| c.0 > to) {
                c.0 += 1;
            }
            out.insert(to, g);
        }
    }
    let mut put: Vec<i64> = Vec::new();
    for (m, mv) in moves.iter().enumerate() {
        // what each original's copy is, for a flange standing on a copied tab
        let mut now: Vec<(i64, i64)> = Vec::new();
        for &id in &from {
            let Some(at) = out.iter().position(|g| g["id"].as_i64() == Some(id)) else { continue };
            let mut g = out[at].clone();
            let num = *nid + if g["type"].as_str() == Some("sheet_tab") { 1 } else { 0 };
            if idle.contains(&num) {
                *nid = num + 1;
                continue;
            }
            let label = |n: &str| if m == 0 { format!("{n} {name}") } else { format!("{n} {name} {}", m + 1) };
            let mut new: Vec<Value> = Vec::new();
            if g["type"].as_str() == Some("sheet_tab") {
                let Some(sk) = out.iter().find(|x| x["id"] == g["sketch"]) else { continue };
                let mut sk = sk.clone();
                let old = sk["name"].as_str().unwrap_or("").to_string();
                let p = &mut sk["plane"]["plane"];
                p["origin"] = json!(mv.point(v3_of(&p["origin"])));
                p["x_dir"] = json!(mv.dir(v3_of(&p["x_dir"])));
                p["y_dir"] = json!(mv.dir(v3_of(&p["y_dir"])));
                sk["id"] = json!(*nid);
                sk["name"] = json!(label(&old));
                g["sketch"] = json!(*nid);
                if let Some(s) = sk_of.get(&old).cloned() {
                    sk_of.insert(label(&old), s);
                    ids.insert(label(&old), *nid);
                }
                now.push((out.iter().find(|x| x["name"] == json!(old)).and_then(|x| x["id"].as_i64()).unwrap_or(0), *nid));
                *nid += 1;
                new.push(sk);
            } else {
                g["edges"] = json!(g["edges"].as_array().map_or(vec![], |e| e.iter().map(|p| mv.point(v3_of(p))).collect::<Vec<_>>()));
                // (its edges named after the tab it stands on: after the tab's copy)
                let names: Vec<Option<String>> = g["edge_names"].as_array().map_or(vec![], |e| e.iter().map(|n| renumbered(n.as_str().unwrap_or(""), &now)).collect());
                g["edge_names"] = json!(names.into_iter().collect::<Option<Vec<String>>>().unwrap_or_default());
                if matches!(mv, Move::Mirror(..)) {
                    // walked the other way round, the edge starts where it ended
                    let o = g.as_object_mut().unwrap();
                    for (a, b) in [("start_setback", "end_setback"), ("start_extension", "end_extension")] {
                        let (x, y) = (o.remove(a), o.remove(b));
                        if let Some(y) = y {
                            o.insert(a.into(), y);
                        }
                        if let Some(x) = x {
                            o.insert(b.into(), x);
                        }
                    }
                }
            }
            g["name"] = json!(label(g["name"].as_str().unwrap_or("")));
            g["id"] = json!(*nid);
            now.push((id, *nid));
            put.push(*nid);
            *nid += 1;
            new.push(g);
            let to = place(out, at);
            for c in copies.iter_mut().filter(|c| c.0 > to) {
                c.0 += new.len();
            }
            out.splice(to..to, new);
        }
    }
    repeats.insert(name.to_string(), put);
    Some(before)
}

/// An edge's name with the features it is named after (`F12:…`) replaced as `now` says; None where
/// it names another.
fn renumbered(name: &str, now: &[(i64, i64)]) -> Option<String> {
    let mut out = String::new();
    let mut rest = name;
    let mut start = true;
    while let Some(c) = rest.chars().next() {
        let digits = rest[c.len_utf8()..].chars().take_while(char::is_ascii_digit).count();
        if c == 'F' && start && digits > 0 {
            let id: i64 = rest[1..1 + digits].parse().ok()?;
            out.push_str(&format!("F{}", now.iter().find(|x| x.0 == id)?.1));
            rest = &rest[1 + digits..];
            start = false;
        } else {
            out.push(c);
            start = !c.is_alphanumeric();
            rest = &rest[c.len_utf8()..];
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Every string in `v` that is `from` made `to` (a body's name, in a feature naming it).
fn rename_body(v: &mut Value, from: &str, to: &str) {
    match v {
        Value::String(s) if s == from => *s = to.to_string(),
        Value::Array(a) => a.iter_mut().for_each(|x| rename_body(x, from, to)),
        Value::Object(o) => o.iter_mut().filter(|(k, _)| k.as_str() != "name").for_each(|(_, x)| rename_body(x, from, to)),
        _ => {}
    }
}

/// `loose_curves_construction` on a design so far, at its end or where it stops for a pick (the
/// edges a fillet there could take are those of the solid built with it).
fn loose_curves(mut out: Vec<Value>, ids: &HashMap<String, i64>, sk_of: &HashMap<String, Sketch>) -> Vec<Value> {
    loose_curves_construction(&mut out, ids, sk_of);
    patterned_profiles(&mut out);
    out
}

/// An extrude of every circle of a sketch with a pattern, all apart, takes the sketch's drawn area
/// rather than the circles by name: more copies than there are now would not be among those.
fn patterned_profiles(out: &mut [Value]) {
    let whole: Vec<usize> = (0..out.len()).filter(|&n| {
        let g = &out[n];
        if g["type"] != "extrude" || g["profiles"]["type"] != "curves" { return false; }
        let Some(sk) = out.iter().find(|f| f["type"] == "sketch" && f["id"] == g["sketch"]).map(|f| &f["sketch"]) else { return false };
        if sk["patterns"].as_array().is_none_or(Vec::is_empty) { return false; }
        let drawn: Vec<&Value> = sk["curves"].as_array().into_iter().flatten().filter(|c| c["construction"] != true).collect();
        let mut loops: Vec<Vec<&str>> = g["profiles"]["loops"].as_array().into_iter().flatten()
            .map(|l| l.as_array().into_iter().flatten().filter_map(Value::as_str).collect()).collect();
        let mut own: Vec<Vec<&str>> = drawn.iter().filter_map(|c| c["id"].as_str().map(|id| vec![id])).collect();
        loops.sort();
        own.sort();
        if loops != own || drawn.iter().any(|c| c["type"] != "circle") { return false; }
        let rings: Vec<[f64; 3]> = drawn.iter().map(|c| {
            let at = &sk["points"][c["c"].as_u64().unwrap() as usize]["pos"];
            [&at[0], &at[1], &c["r"]].map(|v| v.as_f64().unwrap())
        }).collect();
        rings.iter().enumerate().all(|(n, a)| rings[..n].iter().all(|b| (a[0] - b[0]).hypot(a[1] - b[1]) > a[2] + b[2] + 1e-6))
    }).collect();
    for n in whole { out[n]["profiles"] = json!({"type": "drawn_material"}); }
}

/// Whether a path of segments runs both inside and outside a closed polygon (by points along it,
/// its ends left out: one that only touches the polygon doesn't cross it).
fn crosses(path: &[(f64, f64)], poly: &Poly) -> bool {
    let at: Vec<bool> = path
        .windows(2)
        .flat_map(|s| (0..32).map(move |i| {
            let t = (i as f64 + 0.5) / 32.0;
            (s[0].0 + (s[1].0 - s[0].0) * t, s[0].1 + (s[1].1 - s[0].1) * t)
        }))
        .map(|p| inside(p, poly))
        .collect();
    at.contains(&true) && at.contains(&false)
}

/// In a sketch only extrudes and base flanges from its loops use, a line or arc in no closed loop
/// that crosses a hole of the profile (a helper from a hole's centre to a side, say) is made
/// construction: SolidCraft (0.57 on) otherwise takes the loops it crosses for no holes. One that
/// stays inside a hole, or crosses only the profile's own loop, is left: SolidCraft builds with it.
fn loose_curves_construction(out: &mut [Value], ids: &HashMap<String, i64>, sk_of: &HashMap<String, Sketch>) {
    fn mentions(v: &Value, id: i64) -> bool {
        match v {
            Value::Object(m) => m.iter().any(|(k, x)| (k.contains("sketch") && x.as_i64() == Some(id)) || mentions(x, id)),
            Value::Array(a) => a.iter().any(|x| mentions(x, id)),
            _ => false,
        }
    }
    for (name, &id) in ids {
        let Some(sk) = sk_of.get(name) else { continue };
        let users: Vec<&Value> = out.iter().filter(|g| g["type"] != "sketch" && mentions(g, id)).collect();
        let from_loops = |g: &&Value| matches!(g["type"].as_str(), Some("extrude" | "sheet_base")) && g["profiles"]["type"] == "curves";
        if users.is_empty() || !users.iter().all(from_loops) {
            continue;
        }
        let named: BTreeSet<String> = users
            .iter()
            .flat_map(|g| g["profiles"]["loops"].as_array().into_iter().flatten())
            .flat_map(|lp| lp.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from))
            .collect();
        let all = loops(sk);
        // (and every curve a profile names: an open chain closed on a side, say)
        let used: BTreeSet<String> = all.iter().flat_map(|(c, _)| c.iter().cloned()).chain(named.iter().cloned()).collect();
        let holes: Vec<&Poly> = all.iter().filter(|(c, _)| !c.iter().any(|x| named.contains(x))).map(|(_, p)| p).collect();
        let path = |cid: &str| -> Option<Poly> {
            let n: usize = cid[1..].parse::<usize>().ok()?.checked_sub(1)?;
            match &cid[..1] {
                "l" => sk.lines.get(n).map(|&(a, b)| vec![sk.points[&a], sk.points[&b]]),
                "a" => sk.arcs.get(n).map(|_| arc_poly(sk, n)),
                _ => None,
            }
        };
        let through_hole = |cid: &str| path(cid).is_some_and(|pt| holes.iter().any(|h| crosses(&pt, h)));
        let Some(curves) = out.iter_mut().find(|g| g["type"] == "sketch" && g["id"] == id).and_then(|g| g["sketch"]["curves"].as_array_mut()) else { continue };
        for c in curves.iter_mut() {
            let cid = c["id"].as_str().unwrap_or("").to_string();
            if matches!(c["type"].as_str(), Some("line" | "arc")) && !used.contains(&cid) && through_hole(&cid) {
                c["construction"] = json!(true);
            }
        }
    }
}

#[cfg(test)]
mod loose_curves_tests {
    use super::*;

    #[test]
    fn a_line_through_a_hole_of_a_profile_is_construction() {
        // a square with a hole in it and a line from the hole's centre to the square's side
        let mut sk = Sketch::new("S1", 0);
        for (k, p) in [(1, (0.0, 0.0)), (2, (0.04, 0.0)), (3, (0.04, 0.04)), (4, (0.0, 0.04)), (5, (0.02, 0.02)), (6, (0.04, 0.02))] {
            sk.points.insert(k, p);
        }
        sk.lines.extend([(1, 2), (2, 3), (3, 4), (4, 1), (5, 6)]);
        sk.circles.push((5, 0.005));
        let curves = |n: usize| (1..=n).map(|k| json!({"id": format!("l{k}"), "type": "line", "construction": false})).chain([json!({"id": "c1", "type": "circle", "construction": false})]).collect::<Vec<_>>();
        let made = |sk: &Sketch, user: Value| {
            let mut out = vec![json!({"id": 1, "type": "sketch", "sketch": {"curves": curves(5)}}), user];
            loose_curves_construction(&mut out, &HashMap::from([("S1".to_string(), 1)]), &HashMap::from([("S1".to_string(), sk.clone())]));
            out[0]["sketch"]["curves"].as_array().unwrap().iter().filter(|c| c["construction"] == true).map(|c| c["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let extrude = json!({"id": 2, "type": "extrude", "sketch": 1, "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"]]}});
        assert_eq!(made(&sk, extrude.clone()), vec!["l5"]);
        // a sketch something else uses as well (an axis, a path) is left as it is
        let revolve = json!({"id": 2, "type": "revolve", "sketch": 1, "axis": "l5", "profiles": {"type": "curves", "loops": [["l1", "l2", "l3", "l4"]]}});
        assert!(made(&sk, revolve).is_empty());
        // a line that stays inside the hole is left: SolidCraft builds with it
        sk.points.insert(6, (0.022, 0.02));
        assert!(made(&sk, extrude).is_empty());
        // and so is one that crosses the circle the profile is made of
        sk.points.insert(6, (0.04, 0.02));
        let boss = json!({"id": 2, "type": "extrude", "sketch": 1, "profiles": {"type": "curves", "loops": [["c1"]]}});
        assert!(made(&sk, boss).is_empty());
    }
}

/// The part's sheet metal settings as the design's sheet metal rule, where it has any.
pub fn sheet_rules(feats: &[Feature]) -> Option<Value> {
    let f = feats.iter().find(|f| f.kind == "sheetrule")?;
    // (each value as read with the feature, else from its sheet metal rule record)
    let rec = f.rule.as_ref();
    // a part that bends by a bend table or deduction keeps no K-factor: the folded part doesn't
    // depend on it, only its flat pattern; SolidWorks' default (0.5) stands in
    let k = f.k_factor.or(rec.map(|r| r.k_factor)).unwrap_or(0.5);
    // a sharp bend (radius 0) SolidCraft takes as a tiny radius, as its own message says
    let radius = f.radius_mm.or(rec.map(|r| r.bend_radius)).unwrap_or(0.0).max(0.001);
    let thickness = f.thin_mm.or(rec.map(|r| r.thickness)).unwrap_or(1.0);
    let mut rule = json!({"name": f.name, "thickness": repr(round(thickness, 9)),
                          "bend_radius": repr(round(radius, 9)), "k_factor": repr(round(k, 9))});
    // the gap an edge flange's flanges leave where they meet at a corner (its D8; SolidCraft
    // keeps it as the rule's, for all corners: the first edge flange's that gives one)
    if let Some(g) = feats.iter().filter(|x| x.kind == "sheetedge").find_map(|x| x.hole.get("gap_mm").and_then(Value::as_f64)) {
        rule["gap"] = json!(repr(round(g, 9)));
        // and SolidWorks closes such a corner without cutting a relief there (the bends run on
        // to the corner; a relief there is a cut of its own): SolidCraft's tear, not its notch
        rule["corner_relief_shape"] = json!("tear");
    }
    Some(json!({"rules": [rule], "active": f.name}))
}

/// The extent of an extrude its feature ends at a point of an earlier sketch, following that point,
/// where the point is written and lies exactly at the depth found; None where not.
fn end_at_sketch_point(n: usize, feats: &[Feature], out: &[Value]) -> Option<Value> {
    let g = &out[n];
    let f = feats.iter().find(|f| g["name"] == f.name.as_str() && (f.kind == "boss" || f.kind == "cut"))?;
    let ext = g["extent"].as_object()?;
    let (sid, pid) = f.end_point.filter(|_| f.end_type == Some(3))?;
    let sign = match ext.get("direction")?.as_str()? { "positive" => 1.0, "negative" => -1.0, _ => return None };
    if ext.len() != 3 || !ext.contains_key("convention") {
        return None;
    }
    let depth: f64 = ext.get("distance")?.as_str()?.parse().ok()?;
    let sources: Vec<&Feature> = feats.iter().filter(|x| x.fid == sid && x.kind == "sketch").collect();
    let [source] = sources.as_slice() else { return None };
    let before = || out[..n].iter().filter(|x| x["type"] == "sketch" && x["plane"]["type"] == "custom");
    let mut named = before().filter(|x| x["name"] == source.name.as_str());
    let (source, None) = (named.next()?, named.next()) else { return None };
    let own = before().find(|x| x["id"] == g["sketch"])?;
    let id = format!("p{pid}");
    let point = source["sketch"]["points"].as_array()?.iter().find(|p| p["id"] == id.as_str())?;
    let v3 = |s: &Value, key: &str| -> Option<[f64; 3]> {
        let a = s["plane"]["plane"][key].as_array()?;
        Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
    };
    let (to, tx, ty) = (v3(source, "origin")?, v3(source, "x_dir")?, v3(source, "y_dir")?);
    let (start, x, y) = (v3(own, "origin")?, v3(own, "x_dir")?, v3(own, "y_dir")?);
    let (u, v) = (point["pos"][0].as_f64()?, point["pos"][1].as_f64()?);
    let at: [f64; 3] = std::array::from_fn(|k| to[k] + u * tx[k] + v * ty[k]);
    let normal = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    let run: f64 = (0..3).map(|k| (at[k] - start[k]) * normal[k]).sum();
    if (run - depth * sign).abs() > 1e-6 {
        return None;
    }
    let mut held = g["extent"].clone();
    held["distance"] = json!("0");
    held["to"] = json!(at.map(|v| round(v, 9) + 0.0));
    held["to_ref"] = json!({"type": "sketch_point", "sketch": source["id"], "point": id});
    Some(held)
}

/// The design from its features: the model parameters the sketches' dimensions, the extrudes'
/// depths and the fillets' radii drive.
pub fn design_tail(name: &str, feats: &[Feature], mut out: Vec<Value>, nid: i64) -> Value {
    let written: HashSet<String> = out.iter().map(|g| g["name"].as_str().unwrap_or("").to_string()).collect();
    let mut params: Vec<Value> = Vec::new();
    for f in feats.iter().filter(|f| f.kind == "sketch" && written.contains(&f.name)) {
        params.extend(f.sketch.as_ref().unwrap().params.iter().cloned());
    }
    // A shared sketch copy has the same dimensions as the original sketch.
    // Keep its named parameters and make them follow the original dimensions.
    let by_name: HashMap<String, Value> = params.iter().filter_map(|p|
        Some((p["name"].as_str()?.to_string(), p.clone()))).collect();
    for f in feats.iter().filter(|f| f.kind == "sketch" && written.contains(&f.name)) {
        let Some(how) = f.sketch.as_ref().and_then(|s| s.planes.first()).map(|p| p.1.as_str()) else { continue };
        let Some((source, _)) = how.strip_prefix("shared sketch: ").and_then(|s| s.split_once("'s ")) else { continue };
        let prefix = param_name(&f.name, "D1"); let prefix = &prefix[..prefix.len()-2];
        let base = param_name(source, "D1"); let base = &base[..base.len()-2];
        for p in &mut params {
            let Some(suffix) = p["name"].as_str().and_then(|n| n.strip_prefix(prefix)) else { continue };
            let Some(other) = by_name.get(&format!("{base}{suffix}")) else { continue };
            if p["expr"] == other["expr"] && p["unit"] == other["unit"] { p["expr"] = other["name"].clone(); }
        }
    }
    for f in feats.iter().filter(|f| (f.kind == "fillet" || f.kind == "chamfer") && !f.full_round && written.contains(&f.name)) {
        params.push(json!({"name": param_name(&f.name, "D1"), "expr": repr(round(f.radius_mm.unwrap_or(0.0), 9)), "model": true, "unit": "mm"}));
        let meeting = format!("{}{MEETING}", f.name);
        if out.iter().any(|g| g["name"].as_str().is_some_and(|n| n == f.name || n == meeting) && g.get("edge_radii").is_some()) {
            for (name, size) in &f.variable_radii_mm {
                params.push(json!({"name": param_name(&f.name, name), "expr": repr(round(*size, 9)), "model": true, "unit": "mm"}));
            }
        }
    }
    // (a draft's angle as its parameter only where it was written so: one placed by its pick's
    // faces writes it as it is)
    let by_param = |f: &Feature| out.iter().any(|g| g["name"].as_str() == Some(f.name.as_str()) && g["angle"].as_str() == Some(param_name(&f.name, "D1").as_str()));
    for f in feats.iter().filter(|f| f.kind == "draft" && written.contains(&f.name) && by_param(f)) {
        params.push(json!({"name": param_name(&f.name, "D1"), "expr": format!("{} deg", repr(round(f.draft_deg.unwrap_or(0.0), 9))), "model": true, "unit": "deg"}));
    }
    for f in feats.iter().filter(|f| f.kind == "moveface" && written.contains(&f.name)) {
        params.push(json!({"name": param_name(&f.name, "D1"), "expr": repr(round(f.move_mm.unwrap_or(0.0), 9)), "model": true, "unit": "mm"}));
    }
    for f in feats.iter().filter(|f| f.kind == "rib" && written.contains(&f.name)) {
        params.push(json!({"name": param_name(&f.name, "D1"), "expr": repr(round(f.thin_mm.unwrap_or(0.0), 9)), "model": true, "unit": "mm"}));
    }
    for f in feats.iter().filter(|f| f.kind == "rib" && written.contains(&f.name)) {
        if let Some(a) = f.draft_deg {
            params.push(json!({"name": param_name(&f.name, "D3"), "expr": format!("{} deg", repr(round(a, 9))), "model": true, "unit": "deg"}));
        }
    }
    for f in feats.iter().filter(|f| f.kind == "rib") {
        let half = format!("{}_half", param_name(&f.name, "D1"));
        let used = |g: &Value| g["sketch"].get("constraints").and_then(Value::as_array).is_some_and(|cons| cons.iter().any(|c| c["param"] == json!(half)));
        if out.iter().any(used) {
            params.push(json!({"name": half, "expr": format!("{} / 2", param_name(&f.name, "D1")), "model": true, "unit": "mm"}));
        }
    }
    for f in feats.iter().filter(|f| f.kind == "chamfer" && written.contains(&f.name)) {
        if let Some(d2) = f.chamfer_mm2 {
            params.push(json!({"name": param_name(&f.name, f.chamfer_dim2), "expr": repr(round(d2, 9)), "model": true, "unit": "mm"}));
        }
    }
    for f in feats.iter().filter(|f| f.kind == "hole" && written.contains(&f.name)) {
        for (k, v) in &f.hole {
            if ["diameter", "depth", "cs_diameter", "cb_diameter", "cb_depth"].contains(&k.as_str()) {
                params.push(json!({"name": param_name(&f.name, k), "expr": crate::pyfmt::str_num(v), "model": true, "unit": "mm"}));
            }
        }
    }
    for f in feats.iter().filter(|f| f.circle_mm.is_some()) {
        if out.iter().any(|g| g["name"] == f.name.as_str() && g["type"] == "sweep") {
            let pname = param_name(&f.name, f.thread.get("dim").and_then(Value::as_str).unwrap_or("D1"));
            params.push(json!({"name": pname, "expr": repr(round(f.circle_mm.unwrap(), 9)), "model": true, "unit": "mm"}));
        }
    }
    let shells: HashMap<&str, &Feature> = feats.iter().filter(|f| f.kind == "shell")
        .map(|f| (f.name.as_str(), f)).collect();
    for n in 0..out.len() {
        // A shell represented by a cylindrical cut has its own thickness parameter and
        // a radius and depth linked to the original boss dimensions.
        if out[n]["type"] == "extrude" {
            if let Some(shell) = out[n]["name"].as_str().and_then(|name| shells.get(name)) {
                if let Some((_, _, ps)) = crate::shell_cylinder::shell_cylinder(feats, &out[..n], shell, 0) {
                    params.extend(ps);
                    continue;
                }
            }
        }
        // each extrude's depth as a model parameter, named after SolidWorks' D1@<feature>
        if out[n].get("type").and_then(Value::as_str) != Some("extrude") {
            continue;
        }
        if let Some(held) = end_at_sketch_point(n, feats, &out) {
            out[n]["extent"] = held;    // it has no depth of its own
            continue;
        }
        let g = &mut out[n];
        let through = g["extent"].get("through_all").and_then(Value::as_bool).unwrap_or(false);
        if g.get("extent").is_some_and(|e| e.is_object()) && !through {
            let pname = param_name(g["name"].as_str().unwrap_or(""), "D1");
            let field = if g["extent"].get("to_offset").is_some() { "to_offset" } else { "distance" };
            params.push(json!({"name": pname, "expr": g["extent"][field].clone(), "model": true, "unit": "mm"}));
            g["extent"][field] = json!(pname);
            if let Some(depth2) = g["extent"].get("distance2").cloned() {
                let pname2 = param_name(g["name"].as_str().unwrap_or(""), "D2");
                params.push(json!({"name": pname2, "expr": depth2, "model": true, "unit": "mm"}));
                g["extent"]["distance2"] = json!(pname2);
            }
        }
    }
    for g in &out {     // each extrude's draft angles, D3 and D4
        let name = g["name"].as_str().unwrap_or("");
        let Some(sides) = feats.iter().find(|f| f.name == name && (f.kind == "boss" || f.kind == "cut")).and_then(|f| f.draft_deg_sides) else { continue };
        for (field, k, v) in [("taper", "D3", sides[0]), ("taper2", "D4", sides[1])] {
            let pname = param_name(name, k);
            if let Some(v) = v.filter(|_| g["extent"][field].as_str().is_some_and(|t| t.trim_start_matches('-') == pname)) {
                params.push(json!({"name": pname, "expr": format!("{} deg", repr(round(v, 9))), "model": true, "unit": "deg"}));
            }
        }
    }
    let used: HashSet<String> = out.iter().filter(|g| g["type"] == "sketch")
        .filter_map(|g| g["sketch"]["constraints"].as_array()).flatten()
        .filter_map(|c| c["param"].as_str().map(String::from)).collect();
    for f in feats.iter().filter(|f| f.kind == "boss") {
        let pname = param_name(&f.name, "D1");
        if let Some(h) = f.depth_mm.filter(|_| used.contains(&pname) && !params.iter().any(|p| p["name"] == pname)) {
            params.push(json!({"name":pname,"expr":repr(round(h, 9)),"model":true,"unit":"mm"}));
        }
    }
    for p in params.clone() {
        let Some(name) = p["name"].as_str() else { continue };
        let derived = format!("{name}_radius");
        if used.contains(&derived) && !params.iter().any(|p| p["name"] == derived) {
            params.push(json!({"name":derived,"expr":format!("{name} / 2"),"model":true,"unit":"mm"}));
        }
    }
    crate::redundant::mark(&mut out, &mut params);
    share_sketch_params(&out, &mut params);
    imported_anchors::link(&mut out, feats);
    link_hole_points(&mut out);
    let nid = crate::thread_profiles::apply(feats, &mut out, nid);
    let mut d = json!({"format": "solidcraft/55", "name": name, "units": "mm", "params": params, "features": out, "next_id": nid});
    if let Some(sheet) = sheet_rules(feats) {
        d["sheet"] = sheet;
    }
    d
}

/// A hole's point that nothing in its own sketch places, but that lies on a dimensioned point of an
/// earlier layout sketch no feature uses, is placed by that sketch in SolidWorks: project the point
/// into the hole's sketch, so the holes follow the dimension.
fn link_hole_points(features: &mut [Value]) {
    fn world(f: &Value, p: &Value) -> Option<[f64; 3]> {
        let v3 = |key: &str| -> Option<[f64; 3]> {
            let a = f["plane"]["plane"][key].as_array()?;
            Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
        };
        let (o, x, y) = (v3("origin")?, v3("x_dir")?, v3("y_dir")?);
        let (u, v) = (p["pos"][0].as_f64()?, p["pos"][1].as_f64()?);
        Some(std::array::from_fn(|k| o[k] + u * x[k] + v * y[k]))
    }
    // a projected point falls onto the sketch's plane, so a layout on a parallel plane serves
    fn projects_to(sketch: &Value, from: [f64; 3], to: [f64; 3]) -> bool {
        let axis = |key: &str| -> [f64; 3] { std::array::from_fn(|k| sketch["plane"]["plane"][key][k].as_f64().unwrap_or(0.0)) };
        let d: [f64; 3] = std::array::from_fn(|k| from[k] - to[k]);
        [axis("x_dir"), axis("y_dir")].iter().all(|a| (0..3).map(|k| a[k] * d[k]).sum::<f64>().abs() < 1e-6)
    }
    let used: Vec<Value> = features.iter()
        .flat_map(|f| [f["sketch"].clone(), f["points"]["sketch"].clone()])
        .filter(Value::is_number).collect();
    let mut links = Vec::new();
    for hole in features.iter().filter(|f| f["type"] == "hole") {
        let Some(at) = features.iter().position(|f| f["type"] == "sketch" && f["id"] == hole["points"]["sketch"]) else { continue };
        let own = &features[at];
        let constraints = own["sketch"]["constraints"].as_array();
        // nothing but points held onto copies of the places the holes come from
        if constraints.is_some_and(|c| c.iter().any(|c| c["type"] != "coincident")) || own["sketch"].get("links").is_some() {
            continue;
        }
        let points: &[Value] = own["sketch"]["points"].as_array().map_or(&[], Vec::as_slice);
        let mut here = Vec::new();
        for id in hole["points"]["ids"].as_array().into_iter().flatten() {
            let Some(k) = points.iter().position(|p| p["id"] == *id && p["fixed"] != true) else { continue };
            // the hole's own point, or the fixed one it is coincident with
            let held = constraints.into_iter().flatten().find_map(|c| {
                let (p, q) = (c["p"].as_u64()? as usize, c["q"].as_u64()? as usize);
                (p == k).then_some(q).or((q == k).then_some(p))
            });
            let point = match held {
                Some(other) if points.get(other).is_some_and(|p| p["fixed"] == true) => &points[other],
                Some(_) => continue,
                None => &points[k],
            };
            let Some(here_at) = world(own, point) else { continue };
            let mut found = Vec::new();
            for source in features[..at].iter().filter(|f| f["type"] == "sketch" && !used.contains(&f["id"])) {
                if !source["sketch"]["constraints"].as_array().is_some_and(|c| c.iter().any(|c| c.get("param").is_some())) {
                    continue;
                }
                // the first of a sketch's points at the place: any others there are coincident with it
                if let Some(p) = source["sketch"]["points"].as_array().into_iter().flatten().skip(1)
                    .find(|p| world(source, p).is_some_and(|w| projects_to(own, w, here_at))) {
                    found.push((source["id"].clone(), p["id"].clone()));
                }
            }
            if let [one] = found.as_slice() {
                here.push((point["id"].clone(), one.clone()));
            }
        }
        if !here.is_empty() {
            links.push((at, here));
        }
    }
    for (at, here) in links {
        let sketch = &mut features[at]["sketch"];
        let mut list = Vec::new();
        for (n, (id, (source, point))) in here.into_iter().enumerate() {
            let link = format!("j{}", n + 1);
            if let Some(p) = sketch["points"].as_array_mut().and_then(|a| a.iter_mut().find(|p| p["id"] == id)) {
                p["fixed"] = json!(true);
                p["link"] = json!(link);
                list.push(json!({"id": link, "kind": "project",
                                 "source": {"type": "sketch_point", "sketch": source, "point": point}}));
            }
        }
        sketch["counters"]["j"] = json!(list.len());
        sketch["links"] = json!(list);
    }
}

/// Where the points and curves a sketch constraint names stand.
fn placed_on(sketch: &Value, constraint: &Value) -> Vec<Value> {
    let point = |i: &Value| i.as_u64().map(|i| sketch["points"][i as usize]["pos"].clone());
    let curve = |i: &Value| i.as_u64().map(|i| {
        let c = &sketch["curves"][i as usize];
        json!([c["type"], point(&c["a"]), point(&c["b"]), point(&c["c"]), c["r"]])
    });
    ["p", "q", "center"].iter().map(|k| json!(point(&constraint[*k])))
        .chain(["a", "b", "c", "l"].iter().map(|k| json!(curve(&constraint[*k])))).collect()
}

/// A sketch used by two features is read once for each, the later ones as `name<n>`. Their dimensions
/// are one dimension in SolidWorks, so each copy's parameter follows the first's.
fn share_sketch_params(features: &[Value], params: &mut [Value]) {
    let sketch = |name: &str| features.iter().find(|f| f["type"] == "sketch" && f["name"] == name).map(|f| &f["sketch"]);
    let mut shared: Vec<(String, String)> = Vec::new();
    for f in features.iter().filter(|f| f["type"] == "sketch") {
        let Some(name) = f["name"].as_str() else { continue };
        let Some((base, n)) = name.strip_suffix('>').and_then(|s| s.rsplit_once('<')) else { continue };
        let Some(first) = sketch(base) else { continue };
        if n.parse::<u32>().is_err() {
            continue;
        }
        for c in f["sketch"]["constraints"].as_array().into_iter().flatten() {
            let Some(own) = c["param"].as_str() else { continue };
            // the same dimension on the same geometry (a copy can leave out a curve, which
            // numbers its curves differently)
            let there = placed_on(&f["sketch"], c);
            let same = first["constraints"].as_array().into_iter().flatten()
                .find(|x| x["type"] == c["type"] && x["value"] == c["value"] && placed_on(first, x) == there);
            if let Some(theirs) = same.and_then(|x| x["param"].as_str()) {
                shared.push((own.to_string(), theirs.to_string()));
            }
        }
    }
    for (own, theirs) in shared {
        let names: HashSet<String> = params.iter().filter_map(|p| p["name"].as_str().map(String::from)).collect();
        let expr = |n: &str| params.iter().find(|p| p["name"] == n).and_then(|p| p["expr"].as_str()).unwrap_or("").to_string();
        // a value worked out from the dimension (the width an outside offset leaves): the two
        // copies' dimensions are what is shared, and each value stays worked out from its own
        let (mine, first) = (expr(&own), expr(&theirs));
        let inner: Vec<(String, String)> = mine.split_whitespace().zip(first.split_whitespace())
            .filter(|(a, b)| a != b && names.contains(*a) && names.contains(*b))
            .map(|(a, b)| (a.to_string(), b.to_string())).collect();
        for (own, theirs) in if inner.is_empty() { vec![(own, theirs)] } else { inner } {
            if let Some(p) = params.iter_mut().find(|p| p["name"] == own) {
                p["expr"] = json!(theirs);
            }
        }
    }
}

/// A boss whose length parameters carry opposing signed depths reaches its
/// per-side depth each way about the sketch plane. SolidCraft's symmetric extent is the total
/// distance, so the summed span is tried
/// alongside the plain ones - only when the sides are equal, which a symmetric extent can
/// represent. Unequal sides use distance2. Bosses and cuts alike (the Python
/// converter, sw2sc/design.py::_both_ways_spans, does bosses only).
pub(crate) fn both_ways_spans(f: &Feature) -> Option<f64> {
    if !["boss", "cut"].contains(&f.kind.as_str()) || !f.both_ways || f.through_all || f.depth_sides_mm.len() != 2 { return None; }
    let (_, s1, d1) = f.depth_sides_mm.iter().find(|s| s.0 == "D1")?;
    let (_, s2, d2) = f.depth_sides_mm.iter().find(|s| s.0 == "D2")?;
    if matches!(*s1, -1 | 1) && matches!(*s2, -1 | 1) && *s1 == -*s2 && d1.is_finite() && d2.is_finite() && *d1 > 0.0 && *d2 > 0.0
        && (d1 - d2).abs() <= 1e-9 * 1.0f64.max(*d1) { Some(d1 + d2) } else { None }
}

/// A second blind depth is needed when a symmetric extent cannot represent both sides.
fn both_ways_depth2(f: &Feature) -> Option<f64> {
    if !["boss", "cut"].contains(&f.kind.as_str()) || !f.both_ways || f.through_all || f.mid_plane || f.depth_sides_mm.len() != 2 {
        return None;
    }
    let (_, s1, d1) = f.depth_sides_mm.iter().find(|s| s.0 == "D1")?;
    let (_, s2, d2) = f.depth_sides_mm.iter().find(|s| s.0 == "D2")?;
    if *s1 == -*s2 && *d1 > 0.0 && *d2 > 0.0 && (d1 - d2).abs() > 1e-9 * 1.0f64.max(*d1) {
        Some(*d2)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn connected_path_components_are_ordered_and_disconnected() {
        let mut sk = Sketch::new("Path", 0);
        sk.points.extend([
            (1, (0.0, 0.0)), (2, (1.0, 0.0)), (3, (1.0, 1.0)), (4, (0.0, 1.0)),
            (5, (2.0, 0.0)), (6, (3.0, 0.0)), (7, (2.0, 1.0)), (8, (3.0, 1.0)),
        ]);
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1), (5, 6), (6, 8), (8, 7), (7, 5)];
        assert_eq!(super::connected_curve_chains(&sk), vec![
            vec!["l1", "l2", "l3", "l4"].into_iter().map(String::from).collect::<Vec<_>>(),
            vec!["l5", "l6", "l7", "l8"].into_iter().map(String::from).collect::<Vec<_>>(),
        ]);
    }

    #[test]
    fn connected_path_uses_spline_ends_and_drops_branches_and_construction() {
        let mut sk = Sketch::new("Path", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (1.0, 0.0)), (3, (2.0, 0.0)), (4, (2.0, 1.0)), (5, (1.0, 1.0))]);
        sk.lines = vec![(1, 3), (3, 4), (3, 5)];
        sk.splines = vec![vec![1, 2]];
        // l1's branch makes the full component ambiguous even though the spline meets it.
        assert_eq!(super::connected_curve_chains(&sk), Vec::<Vec<String>>::new());
        sk.lines = vec![(1, 3)];
        sk.splines = vec![vec![1, 2]];
        assert_eq!(super::connected_curve_chains(&sk), vec![vec![String::from("s1"), String::from("l1")]]);
        sk.construction.insert(0);
        assert_eq!(super::connected_curve_chains(&sk), vec![vec![String::from("s1")]]);
    }

    #[test]
    fn a_size_drives_the_drawn_circle_before_a_coincident_construction_arc() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.0)), (3, (0.0, 0.01))]);
        sk.arcs = vec![(2, 3, 1)];
        sk.construction_arcs.insert(0);
        sk.circles = vec![(1, 0.01)];
        sk.record_circles = vec![Some((1, 2, false))];
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgCircleDim".into(), value: 0.02,
            handles: vec![crate::features::Handle { cls: "sgArcHandle".into(), id: 0 }] }];
        assert_eq!(record_rounds(&sk, &sk.points)["D1"], ("diameter", "c1".to_string()));
        sk.construction_arcs.clear();
        assert_eq!(record_rounds(&sk, &sk.points)["D1"], ("diameter", "a1".to_string()));
    }
    #[test]
    fn rounds_that_meet_are_taken_into_their_own_fillet() {
        use serde_json::json;
        let g = json!({"id": 3, "name": "Fillet2", "edges": [[0, 0, 0], [1, 0, 0], [2, 0, 0]],
                       "edge_names": ["a", "b", "c"], "radius": "Fillet2_D1", "edge_radii": ["Fillet2_D2", "Fillet2_D1", "Fillet2_D1"]});
        let (rest, meeting) = super::meeting_round(&g, &[json!(["b", "c"])]).unwrap();
        assert_eq!(rest["edge_names"], json!(["a"]));
        assert_eq!(rest["edge_radii"], json!(["Fillet2_D2"]));
        assert_eq!(meeting["name"], "Fillet2 (meeting)");
        assert_eq!(meeting["edge_names"], json!(["b", "c"]));
        assert_eq!(meeting["edge_radii"], json!(["Fillet2_D1", "(Fillet2_D1) * 1.000001"]));
        // nothing would be left, so nothing is split
        assert!(super::meeting_round(&g, &[json!(["a", "b"]), json!(["c", "a"])]).is_none());
        assert!(super::meeting_round(&g, &[]).is_none());
    }
    #[test]
    fn sizes_and_angles_read_by_record_positions() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.0)), (3, (0.03, 0.0)), (5, (0.0, 0.03)), (6, (0.01, -0.02)), (7, (0.02, -0.01))]);
        sk.lines = vec![(1, 3)];
        sk.circles = vec![(1, 0.01)];
        sk.arcs = vec![(3, 5, 1)];
        sk.record_circles = vec![Some((1, 2, false)), Some((1, 3, false))];
        sk.record_lines = vec![Some((1, 3, false, false)), Some((6, 7, true, true))];
        let dim = |name: &str, cls: &str, value: f64, handles: &[(&str, u32)]| crate::features::Dim {
            name: name.into(), cls: cls.into(), value,
            handles: handles.iter().map(|(cls, id)| crate::features::Handle { cls: (*cls).into(), id: *id }).collect() };
        let angle = dim("D3", "sgAnglDim", std::f64::consts::FRAC_PI_4, &[("sgLineHandle", 0), ("sgLineHandle", 1)]);
        sk.dims = vec![dim("D1", "sgCircleDim", 0.02, &[("sgArcHandle", 0)]), dim("D2", "sgCircleDim", 0.03, &[("sgArcHandle", 1)]), angle.clone()];
        sk.measured = vec![angle];
        let p = sk.points.clone();
        let rounds = record_rounds(&sk, &p);
        assert_eq!((&rounds["D1"], &rounds["D2"]), (&("diameter", "c1".to_string()), &("radius", "a1".to_string())));
        let index: IndexMap<u32, usize> = p.keys().enumerate().map(|(n, id)| (*id, n)).collect();
        let mut curves = vec![json!({"id": "l1", "type": "line", "a": 0, "b": 2})];
        let (mut cons, mut params) = (Vec::new(), Vec::new());
        let lines = [sk.record_lines[0].unwrap(), sk.record_lines[1].unwrap()];
        assert!(write_turn(&mut sk, "D3", std::f64::consts::FRAC_PI_4, &lines, &p, &index, &mut curves, &mut cons, &mut params));
        assert_eq!((cons[0]["type"].as_str(), curves[1]["id"].as_str(), params[0]["expr"].as_str()), (Some("angle"), Some("l2"), Some("45.0 deg")));
        assert!(sk.outside_points.contains(&6) && sk.outside_points.contains(&7) && sk.construction.contains(&1));
        // two edges have nothing the sketch could move
        assert!(!write_turn(&mut sk, "D3", 1.0, &[lines[1], lines[1]], &p, &index, &mut curves, &mut cons, &mut params));
        // a size that doesn't fit the circle at its place: the sketch numbers them some other way
        sk.dims[0].value = 0.05;
        assert!(record_rounds(&sk, &p).is_empty());
    }

    #[test]
    fn relations_say_how_their_points_are_numbered() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.007)), (3, (0.05, 0.0)), (4, (0.03, 0.02)), (5, (0.06, 0.007))]);
        sk.raw_point_ids = vec![Some(1), Some(3), Some(2), Some(5), Some(4)];
        let index: IndexMap<u32, usize> = sk.points.keys().enumerate().map(|(n, id)| (*id, n)).collect();
        let point = |id| crate::features::Handle { cls: "point".into(), id };
        let level = |a, b| crate::features::Relation { kind: 25, groups: vec![vec![point(a), point(b)]] };
        sk.relations = vec![level(0, 1), level(2, 3)];
        assert_eq!(relation_point_modes(&sk, &index, &[]), ["rawpos", "offset", "direct", "position", "position1"]);
        // one that holds can be chance
        sk.relations.pop();
        assert_eq!(relation_point_modes(&sk, &index, &[]), POINT_MODES);
    }

    #[test]
    fn relations_can_number_curves_by_their_place_among_the_records() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.007)), (3, (0.05, 0.0)), (4, (0.03, 0.02)), (5, (0.06, 0.007)), (6, (0.0, 0.02))]);
        sk.raw_point_ids = vec![Some(1), Some(3), Some(2), Some(5), Some(4), Some(6)];
        sk.lines = vec![(1, 3), (1, 6)];
        sk.curve_of.extend([(("line".to_string(), 0), "l1".to_string()), (("line".to_string(), 1), "l2".to_string())]);
        sk.record_lines = vec![Some((6, 1, false, false)), Some((1, 3, false, false)), Some((4, 5, false, false))];
        let relation = |kind, of: &[(&str, u32)]| crate::features::Relation {
            kind, groups: vec![of.iter().map(|&(cls, id)| crate::features::Handle { cls: cls.into(), id }).collect()] };
        sk.relations = vec![relation(25, &[("point", 0), ("point", 1)]), relation(25, &[("point", 2), ("point", 3)]),
            relation(5, &[("line", 0)]), relation(4, &[("line", 1)]), relation(9, &[("point", 4), ("line", 2)])];
        let index: IndexMap<u32, usize> = sk.points.keys().enumerate().map(|(n, id)| (*id, n)).collect();
        let mut curves = vec![json!({"id": "l1", "type": "line", "a": 0, "b": 2}), json!({"id": "l2", "type": "line", "a": 0, "b": 5})];
        let cons = json!(relation_constraints(&mut sk, &index, &mut curves));
        for want in [json!({"type": "vertical", "l": 1}), json!({"type": "horizontal", "l": 0}), json!({"type": "point_on_curve", "p": 3, "c": 2})] {
            assert!(cons.as_array().unwrap().contains(&want), "{want} in {cons}");
        }
        // a line only its record holds is drawn as construction
        assert!(sk.lines[2] == (4, 5) && sk.construction.iter().eq([&2]) && sk.relations_skipped == 0);
        // points whose ids run in order say nothing of the numbering: the curves decide
        sk.raw_point_ids = vec![Some(1), Some(2), Some(3)];
        sk.relations = vec![relation(9, &[("point", 0), ("line", 0)])];
        assert!(points_by_place(&sk, "offset") && !points_by_place(&sk, "direct"));
        sk.raw_point_ids = vec![Some(2), Some(1), Some(3)];
        assert!(!points_by_place(&sk, "offset"));
    }

    #[test]
    fn the_place_two_curves_meet_moves_with_them() {
        let fixed = |unattached: &[u32], related: bool| {
            let mut sk = Sketch::new("S", 0);
            sk.planes.push((([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], [0., 0., 0.]), "synthetic".into()));
            sk.points.extend([(1, (0.001, 0.0)), (2, (0.01, 0.0)), (3, (0.02, 0.01)), (4, (0.02, 0.03)), (5, (0.02, 0.0))]);
            sk.raw_point_ids = (1..6).map(Some).collect();
            sk.point_flags.extend((1..5).map(|id| (id, 0)));
            sk.unattached = unattached.iter().copied().collect();
            sk.lines = vec![(1, 2), (3, 4)];
            sk.curve_of.extend([(("line".to_string(), 0), "l1".to_string()), (("line".to_string(), 1), "l2".to_string())]);
            let of = [("line", 0), ("line", 1), ("point", 4)].map(|(cls, id)| crate::features::Handle { cls: cls.into(), id }).to_vec();
            if related { sk.relations = vec![crate::features::Relation { kind: 13, groups: vec![of] }]; }
            let made = sketch_feature(&mut sk, 1, true);
            assert!(made["sketch"]["constraints"].as_array().unwrap().iter().all(|c| c.get("meet").is_none()));
            made["sketch"]["points"].as_array().unwrap().iter().find(|p| p["id"] == "p5").unwrap()["fixed"] == true
        };
        assert!(!fixed(&[1, 2, 3, 4, 5], true));
        assert!(fixed(&[1, 2, 3, 4], true));        // its record refers to a vertex
        assert!(fixed(&[1, 2, 3, 4, 5], false));
    }

    #[test]
    fn helical_sweep_uses_the_path_center_and_section() {
        use super::{design, Choices, Picks};
        use crate::features::{Feature, Sketch, FRONT};
        use serde_json::json;
        use std::collections::HashMap;
        let mut base = Sketch::new("BaseProfile", 0);
        base.add_plane(&(FRONT, [0.004, -0.003, 0.002]), "synthetic", false);
        base.points.insert(1, (0.0, 0.0));
        base.circles.push((1, 0.003));
        let mut path = base.clone();
        path.name = "Path".into();
        let mut section = Sketch::new("Section", 0);
        let frame = ([[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], [0.004, -0.003, 0.002]);
        section.add_plane(&frame, "synthetic", false);
        section.points.extend([(1, (0.0023, 0.0)), (2, (0.003, -0.0004)), (3, (0.003, 0.0004))]);
        section.lines.extend([(1, 2), (2, 3), (3, 1)]);
        let mut a = Feature::new("sketch", "BaseProfile", 0, "");
        a.sketch = Some(base);
        let mut boss = Feature::new("boss", "Base", 1, "");
        boss.profile = Some("BaseProfile".into());
        boss.depth_mm = Some(5.0);
        let mut p = Feature::new("sketch", "Path", 2, "");
        p.sketch = Some(path);
        let mut s = Feature::new("sketch", "Section", 3, "");
        s.sketch = Some(section);
        let mut cut = Feature::new("sweepcut", "Cut", 4, "");
        cut.profile = Some("Section".into());
        cut.path = Some("Path".into());
        cut.helix = Some((1.2, 2.0));
        let mut fs = vec![a, boss, p, s, cut];
        let picks = Picks::new().with("helix:Cut", json!([1, false]));
        let d = design("Test", &mut fs, &Choices::new(), &HashMap::new(), false, &picks, Some("Cut"));
        let coil = d["features"].as_array().unwrap().last().unwrap();
        assert_eq!(coil["type"], "coil");
        assert_eq!(coil["base"], json!([4.0, -3.0, 2.0]));
        assert_eq!(coil["axis"], json!([0.0, 0.0, 1.0]));
        assert_eq!(coil["operation"], "cut");
        assert_eq!(coil["pitch"], "1.2");
        assert_eq!(coil["turns"], "2.0");
    }

    #[test]
    fn helical_sweep_uses_the_selected_path_frame_and_shift() {
        use super::{design, Choices, Picks};
        use crate::features::{Feature, Sketch, FRONT};
        use serde_json::json;
        use std::collections::HashMap;
        let mut path = Sketch::new("Path", 0);
        path.add_plane(&(FRONT, [0.0; 3]), "first", false);
        let frame = ([[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], [0.01, 0.02, 0.03]);
        path.add_plane(&frame, "second", false);
        path.points.insert(1, (0.001, 0.002));
        path.circles.push((1, 0.003));
        let mut p = Feature::new("sketch", "Path", 0, "");
        p.sketch = Some(path);
        let mut section = Sketch::new("Section", 0);
        section.add_plane(&frame, "section", false);
        section.points.insert(1, (0.0, 0.0));
        section.circles.push((1, 0.0004));
        let mut s = Feature::new("sketch", "Section", 1, "");
        s.sketch = Some(section);
        let mut sweep = Feature::new("sweep", "Sweep", 2, "");
        sweep.path = Some("Path".into());
        sweep.profile = Some("Section".into());
        sweep.helix = Some((1.2, 2.0));
        let mut fs = vec![p, s, sweep];
        let picks = Picks::new().with("helix:Sweep", json!([1, false])).with("shift:Path", json!([1.5, -0.5]));
        let planes = HashMap::from([("Path".into(), 1)]);
        let d = design("Test", &mut fs, &Choices::new(), &planes, false, &picks, Some("Sweep"));
        let coil = d["features"].as_array().unwrap().last().unwrap();
        assert_eq!(coil["base"], json!([12.5, 20.0, 31.5]));
        assert_eq!(coil["axis"], json!([0.0, -1.0, 0.0]));
    }
    use super::*;

    #[test]
    fn a_hole_on_a_dimensioned_layout_point_follows_it() {
        let plane = json!({"type": "face", "plane": {"origin": [0.0, 1.0, 0.0], "x_dir": [1.0, 0.0, 0.0], "y_dir": [0.0, 0.0, -1.0]}});
        let mut fs = vec![
            json!({"id": 1, "type": "sketch", "plane": plane, "sketch": {"constraints": [{"type": "distance", "p": 0, "q": 1, "param": "L_D1"}],
                   "points": [{"id": "origin", "pos": [0.0, 0.0]}, {"id": "p2", "pos": [15.0, 0.0]}]}}),
            json!({"id": 2, "type": "sketch", "plane": plane, "sketch": {"constraints": [],
                   "points": [{"id": "origin", "pos": [0.0, 0.0]}, {"id": "p1", "pos": [15.0, 0.0], "fixed": false}]}}),
            json!({"id": 3, "type": "hole", "points": {"sketch": 2, "ids": ["p1"]}}),
        ];
        link_hole_points(&mut fs);
        assert_eq!(fs[1]["sketch"]["points"][1]["link"], "j1");
        assert_eq!(fs[1]["sketch"]["links"][0]["source"], json!({"type": "sketch_point", "sketch": 1, "point": "p2"}));
    }

    #[test]
    fn a_hole_held_to_a_fixed_copy_follows_a_layout_on_a_parallel_face() {
        let plane = |y: f64| json!({"type": "face", "plane": {"origin": [0.0, y, 0.0], "x_dir": [1.0, 0.0, 0.0], "y_dir": [0.0, 0.0, -1.0]}});
        let mut fs = vec![
            json!({"id": 1, "type": "sketch", "plane": plane(2.0), "sketch": {"constraints": [{"type": "diameter", "c": 0, "param": "L_D1"}],
                   "points": [{"id": "origin", "pos": [0.0, 0.0]}, {"id": "p2", "pos": [15.0, 0.0]}]}}),
            json!({"id": 2, "type": "sketch", "plane": plane(0.0), "sketch": {"constraints": [{"type": "coincident", "p": 2, "q": 1}], "counters": {},
                   "points": [{"id": "origin", "pos": [0.0, 0.0]}, {"id": "p1", "pos": [15.0, 0.0], "fixed": false},
                              {"id": "p2", "pos": [15.0, 0.0], "fixed": true}]}}),
            json!({"id": 3, "type": "hole", "points": {"sketch": 2, "ids": ["p1"]}}),
        ];
        link_hole_points(&mut fs);
        assert_eq!(fs[1]["sketch"]["points"][2]["link"], "j1");
    }

    #[test]
    fn dimension_filter_keeps_parameter_constraints_and_updates_counters() {
        let mut feature = json!({"sketch": {"constraints": [
            {"id": "k1", "type": "coincident"},
            {"id": "k2", "type": "distance", "param": "Profile_D1", "value": 12},
            {"id": "k3", "type": "horizontal"},
            {"id": "k4", "type": "radius", "param": "Profile_D2", "value": 3}
        ], "counters": {"k": 4}}});
        retain_sketch_dimensions(&mut feature);
        assert_eq!(feature["sketch"]["counters"]["k"], 2);
        assert_eq!(feature["sketch"]["constraints"][0]["id"], "k1");
        assert_eq!(feature["sketch"]["constraints"][1]["param"], "Profile_D2");
    }

    #[test]
    fn split_writes_the_entire_named_chain() {
        let mut base = Sketch::new("Base", 0);
        let frame = ([[0., 1., 0.], [0., 0., 1.], [1., 0., 0.]], [0.02, -0.01, 0.03]);
        base.planes.push((frame, "synthetic".into()));
        base.points.extend([(1, (-0.01,-0.01)), (2, (0.01,-0.01)), (3, (0.01,0.01)), (4, (-0.01,0.01))]);
        base.lines = vec![(1,2),(2,3),(3,4),(4,1)];
        let mut tool = Sketch::new("Tool", 2);
        tool.planes.push((frame, "synthetic".into()));
        tool.points.extend([(1, (-0.012,0.)), (2, (0.,0.003)), (3, (0.012,0.))]);
        tool.lines = vec![(1,2),(2,3)];
        let chain = crate::features::split_curve_chain(&tool);
        assert_eq!(chain, ["l1", "l2"]);
        let mut a = Feature::new("sketch", "Base", 0, "sketch");
        a.sketch = Some(base);
        let mut pad = Feature::new("boss", "Pad", 1, "boss");
        pad.profile = Some("Base".into());
        pad.depth_mm = Some(10.);
        let mut b = Feature::new("sketch", "Tool", 2, "sketch");
        b.sketch = Some(tool);
        let mut split = Feature::new("split", "Split", 3, "split");
        split.profile = Some("Tool".into());
        split.split_chain = true;
        let picks = Picks::new().with("split:Split", json!([{"line": chain[0], "curves": &chain[1..]}, null]));
        let d = design("Test", &mut [a, pad, b, split], &Choices::new(), &HashMap::new(), false, &picks, None);
        let g = d["features"].as_array().unwrap().last().unwrap();
        assert_eq!(g["line"], "l1");
        assert_eq!(g["curves"], json!(["l2"]));
        assert_eq!(g["sketch"], 3);
        assert_eq!(d["features"][0]["plane"]["plane"]["origin"], json!([20., -10., 30.]));
    }

    #[test]
    fn split_writes_a_named_face_tool() {
        let split = Feature::new("split", "Split", 2, "split");
        let picks = Picks::new().with("split:Split", json!([{"tool": {"body": "Body", "point": [2., 0., 3.]}}, null]));
        let mut base = Feature::new("boss", "Base", 1, "boss");
        base.profile = Some("Outline".into());
        base.depth_mm = Some(10.);
        let mut sketch = Feature::new("sketch", "Outline", 0, "sketch");
        let mut sk = Sketch::new("Outline", 0);
        sk.planes.push((([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], [0., 0., 0.]), "synthetic".into()));
        sk.points.extend([(1, (0., 0.)), (2, (0.01, 0.)), (3, (0., 0.01))]);
        sk.lines = vec![(1, 2), (2, 3), (3, 1)];
        sketch.sketch = Some(sk);
        let d = design("Test", &mut [sketch, base, split], &Choices::new(), &HashMap::new(), false, &picks, None);
        let g = d["features"].as_array().unwrap().last().unwrap();
        assert_eq!(g["tool"], json!({"body": "Body", "point": [2., 0., 3.]}));
        assert!(g.get("sketch").is_none());
    }

    #[test]
    fn sweep_paths_include_only_a_sole_valid_nonconstruction_circle() {
        let mut sk = Sketch::new("Path", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.0))]);
        sk.circles = vec![(1, 0.01), (2, 0.005)];
        sk.construction_circles.insert(1);
        assert_eq!(sweep_path_curves(&sk), vec!["c1"]);
        sk.lines.push((1, 2));
        assert_eq!(sweep_path_curves(&sk), vec!["l1"]);
        sk.lines.clear();
        sk.construction_circles.clear();
        assert!(sweep_path_curves(&sk).is_empty());
        sk.circles = vec![(3, 0.01)];
        assert!(sweep_path_curves(&sk).is_empty());
        sk.circles = vec![(1, f64::NAN)];
        assert!(sweep_path_curves(&sk).is_empty());
    }

    #[test]
    fn outer_profile_keeps_the_boundary_of_a_divided_sketch() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (1.0, 0.0)), (3, (2.0, 0.0)),
                          (4, (2.0, 1.0)), (5, (1.0, 1.0)), (6, (0.0, 1.0))]);
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 5), (5, 6), (6, 1), (2, 5)];
        let loops = outer_line_loops(&sk).unwrap();
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].0.iter().cloned().collect::<BTreeSet<_>>(), (1..=6).map(|i| format!("l{i}")).collect());
        assert_eq!(profile_loops_outer_skip(&sk, &[]).len(), 1);
        sk.construction.insert(6);
        assert!(outer_line_loops(&sk).is_none());
    }

    #[test]
    fn outer_profile_rejects_crossings_and_dangling_lines() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (1.0, 1.0)), (3, (0.0, 1.0)),
                          (4, (1.0, 0.0)), (5, (-1.0, 0.0))]);
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1), (1, 3)];
        assert!(outer_line_loops(&sk).is_none());
        sk.lines = vec![(1, 3), (3, 2), (2, 4), (4, 1), (1, 2), (1, 5)];
        assert!(outer_line_loops(&sk).is_none());
    }

    #[test]
    fn curve_numbering_shifts_follow_unresolved_operands() {
        let mut sk = Sketch::new("S", 0);
        sk.relations.push(crate::features::Relation {
            kind: 4,
            groups: vec![vec![Handle { cls: "line".into(), id: 10 }, Handle { cls: "line".into(), id: 11 }]],
        });
        sk.curve_of.insert(("line".into(), 13), "l1".into());
        sk.curve_of.insert(("line".into(), 14), "l2".into());
        assert_eq!(&curve_shifts(&sk)[..4], &[0, 1, -1, 3]);
    }

    #[test]
    fn grouped_horizontal_lines_are_resolved_independently() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (1.0, 0.0)), (3, (0.0, 1.0)), (4, (1.0, 1.0))]);
        sk.lines.extend([(1, 2), (3, 4)]);
        sk.curve_of.insert(("line".into(), 1), "l1".into());
        sk.curve_of.insert(("line".into(), 2), "l2".into());
        sk.relations.push(crate::features::Relation {
            kind: 4,
            groups: vec![vec![Handle { cls: "line".into(), id: 1 }, Handle { cls: "line".into(), id: 2 }]],
        });
        let mut curves = vec![json!({"id": "l1"}), json!({"id": "l2"})];
        let constraints = relation_constraints(&mut sk, &IndexMap::new(), &mut curves);
        assert_eq!(constraints.len(), 2);
        assert_eq!(sk.relations_written, 2);
        assert_eq!(constraints[0]["type"], "horizontal");
        assert_eq!(constraints[1]["type"], "horizontal");
    }

    #[test]
    fn fillet_blends_only_the_file_selected_edges() {
        let mut f = Feature::new("fillet", "Fillet1", 0, crate::features::FILLET);
        f.radius_mm = Some(0.15);
        let mut feats = vec![f];
        let picks = Picks::new().with("Fillet1", json!([[[0, 0, 0], "edge"]]));
        let d = design("Part", &mut feats, &Choices::new(), &HashMap::new(), true, &picks, None);
        assert_eq!(d["features"].as_array().unwrap().last().unwrap()["tangent_chain"], json!(false));
    }

    #[test]
    fn repeated_source_face_pair_uses_position_picks_for_split_edges() {
        use crate::features::FaceRef;

        let side_a = FaceRef { side: true, fid: 58, v: 6 };
        let side_b = FaceRef { side: true, fid: 68, v: 4 };
        let bottom = FaceRef { side: false, fid: 68, v: 0 };
        let top = FaceRef { side: false, fid: 68, v: 1 };
        let mut f = Feature::new("fillet", "Fillet1", 0, crate::features::FILLET);
        f.radius_mm = Some(0.5);
        f.edges = vec![(side_a, side_b), (side_b, side_a), (side_a, side_b), (side_b, side_a)];
        f.edge_ends = vec![(bottom, side_b), (side_b, top), (side_b, bottom), (top, side_b)];
        let points = json!([[28.1, 1.5, 0.5], [28.1, 1.5, -0.5], [28.1, -1.5, -0.5], [28.1, -1.5, 0.5]]);
        let picks = Picks::new().with("Fillet1", json!([
            [[28.1, 1.5, 0.5], "F5:side:l4|F7:side:a1~4"],
            [[28.1, 1.5, -0.5], "F5:side:l4|F7:side:a1~3"],
            [[28.1, -1.5, -0.5], "F5:side:l4|F7:side:a1~1"],
            [[28.1, -1.5, 0.5], "F5:side:l4|F7:side:a1~2"]
        ]));
        let mut feats = vec![f];
        let d = design("Part", &mut feats, &Choices::new(), &HashMap::new(), true, &picks, None);
        let written = &d["features"][0];
        assert_eq!(written["edges"], points);
        assert_eq!(written["edge_names"], json!(["", "", "", ""]));
        assert_eq!(written["tangent_chain"], json!(true));
    }

    #[test]
    fn through_all_both_ways_is_symmetric() {
        let mut f = Feature::new("boss", "Boss1", 0, crate::features::BOSS);
        f.end_type = Some(9);
        f.through_all = true;
        f.mid_plane = true;
        let written = extrude_feature(&f, 2, 1, "positive", "new_body", &[], None);
        assert_eq!(written["extent"], json!({"convention": "total_distance", "direction": "symmetric", "distance": "0", "through_all": true}));
    }

    #[test]
    fn offset_from_surface_uses_the_saved_offset() {
        let mut f = Feature::new("boss", "Boss1", 0, crate::features::BOSS);
        f.end_type = Some(5);
        f.depth_mm = Some(12.7);
        let written = extrude_feature(&f, 2, 1, "positive", "join", &[], Some(&json!([0.0, 0.0, 0.0])));
        assert_eq!(written["extent"]["distance"], "12.7");
        assert_eq!(written["extent"]["to"], json!([0.0, 0.0, 0.0]));
    }

    #[test]
    fn a_boss_up_to_a_sketch_point_follows_the_point() {
        let sketch = |name: &str, fid: u32, sk: Sketch| {
            let mut f = Feature::new("sketch", name, fid as usize, crate::features::SKETCH);
            f.fid = fid;
            f.sketch = Some(sk);
            f
        };
        let build = |depth: f64, pid: u32| {
            let mut height = Sketch::new("Height", 0);
            height.points.insert(7, (0.0, 0.03));
            height.add_plane(&([[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], [0.0; 3]), "test", false);
            let mut round = Sketch::new("Round", 0);
            round.points.insert(2, (0.0, 0.0));
            round.circles.push((2, 0.006));
            round.add_plane(&(crate::features::FRONT, [0.0, 0.0, 0.01]), "test", false);
            let mut boss = Feature::new("boss", "Boss", 9, crate::features::BOSS);
            boss.profile = Some("Round".into());
            (boss.end_type, boss.end_point) = (Some(3), Some((12, pid)));
            let mut feats = vec![sketch("Height", 12, height), sketch("Round", 13, round), boss];
            design("case", &mut feats, &Choices::from([("Boss".into(), json!(["positive", "new_body"]))]), &HashMap::new(), true, &Picks::new().with("span:Boss", json!(depth)), None)
        };
        let d = build(20.0, 7);
        let (point, boss) = (&d["features"][0], &d["features"][2]);
        assert_eq!(boss["extent"]["to_ref"], json!({"type": "sketch_point", "sketch": point["id"], "point": "p7"}));
        assert_eq!(boss["extent"]["to"], json!([0.0, 0.0, 30.0]));
        assert!(d["params"].as_array().unwrap().iter().all(|p| p["name"] != "Boss_D1"));
        // another depth, or a point not written: the depth stands
        for d in [build(21.0, 7), build(20.0, 8)] {
            assert_eq!(d["features"][2]["extent"]["distance"], "Boss_D1");
            assert!(d["features"][2]["extent"].get("to_ref").is_none());
        }
    }

    /// A boss whose record says it doesn't merge stays a body of its own; a cut always cuts.
    #[test]
    fn a_boss_that_does_not_merge_is_a_body_of_its_own() {
        let made = |kind: &str, own_body: bool| {
            let mut feats = Vec::new();
            for (i, r) in [0.006, 0.002].into_iter().enumerate() {
                let mut round = Sketch::new(&format!("S{i}"), 0);
                round.points.insert(2, (0.0, 0.0));
                round.circles.push((2, r));
                round.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
                let mut sketch = Feature::new("sketch", &round.name, i, crate::features::SKETCH);
                (sketch.fid, sketch.sketch) = (2 * i as u32 + 1, Some(round));
                let mut f = Feature::new(if i == 0 { "boss" } else { kind }, &format!("E{i}"), i, crate::features::BOSS);
                (f.fid, f.profile, f.depth_mm, f.own_body) = (2 * i as u32 + 2, Some(format!("S{i}")), Some(10.0), i == 1 && own_body);
                feats.extend([sketch, f]);
            }
            let d = design("case", &mut feats, &Choices::new(), &HashMap::new(), true, &Picks::new(), None);
            (d["features"][3]["operation"].clone(), d["features"][3]["body_names"].clone())
        };
        assert_eq!(made("boss", true), (json!("new_body"), json!(["E1"])));
        assert_eq!(made("boss", false).0, "join");
        assert_eq!(made("cut", true).0, "cut");
    }

    #[test]
    fn unequal_both_ways_keep_the_second_distance() {
        let mut f = Feature::new("boss", "Boss1", 0, crate::features::BOSS);
        f.depth_mm = Some(10.0);
        f.both_ways = true;
        f.depth_sides_mm = vec![("D1".into(), 1, 10.0), ("D2".into(), -1, 4.0)];
        for direction in ["positive", "negative"] {
            let extent = &extrude_feature(&f, 2, 1, direction, "new_body", &[], None)["extent"];
            assert_eq!(extent["distance2"], "4.0");
        }
        assert!(extrude_feature(&f, 2, 1, "symmetric", "new_body", &[], None)["extent"].get("distance2").is_none());
    }

    /// An extrude's draft angles become driven tapers, leaning in unless the search chose out.
    #[test]
    fn a_drafted_extrude_leans_by_its_own_dimension() {
        let made = |drafts: Option<[Option<f64>; 2]>, two: bool, out: bool| {
            let mut sk = Sketch::new("S", 0);
            sk.points.insert(2, (0.0, 0.0));
            sk.circles.push((2, 0.02));
            sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
            let mut profile = Feature::new("sketch", "S", 0, crate::features::SKETCH);
            profile.sketch = Some(sk);
            let mut boss = Feature::new("boss", "Boss", 1, crate::features::BOSS);
            (boss.profile, boss.depth_mm, boss.draft_deg_sides) = (Some("S".into()), Some(8.0), drafts);
            if two {
                boss.both_ways = true;
                boss.depth_sides_mm = vec![("D1".into(), 1, 8.0), ("D2".into(), -1, 4.0)];
            }
            let picks = if out { Picks::new().with("draftout:Boss", json!(true)) } else { Picks::new() };
            let d = design("case", &mut [profile, boss], &Choices::new(), &HashMap::new(), true, &picks, None);
            let params: Vec<String> = d["params"].as_array().unwrap().iter()
                .filter(|p| p["unit"] == "deg").map(|p| format!("{}={}", p["name"].as_str().unwrap(), p["expr"].as_str().unwrap())).collect();
            (d["features"][1]["extent"]["taper"].clone(), d["features"][1]["extent"]["taper2"].clone(), params)
        };
        assert_eq!(made(None, false, false), (Value::Null, Value::Null, vec![]));
        assert_eq!(made(Some([Some(20.0), None]), false, false), (json!("-Boss_D3"), Value::Null, vec!["Boss_D3=20.0 deg".to_string()]));
        assert_eq!(made(Some([Some(20.0), None]), false, true).0, "Boss_D3");
        assert_eq!(made(Some([Some(20.0), None]), true, false).1, "0 deg");
        assert_eq!(made(Some([Some(20.0), Some(5.0)]), true, false),
                   (json!("-Boss_D3"), json!("-Boss_D4"), vec!["Boss_D3=20.0 deg".to_string(), "Boss_D4=5.0 deg".to_string()]));
    }

    #[test]
    fn recorded_draft_pick_writes_solidcraft_draft_command() {
        let mut draft = Feature::new("draft", "Draft1", 0, "moDraft_c");
        draft.draft_deg = Some(3.0);
        draft.angle_deg = 3.0;
        let picks = Picks::new().with("draft:Draft1", json!([["F2:side1"], [0.0, 0.0, 2.0], [0.0, 0.0, 1.0]]));
        let written = design("case", &mut [draft], &Choices::new(), &HashMap::new(), true, &picks, None);
        let command = &written["features"][0];
        assert_eq!(command["type"], "draft");
        assert_eq!(command["faces"], json!(["F2:side1"]));
        assert_eq!(command["angle"], "Draft1_D1");
        assert_eq!(command["neutral"]["type"], "custom");
        assert_eq!(command["neutral"]["plane"]["origin"], json!([0.0, 0.0, 2.0]));
        assert_eq!(command["pull"], json!([0.0, 0.0, 1.0]));
    }

    #[test]
    fn default_boss_uses_both_sides_without_overriding_search() {
        let mut sk = Sketch::new("S", 0);
        sk.points.insert(2, (0.005, 0.0));
        sk.circles.push((2, 0.002));
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut profile = Feature::new("sketch", "S", 0, crate::features::SKETCH);
        profile.sketch = Some(sk);
        let mut boss = Feature::new("boss", "B", 1, crate::features::BOSS);
        boss.profile = Some("S".into());
        boss.depth_mm = Some(10.0);
        boss.both_ways = true;
        boss.depth_sides_mm = vec![("D1".into(), 1, 10.0), ("D2".into(), -1, 10.0)];
        let mut feats = vec![profile, boss];
        let mut check = |choices: Choices, direction: &str, distance: &str| {
            let d = design("case", &mut feats, &choices, &HashMap::new(), true, &Picks::new(), None);
            assert_eq!(d["features"][1]["extent"]["direction"], direction);
            assert_eq!(d["params"][0]["expr"], distance);
        };
        check(Choices::new(), "symmetric", "20.0");
        check(Choices::from([("B".into(), json!(["negative", "new_body"]))]), "negative", "10.0");
    }

    #[test]
    fn offset_from_surface_waits_for_a_face_choice() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0))]);
        sk.lines = vec![(1, 2)];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut sketch_feature = Feature::new("sketch", "S", 0, crate::features::SKETCH);
        sketch_feature.sketch = Some(sk);
        let mut boss = Feature::new("boss", "Boss1", 1, crate::features::BOSS);
        boss.profile = Some("S".into());
        boss.end_type = Some(5);
        boss.depth_mm = Some(12.7);
        let mut feats = vec![sketch_feature, boss];
        let written = design("case", &mut feats, &Choices::new(), &HashMap::new(), true, &Picks::new(), None);
        assert_eq!(written["pending"], "Boss1");
        let picks = Picks::new().with("to:Boss1", json!([0, 0, 10]))
            .with("tooffset:Boss1", json!(-2.0));
        let written = design("case", &mut feats, &Choices::new(), &HashMap::new(), true, &picks, None);
        assert_eq!(written["features"][1]["extent"]["to_offset"], "Boss1_D1");
        assert_eq!(written["params"][0]["expr"], "-2.0");
    }

    #[test]
    fn mid_plane_extrude_is_symmetric_even_with_a_one_sided_choice() {
        let mut f = Feature::new("boss", "Boss-Extrude1", 0, crate::features::BOSS);
        f.depth_mm = Some(55.0);
        f.mid_plane = true;
        let g = extrude_feature(&f, 2, 1, "positive", "new_body", &[], None);
        assert_eq!(g["extent"]["direction"], "symmetric");
        assert_eq!(g["extent"]["distance"], "55.0");
    }

    #[test]
    fn design_marks_a_sketch_without_a_plane_pending() {
        let mut sk = Sketch::new("S", 0);
        sk.points.insert(1, (0.0, 0.0));
        let mut feature = Feature::new("sketch", "S", 0, crate::features::SKETCH);
        feature.sketch = Some(sk);
        let mut feats = vec![feature];
        let written = design("case", &mut feats, &Choices::new(), &HashMap::new(), true, &Picks::new(), None);
        assert_eq!(written["pending"], "S (no sketch plane)");
    }

    #[test]
    fn design_writes_only_the_features_selected_contours() {
        let mut sk = Sketch::new("Sketch1", 0);
        sk.points.extend([
            (1, (0.0, 0.0)),
            (2, (0.01, 0.0)),
            (3, (0.01, 0.01)),
            (4, (0.0, 0.01)),
            (5, (0.005, 0.005)),
        ]);
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
        sk.circles = vec![(5, 0.002)];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut sketch = Feature::new("sketch", "Sketch1", 0, crate::features::SKETCH);
        sketch.sketch = Some(sk);
        let mut boss = Feature::new("boss", "Boss1", 1, crate::features::BOSS);
        boss.profile = Some("Sketch1".into());
        boss.depth_mm = Some(5.0);
        boss.selected_loops = Some(vec![vec!["l1".into(), "l2".into(), "l3".into(), "l4".into()]]);
        let mut feats = vec![sketch, boss];
        let d = design("Part", &mut feats, &Choices::new(), &HashMap::new(), true, &Picks::new(), None);
        let written = &d["features"][0]["sketch"];
        assert_eq!(written["counters"]["l"], 4);
        assert_eq!(written["counters"]["c"], 0);
        assert_eq!(written["curves"].as_array().unwrap().len(), 4);
        assert_eq!(d["features"][1]["profiles"]["loops"], json!([["l1", "l2", "l3", "l4"]]));
    }

    #[test]
    fn holes_keep_their_drill_point_and_a_point_at_the_origin() {
        let write = |sizes: &[(&str, f64)], through: bool| {
            let mut sk = Sketch::new("placement", 0);
            sk.points.extend([(1, (0., 0.)), (2, (0.01, 0.)), (3, (0.02, 0.))]);
            sk.placed_points = vec![1, 2];
            sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "synthetic", false);
            let mut placement = Feature::new("sketch", "placement", 0, "sketch");
            placement.sketch = Some(sk);
            let mut hole = Feature::new("hole", "drill", 1, "hole");
            hole.profile = Some("placement".into());
            hole.hole = sizes.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
            let picks = Picks::new().with("hole:drill", json!([through, false])).with("holepts:drill", json!([1, 2]));
            let d = design("Test", &mut [placement, hole], &Choices::new(), &HashMap::new(), true, &picks, None);
            d["features"].as_array().unwrap().iter().find(|g| g["type"] == "hole").unwrap().clone()
        };
        let base = [("diameter", 5.), ("depth", 20.), ("tip_angle", 118.)];
        let bore = [&base[..], &[("cb_diameter", 9.), ("cb_depth", 4.)]].concat();
        let sink = [&base[..], &[("cs_diameter", 9.), ("cs_angle", 90.)]].concat();
        for (sizes, kind) in [(&base[..], "drilled"), (&bore[..], "counterbore"), (&sink[..], "countersink")] {
            let g = write(sizes, false);
            assert_eq!(g["hole"]["type"], kind);
            assert_eq!(g["hole"]["tip_angle"], "118.0 deg");
            assert_eq!(g["points"]["ids"], json!(["p2", "origin"]));
        }
        assert!(write(&bore, true)["hole"].get("tip_angle").is_none());
    }

    #[test]
    fn implicit_origin_is_a_fixed_endpoint_for_recovered_geometry() {
        for line in [(2, 0), (0, 2)] {
            let mut sk = Sketch::new("S", 0);
            sk.points.insert(2, (0.005, 0.0));
            sk.lines.push(line);
            sk.construction.insert(0);
            sk.curve_of.insert(("line".into(), 0), "l1".into());
            sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
            let d = sketch_feature(&mut sk, 1, true);
            assert_eq!(sk.points.get(&0), Some(&(0.0, 0.0)));
            assert_eq!(sk.point_order, [2]);
            let curve = &d["sketch"]["curves"][0];
            assert!(curve["a"] == 0 || curve["b"] == 0);
            assert_eq!(d["sketch"]["points"].as_array().unwrap().len(), 2);
            assert_eq!(d["sketch"]["points"][0]["fixed"], true);
        }
        let mut sk = Sketch::new("S", 0);
        sk.points.insert(0, (0.002, 0.0));
        sk.lines.push((0, 1));
        sk.ensure_implicit_origin();
        assert_eq!(sk.points[&0], (0.002, 0.0));
        assert!(!sk.points.contains_key(&1));
    }

    #[test]
    fn repeated_dimension_handles_restore_the_original_curve_table() {
        for original in [None, Some("l1".to_string())] {
            let mut sk = Sketch::new("S", 0);
            sk.points.extend([(2, (0.0, 0.0)), (3, (0.01, 0.0))]);
            sk.lines.push((2, 3));
            sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
            let key = ("line".to_string(), 9);
            if let Some(ref id) = original { sk.curve_of.insert(key.clone(), id.clone()); }
            sk.srec_geom.insert(key.clone(), (2, 3, None));
            let handle = Handle { cls: "sgLineHandle".into(), id: 9 };
            sk.dims.push(crate::features::Dim {
                name: "D1".into(), cls: "sgLLDist".into(), value: 0.01,
                handles: vec![handle.clone(), handle],
            });
            let _ = sketch_feature(&mut sk, 1, true);
            assert_eq!(sk.curve_of.get(&key), original.as_ref());
        }
    }

    #[test]
    fn recovered_handles_share_one_directed_segment() {
        let mut sk = Sketch::new("S", 0);
        sk.lines.push((1, 2));
        let mut curves = vec![json!({"id":"l1", "construction":false})];
        for _ in 0..2 {
            assert_eq!(recovered_line(&mut sk, &mut curves, (1, 2), (0, 1)), "l2");
        }
        assert_eq!(curves.len(), 2);
        assert!(!sk.construction.contains(&0) && sk.construction.contains(&1));
    }

    #[test]
    fn origin_distance_ignores_free_points_at_zero() {
        for ids in [[5, 6], [6, 5]] {
            let mut sk = Sketch::new("S", 0);
            for id in ids { sk.points.insert(id, (0.0, 0.0)); }
            sk.points.insert(2, (0.005, 0.0));
            sk.circles = vec![(2, 0.002)];
            sk.curve_of.insert(("arc".into(), 7), "c1".into());
            sk.dims = vec![crate::features::Dim { name: "D8".into(), cls: "sgPntPntDist".into(), value: 0.005,
                handles: vec![Handle { cls: "sgArcHandle".into(), id: 7 }, Handle { cls: "sgLineHandle".into(), id: 0 }] }];
            sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
            let written = sketch_feature(&mut sk, 1, true);
            let c = &written["sketch"]["constraints"][0];
            assert_eq!(c["type"], "distance");
            assert_eq!(c["p"], 0);
            assert_ne!(c["q"], 0);
        }
    }

    #[test]
    fn arc_centre_can_drive_a_point_line_distance() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.005))]);
        sk.lines = vec![(1, 2)];
        sk.circles = vec![(3, 0.002)];
        sk.curve_of.extend([(("line".into(), 2), "l1".into()), (("arc".into(), 7), "c1".into())]);
        sk.dims = vec![crate::features::Dim { name: "D8".into(), cls: "sgPntLineDist".into(), value: 0.005,
            handles: vec![Handle { cls: "sgArcHandle".into(), id: 7 }, Handle { cls: "sgLineHandle".into(), id: 2 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D8");
        assert_eq!(written["sketch"]["constraints"][0]["type"], "point_line_distance");
    }

    #[test]
    fn parallel_lines_can_drive_a_point_line_distance() {
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([(1, (0.01, 0.005)), (2, (0.02, 0.005)),
                          (3, (0.01, 0.0)), (4, (0.02, 0.0))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 1), "l1".into()), (("line".into(), 2), "l2".into())]);
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgPntLineDist".into(), value: 0.005,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 1 }, Handle { cls: "sgLineHandle".into(), id: 2 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert!(written["sketch"]["constraints"].as_array().unwrap().iter().any(|c|
            c["type"] == "point_line_distance" && c["param"] == "Profile_D1"));
    }

    #[test]
    fn raw_position_does_not_drive_arc_endpoints() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(15, (-0.01, 0.0)), (22, (-0.01, -0.03)),
                          (30, (-0.01, -0.015)), (31, (-0.01, 0.0)), (23, (0.02, -0.03))]);
        sk.arcs.extend([(15, 30, 22), (22, 30, 15)]);
        assert!(are_arc_endpoints(&sk, 31, 22));
        assert!(are_arc_endpoints(&sk, 22, 15));
        assert!(!are_arc_endpoints(&sk, 15, 23));
    }

    #[test]
    fn two_circle_centre_distances_require_independent_corroboration() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.02, 0.0)), (3, (0.02, 0.01))]);
        sk.raw_point_ids = vec![Some(2), Some(1), None, Some(3)];
        sk.circles = vec![(1, 0.001), (2, 0.001), (3, 0.001)];
        sk.dims = [("A", 0.02, 0, 1), ("B", 0.01, 0, 3)].into_iter()
            .map(|(name, value, a, b)| crate::features::Dim { name: name.into(), cls: "sgPntPntDist".into(), value,
                handles: vec![Handle { cls: "sgPointHandle".into(), id: a }, Handle { cls: "sgPointHandle".into(), id: b }] }).collect();
        assert!(prefer_raw_dimension_points(&sk, &sk.points, &[0]));
        sk.circles.pop();
        assert!(!prefer_raw_dimension_points(&sk, &sk.points, &[0]));
        sk.circles.push((3, 0.001));
        sk.points.insert(3, (0.01, 0.01));
        sk.dims[1].value = 0.0002_f64.sqrt();
        assert!(!prefer_raw_dimension_points(&sk, &sk.points, &[0]));
        sk.points.insert(3, (0.02, 0.01));
        sk.dims[1].value = 0.012;
        assert!(!prefer_raw_dimension_points(&sk, &sk.points, &[0]));
    }

    #[test]
    fn raw_dimension_positions_require_consistent_independent_controls() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(11, (0.0, 0.0)), (15, (-0.01, 0.0)), (18, (0.02, 0.0)),
            (22, (-0.01, -0.03)), (23, (0.02, -0.03)), (12, (0.0, 0.0))]);
        sk.raw_point_ids = vec![Some(11), Some(15), None, Some(12), Some(18), Some(22), Some(23)];
        sk.dims = [("A", 0.01, 0, 1), ("B", 0.02, 0, 4), ("C", 0.03, 1, 5), ("D", 0.03, 4, 6)]
            .into_iter().map(|(name, value, a, b)| crate::features::Dim { name: name.into(), cls: "sgPntPntDist".into(), value,
                handles: vec![Handle { cls: "sgPointHandle".into(), id: a }, Handle { cls: "sgPointHandle".into(), id: b }] }).collect();
        assert!(prefer_raw_dimension_points(&sk, &sk.points, &[0]));
        let mut arc_sk = sk.clone();
        arc_sk.points.insert(30, (-0.01, -0.015));
        arc_sk.arcs.push((15, 22, 30));
        arc_sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let arc_doc = sketch_feature(&mut arc_sk, 1, true);
        assert!(!arc_doc["sketch"]["constraints"].as_array().unwrap().iter().any(|c| c["param"] == "S_C"));
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        let points = written["sketch"]["points"].as_array().unwrap();
        let constraints = written["sketch"]["constraints"].as_array().unwrap();
        let c = constraints.iter().find(|c| c["param"] == "S_D").unwrap();
        let ids = ["p18", "p23"];
        assert!(ids.contains(&points[c["p"].as_u64().unwrap() as usize]["id"].as_str().unwrap()));
        assert!(ids.contains(&points[c["q"].as_u64().unwrap() as usize]["id"].as_str().unwrap()));
        sk.dims[3].value = 0.04;
        assert!(!prefer_raw_dimension_points(&sk, &sk.points, &[0]));
        sk.dims.pop(); sk.dims.pop();
        assert!(!prefer_raw_dimension_points(&sk, &sk.points, &[0]));
    }

    #[test]
    fn corroborated_raw_positions_preserve_an_existing_equal_distance() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.1, 0.0)), (2, (0.11, 0.0)), (11, (0.0, 0.0)),
            (15, (-0.01, 0.0)), (18, (0.02, 0.0)), (22, (-0.01, -0.03)), (23, (0.02, -0.03))]);
        sk.raw_point_ids = vec![Some(11), Some(15), None, None, Some(18), Some(22), Some(23)];
        sk.dims = [("A", 0.01, 0, 1), ("B", 0.02, 0, 4), ("C", 0.03, 1, 5), ("D", 0.03, 4, 6)]
            .into_iter().map(|(name, value, a, b)| crate::features::Dim { name: name.into(), cls: "sgPntPntDist".into(), value,
                handles: vec![Handle { cls: "sgPointHandle".into(), id: a }, Handle { cls: "sgPointHandle".into(), id: b }] }).collect();
        assert!(prefer_raw_dimension_points(&sk, &sk.points, &[0]));
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        let points = written["sketch"]["points"].as_array().unwrap();
        let c = written["sketch"]["constraints"].as_array().unwrap().iter().find(|c| c["param"] == "S_A").unwrap();
        let ids: HashSet<_> = ["p", "q"].into_iter().map(|k| points[c[k].as_u64().unwrap() as usize]["id"].as_str().unwrap()).collect();
        assert_eq!(ids, HashSet::from(["p1", "p2"]));
    }

    #[test]
    fn point_line_distance_can_use_generic_point_distance_class() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.005, 0.0)), (3, (0.005, 0.004))]);
        sk.lines = vec![(2, 3)];
        sk.curve_of.insert(("line".into(), 2), "l1".into());
        sk.dims = vec![crate::features::Dim { name: "D5".into(), cls: "sgPntPntDist".into(), value: 0.005,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 0 }, Handle { cls: "sgLineHandle".into(), id: 2 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D5");
        assert_eq!(written["sketch"]["constraints"][0]["type"], "point_line_distance");
    }

    #[test]
    fn dimensions_use_only_references_that_match_the_saved_geometry() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(4, (-0.019, 0.0)), (5, (0.019, 0.0)), (6, (0.0, 0.0))]);
        sk.circles = vec![(4, 0.002), (5, 0.002)];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        sk.dims = vec![crate::features::Dim { name: "D3".into(), cls: "sgPntPntDist".into(), value: 0.038,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 5 }, Handle { cls: "sgPointHandle".into(), id: 4 }] }];
        let _d = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D3");
        sk.dims[0].value = 0.039;
        let _d = sketch_feature(&mut sk, 1, true);
        assert!(sk.params.is_empty());
        assert_eq!(sk.dims_skipped, ["D3 (sgPntPntDist)"]);

        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(2, (-0.005, 0.070)), (3, (0.005, 0.070))]);
        sk.lines = vec![(2, 3)];
        sk.curve_of.insert(("line".into(), 2), "l1".into());
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        sk.dims = vec![crate::features::Dim { name: "D4".into(), cls: "sgPntLineDist".into(), value: 0.070,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 0 }, Handle { cls: "sgLineHandle".into(), id: 2 }] }];
        let d = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D4");
        assert_eq!(d["sketch"]["constraints"][0]["type"], "point_line_distance");

        for (cls, value) in [("sgPntPntDist", 0.010), ("sgPntPntVertDist", 10.0f64.hypot(10.0) / 1000.0)] {
            let mut diagonal = Sketch::new("S", 0);
            diagonal.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.010))]);
            diagonal.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
            diagonal.dims = vec![crate::features::Dim { name: "D9".into(), cls: cls.into(), value,
                handles: vec![Handle { cls: "sgPointHandle".into(), id: 0 }, Handle { cls: "sgPointHandle".into(), id: 1 }] }];
            let _d = sketch_feature(&mut diagonal, 1, true);
            assert!(diagonal.params.is_empty());
        }

        let mut preferred = Sketch::new("S", 0);
        preferred.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.020, 0.0))]);
        preferred.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        preferred.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgPntPntDist".into(), value: 0.010,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 1 }, Handle { cls: "sgPointHandle".into(), id: 2 }] }];
        let d = sketch_feature(&mut preferred, 1, true);
        assert_eq!(preferred.params[0]["name"], "S_D1");
        assert_eq!((d["sketch"]["constraints"][0]["p"].as_u64(), d["sketch"]["constraints"][0]["q"].as_u64()), (Some(1), Some(2)));

        let mut positioned = Sketch::new("S", 0);
        positioned.points.extend([(1, (0.0, 0.0)), (2, (0.099, 0.0)), (4, (0.020, 0.0)), (5, (0.030, 0.0)), (6, (0.010, 0.0))]);
        positioned.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        positioned.dims = vec![crate::features::Dim { name: "D2".into(), cls: "sgPntPntDist".into(), value: 0.010,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 4 }, Handle { cls: "sgPointHandle".into(), id: 0 }] }];
        let _d = sketch_feature(&mut positioned, 1, true);
        assert_eq!(positioned.params[0]["name"], "S_D2");

        let mut one_based = Sketch::new("S", 0);
        one_based.points.extend([(1, (0.0, 0.0)), (2, (0.099, 0.0)), (4, (0.020, 0.0)), (8, (0.010, 0.0)), (6, (0.030, 0.0))]);
        one_based.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        one_based.dims = vec![crate::features::Dim { name: "D3".into(), cls: "sgPntPntDist".into(), value: 0.010,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 4 }, Handle { cls: "sgPointHandle".into(), id: 0 }] }];
        let _d = sketch_feature(&mut one_based, 1, true);
        assert_eq!(one_based.params[0]["name"], "S_D3");
    }

    #[test]
    fn contour_filter_preserves_positional_dimension_references() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(9, (0.099, 0.0)), (20, (0.0, 0.0)), (4, (0.005, 0.0)), (8, (0.010, 0.0))]);
        sk.lines = vec![(20, 4), (4, 8)];
        sk.dims = vec![crate::features::Dim { name: "D5".into(), cls: "sgPntPntDist".into(), value: 0.005,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 1 }, Handle { cls: "sgPointHandle".into(), id: 2 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut selected = crate::features::sketch::select_sketch_loops(&sk, &[vec!["l1".into()]]);
        let written = sketch_feature(&mut selected, 1, true);
        assert_eq!(selected.params[0]["name"], "S_D5");
        assert_eq!(selected.point_order, [9, 20, 4, 8]);
        assert_eq!(written["sketch"]["constraints"][0]["type"], "distance");
    }

    #[test]
    fn arc_centres_can_drive_a_point_distance() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0))]);
        sk.circles = vec![(1, 0.002), (2, 0.003)];
        sk.curve_of.extend([(("arc".into(), 4), "c1".into()), (("arc".into(), 7), "c2".into())]);
        sk.dims = vec![crate::features::Dim { name: "D8".into(), cls: "sgPntPntDist".into(), value: 0.010,
            handles: vec![Handle { cls: "sgArcHandle".into(), id: 4 }, Handle { cls: "sgArcHandle".into(), id: 7 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D8");
        assert_eq!(written["sketch"]["constraints"][0]["type"], "distance");
    }

    #[test]
    fn unique_line_length_can_drive_a_point_distance() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.0)), (4, (0.020, 0.0))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 4), "l1".into()), (("line".into(), 0), "l2".into())]);
        sk.dims = vec![crate::features::Dim { name: "D5".into(), cls: "sgPntPntDist".into(), value: 0.010,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 4 }, Handle { cls: "sgLineHandle".into(), id: 0 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D5");
        assert_eq!(written["sketch"]["constraints"][0]["type"], "distance");
        sk.lines[1] = (3, 2);
        sketch_feature(&mut sk, 1, true);
        assert!(sk.params.is_empty());
    }

    #[test]
    fn generic_point_distance_can_use_parallel_line_separation() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.003)), (4, (0.020, 0.003))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 2), "l1".into()), (("line".into(), 1), "l2".into())]);
        sk.dims = vec![crate::features::Dim { name: "D5".into(), cls: "sgPntPntDist".into(), value: 0.003,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 2 }, Handle { cls: "sgLineHandle".into(), id: 1 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D5");
        assert_eq!(written["sketch"]["constraints"][0]["type"], "parallel");
        assert_eq!(written["sketch"]["constraints"][1]["type"], "point_line_distance");
    }

    #[test]
    fn origin_horizontal_diameter_uses_a_derived_radial_parameter() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(9, (0.0, 0.0)), (2, (0.0, 0.002)), (3, (0.010, 0.002))]);
        sk.lines = vec![(2, 3)];
        sk.curve_of.insert(("line".into(), 5), "l1".into());
        sk.relations = vec![crate::features::Relation { kind: 4, groups: vec![vec![Handle { cls: "line".into(), id: 0 }]] }];
        sk.origin_external = true;
        sk.diameter_names.insert("D4".into());
        sk.dims = vec![crate::features::Dim { name: "D4".into(), cls: "sgLLDist".into(), value: 0.004,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 5 }, Handle { cls: "sgLineHandle".into(), id: 0 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["expr"], "4.0");
        assert_eq!(sk.params[1]["expr"], "S_D4 / 2");
        assert_eq!(written["sketch"]["constraints"][0]["value"], 2.0);
        sk.relations.clear();
        sketch_feature(&mut sk, 1, true);
        assert!(sk.params.is_empty());
    }

    #[test]
    fn vertical_origin_diameter_requires_corroborating_raw_points() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.0, 0.040)),
                          (3, (0.010, 0.0)), (4, (-0.020, 0.030))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.srec_geom.insert(("line".into(), 2), (3, 4, None));
        sk.raw_point_ids = vec![Some(1), Some(3), Some(4)];
        sk.origin_external = true;
        sk.diameter_names.extend(["D1".into(), "D2".into()]);
        sk.dims = [("D1", 1, 0.020), ("D2", 2, 0.040)].into_iter().map(|(name, id, value)| {
            crate::features::Dim { name: name.into(), cls: "sgPntLineDist".into(), value,
                handles: vec![Handle { cls: "sgPointHandle".into(), id },
                              Handle { cls: "sgLineHandle".into(), id: 1 }] }
        }).collect();
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        let cons = written["sketch"]["constraints"].as_array().unwrap();
        assert_eq!(cons.len(), 2);
        assert_eq!(cons[0]["type"], "distance_x");
        assert_eq!(cons[0]["value"], 10.0);
        assert_eq!(cons[1]["type"], "distance_x");
        assert_eq!(cons[1]["value"], 20.0);
        assert_eq!(sk.params[1]["expr"], "S_D1 / 2");
        assert_eq!(sk.params[3]["expr"], "S_D2 / 2");
        sk.dims[1].value = 0.041;
        assert!(vertical_origin_diameters(&sk).is_empty());
        sk.dims[1].value = 0.040;
        sk.srec_geom.insert(("line".into(), 1), (1, 2, None));
        assert!(vertical_origin_diameters(&sk).is_empty());
        sk.srec_geom.remove(&("line".into(), 1));
        sk.origin_external = false;
        assert!(vertical_origin_diameters(&sk).is_empty());
        sk.origin_external = true;
        sk.dims.pop();
        assert!(vertical_origin_diameters(&sk).is_empty());
    }

    #[test]
    fn contour_filter_retains_circle_dimension_references_as_construction() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0))]);
        sk.lines = vec![(1, 2)];
        sk.circles = vec![(1, 0.002)];
        sk.curve_of.extend([(("line".into(), 1), "l1".into()), (("arc".into(), 7), "c1".into())]);
        sk.dims = vec![crate::features::Dim { name: "D7".into(), cls: "sgCircleDim".into(), value: 0.004,
            handles: vec![Handle { cls: "sgArcHandle".into(), id: 7 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut selected = crate::features::sketch::select_sketch_loops(&sk, &[vec!["l1".into()]]);
        let written = sketch_feature(&mut selected, 1, true);
        assert_eq!(selected.params[0]["name"], "S_D7");
        assert_eq!(selected.construction_circles.into_iter().collect::<Vec<_>>(), [0]);
        assert_eq!(written["sketch"]["curves"][1]["construction"], true);
    }

    #[test]
    fn circle_dimension_without_a_resolved_handle_requires_unique_geometry() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0))]);
        sk.circles = vec![(1, 0.002)];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        sk.dims = vec![crate::features::Dim { name: "D7".into(), cls: "sgCircleDim".into(), value: 0.004,
            handles: vec![Handle { cls: "sgArcHandle".into(), id: 99 }] }];
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D7");
        assert_eq!(written["sketch"]["constraints"][0]["type"], "diameter");
        sk.circles.push((2, 0.002));
        let _ = sketch_feature(&mut sk, 1, true);
        assert!(sk.params.is_empty());
    }

    #[test]
    fn shifted_relations_use_support_from_other_geometry_failures() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.01)),
            (3, (0.0, 0.02)), (4, (0.0, 0.03)), (5, (0.0, 0.04)), (6, (0.01, 0.04)),
            (7, (0.0, 0.05)), (8, (0.01, 0.05)), (9, (0.0, 0.06)), (10, (0.01, 0.07)),
            (11, (0.0, 0.07)), (12, (0.0, 0.08)), (13, (0.0, 0.09)), (14, (0.01, 0.09))]);
        sk.lines = vec![(1, 2), (3, 4), (5, 6), (7, 8), (9, 10), (11, 12), (13, 14)];
        for (id, n) in [(10, 1), (11, 2), (12, 3), (14, 4), (20, 5), (21, 6), (22, 7)] {
            sk.curve_of.insert(("line".into(), id), format!("l{n}"));
        }
        let line = |id| Handle { cls: "line".into(), id };
        sk.relations = vec![crate::features::Relation { kind: 4,
            groups: vec![vec![line(10)], vec![line(20)], vec![line(99)]] }];
        let index: IndexMap<u32, usize> = (1..=14).map(|id| (id, id as usize)).collect();
        let mut curves: Vec<Value> = (1..=7).map(|n| json!({"id": format!("l{n}")})).collect();
        let cons = relation_constraints(&mut sk, &index, &mut curves);
        assert_eq!(cons, vec![json!({"type": "horizontal", "l": 2}).as_object().unwrap().clone(),
                             json!({"type": "horizontal", "l": 6}).as_object().unwrap().clone()]);
        assert_eq!(sk.relations_written, 2);
        assert_eq!(sk.relations_skipped, 1);
    }

    #[test]
    fn shifted_point_line_handle_requires_a_unique_distance() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.020)),
                          (4, (0.010, 0.020)), (5, (0.005, 0.003)), (6, (0.0, 0.006)), (7, (0.010, 0.006))]);
        sk.lines = vec![(1, 2), (3, 4), (6, 7)];
        sk.curve_of.extend([(("line".into(), 4), "l2".into()), (("line".into(), 5), "l1".into())]);
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgPntLineDist".into(), value: 0.003,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 4 }, Handle { cls: "sgLineHandle".into(), id: 4 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D1");
        assert_eq!(written["sketch"]["constraints"][0]["type"], "point_line_distance");
        sk.curve_of.insert(("line".into(), 3), "l3".into());
        sketch_feature(&mut sk, 1, true);
        assert!(sk.params.is_empty());
    }

    #[test]
    fn line_distance_needs_two_parallel_lines_and_the_matching_separation() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.003)), (4, (0.010, 0.003))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 2), "l1".into()), (("line".into(), 1), "l2".into())]);
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgLLDist".into(), value: 0.003,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 2 }, Handle { cls: "sgLineHandle".into(), id: 1 }] }];
        let d = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.params[0]["name"], "S_D1");
        let types: Vec<&str> = d["sketch"]["constraints"].as_array().unwrap().iter().filter_map(|c| c["type"].as_str()).collect();
        assert_eq!(types, ["parallel", "point_line_distance"]);
        sk.dims[0].value = 0.004;
        let _d = sketch_feature(&mut sk, 1, true);
        assert!(sk.params.is_empty());
        sk.dims[0].value = 0.003;
        sk.dims[0].handles.truncate(1);
        let _d = sketch_feature(&mut sk, 1, true);
        assert!(sk.params.is_empty());
    }

    #[test]
    fn contour_filter_retains_line_dimension_references_as_construction() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.003)), (4, (0.010, 0.003))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 2), "l1".into()), (("line".into(), 1), "l2".into())]);
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgLLDist".into(), value: 0.003,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 2 }, Handle { cls: "sgLineHandle".into(), id: 1 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut selected = crate::features::sketch::select_sketch_loops(&sk, &[vec!["l1".into()]]);
        sketch_feature(&mut selected, 1, true);
        assert_eq!(selected.params[0]["name"], "S_D1");
        assert_eq!(selected.construction.into_iter().collect::<Vec<_>>(), [1]);
        assert_eq!(selected.lines.len(), 2);
    }

    #[test]
    fn contour_filter_retains_point_line_reference_beyond_profile_span() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.005, 0.0)), (4, (0.005, 0.004))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 1), "l1".into()), (("line".into(), 2), "l2".into())]);
        sk.dims = vec![crate::features::Dim { name: "D6".into(), cls: "sgPntLineDist".into(), value: 0.005,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 0 }, Handle { cls: "sgLineHandle".into(), id: 2 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut selected = crate::features::sketch::select_sketch_loops(&sk, &[vec!["l1".into()]]);
        sketch_feature(&mut selected, 1, true);
        assert_eq!(selected.params[0]["name"], "S_D6");
        assert_eq!(selected.construction.into_iter().collect::<Vec<_>>(), [1]);
        assert_eq!(selected.lines.len(), 2);
    }

    #[test]
    fn relation_uses_only_a_unique_resolving_point_reading() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(8, (0.0, 0.0)), (9, (0.0, 0.0))]);
        sk.relations = vec![crate::features::Relation { kind: 9, groups: vec![vec![
            Handle { cls: "point".into(), id: 8 }, Handle { cls: "point".into(), id: 9 },
        ]] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(written["sketch"]["constraints"][0]["type"], "coincident");
        assert_eq!(sk.relations_skipped, 0);
    }

    #[test]
    fn angle_dimension_uses_an_exact_directed_line_angle() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.0)),
                          (4, (0.010 * (std::f64::consts::PI / 6.0).cos(), 0.010 * (std::f64::consts::PI / 6.0).sin()))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 1), "l1".into()), (("line".into(), 0), "l2".into())]);
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgAnglDim".into(), value: std::f64::consts::PI / 6.0,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 1 }, Handle { cls: "sgLineHandle".into(), id: 0 }, Handle { cls: "sgLineHandle".into(), id: 0 }] }];
        let d = sketch_feature(&mut sk, 1, true);
        assert_eq!(d["sketch"]["constraints"][0]["type"], "angle");
        assert_eq!(sk.params, [json!({"name": "S_D1", "expr": "30.0 deg", "model": true, "unit": "deg"})]);
        sk.dims[0].value += 1e-6;
        let _d = sketch_feature(&mut sk, 1, true);
        assert!(sk.params.is_empty());
    }

    #[test]
    fn one_row_written_two_ways() {
        use super::copies_at;
        let p = |a: i64, n: &str, b: i64, m: &str| serde_json::json!({"type": "rectangular", "dir1": [0, a, 0], "count1": n, "spacing1": "420", "dir2": [0, b, 0], "count2": m, "spacing2": "420"});
        assert_eq!(copies_at(&p(1, "3", -1, "3")), copies_at(&p(-1, "3", 1, "3")));
        assert_ne!(copies_at(&p(1, "3", -1, "2")), copies_at(&p(-1, "3", 1, "2")));
        assert_eq!(copies_at(&serde_json::json!({"type": "circular"})), None);
    }

    #[test]
    fn a_row_both_ways_as_two() {
        use super::{both_rows, repeated_by_solidcraft};
        use serde_json::json;
        let g = json!({"id": 5, "name": "P", "type": "pattern", "features": [2], "pattern": {"type": "rectangular", "dir1": [0, 1, 0], "count1": "3", "spacing1": "420", "dir2": [0, -1, 0], "count2": "2", "spacing2": "420"}});
        let [a, b] = both_rows(&g, 6).unwrap();
        assert_eq!(a["pattern"], json!({"type": "rectangular", "dir1": [0, 1, 0], "count1": "3", "spacing1": "420"}));
        assert_eq!((b["id"].as_i64(), b["name"].as_str()), (Some(6), Some("P (back)")));
        assert_eq!(b["pattern"], json!({"type": "rectangular", "dir1": [0, -1, 0], "count1": "2", "spacing1": "420"}));
        assert!(both_rows(&a, 7).is_none());
        // what repeats the pattern repeats both
        assert_eq!(repeated_by_solidcraft(&[a, b], &json!(["P"]), None), vec![json!(5), json!(6)]);
    }

    #[test]
    fn the_copies_of_a_grid() {
        let at = |p: &serde_json::Value| super::row_moves(p).iter().map(|m| m.point([1.0, 0.0, 0.0])).collect::<Vec<_>>();
        let g = serde_json::json!({"type": "rectangular", "dir1": [0, 1, 0], "count1": "2", "spacing1": "10.0", "dir2": [1, 0, 0], "count2": "2", "spacing2": "5.0"});
        assert_eq!(at(&g), vec![[1.0, 10.0, 0.0], [6.0, 0.0, 0.0], [6.0, 10.0, 0.0]]);
        assert!(at(&serde_json::json!({"type": "circular"})).is_empty());
    }

    #[test]
    fn a_mirrored_point_and_an_edge_named_after_the_copy() {
        let m = super::Move::Mirror([5.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        assert_eq!(m.point([1.0, 2.0, 3.0]), [9.0, 2.0, 3.0]);
        assert_eq!(super::renumbered("F12:far|F12:end0", &[(12, 40)]).as_deref(), Some("F40:far|F40:end0"));
        assert_eq!(super::renumbered("F12:far|F7:top", &[(12, 40)]), None);
    }

    #[test]
    fn a_tab_put_before_the_solid_copy() {
        let mut out: Vec<serde_json::Value> = [
            serde_json::json!({"id": 1, "name": "Plate", "type": "sheet_base"}),
            serde_json::json!({"id": 2, "name": "Cut (solid)", "type": "box"}),
            serde_json::json!({"id": 3, "name": "Cut", "type": "extrude"}),
            serde_json::json!({"id": 4, "name": "Sketch", "type": "sketch"}),
            serde_json::json!({"id": 5, "name": "Tab", "type": "sheet_tab", "sketch": 4}),
        ].to_vec();
        super::before_solid(&mut out, &mut [], 4);
        assert_eq!(out.iter().map(|g| g["id"].as_i64().unwrap()).collect::<Vec<_>>(), vec![1, 4, 5, 2, 3]);
    }

    #[test]
    fn a_chamfer_turned_on_some_edges_becomes_two() {
        let g = json!({"name": "Chamfer1", "edges": [[1], [2]], "edge_names": ["a", "b"]});
        let (rest, turned) = turned_chamfer(&g, &[json!("b")]).unwrap();
        assert_eq!(rest.unwrap()["edge_names"], json!(["a"]));
        assert_eq!((turned["edge_names"].clone(), turned["flip"].clone(), turned["name"].clone()),
                   (json!(["b"]), json!(true), json!("Chamfer1 turned")));
        assert!(turned_chamfer(&g, &[json!("c")]).is_none());
    }

    #[test]
    fn only_recorded_parallel_relations_make_collinear_angles_references() {
        let mut cons = vec![
            json!({"type":"angle", "a":0, "b":1, "value":std::f64::consts::PI}),
            json!({"type":"angle", "a":0, "b":1, "value":1.0}),
            json!({"type":"angle", "a":0, "b":2, "value":std::f64::consts::PI}),
        ];
        let relations = vec![obj(json!({"type":"parallel", "a":1, "b":0}))];
        mark_parallel_angles_reference(&mut cons, &relations);
        assert_eq!(cons[0]["driven"], true);
        assert!(cons[1].get("driven").is_none());
        assert!(cons[2].get("driven").is_none());
    }

    #[test]
    fn angle_dimensions_use_order_and_flip_for_recorded_value() {
        let value = std::f64::consts::PI / 3.0;
        for (turn, a, b, flip) in [(value, 0, 1, false), (-value, 1, 0, false),
                                  (value + std::f64::consts::PI, 0, 1, true),
                                  (std::f64::consts::PI - value, 1, 0, true)] {
            let mut sk = Sketch::new("S", 0);
            sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.0)), (3, (0.0, 0.0)),
                              (4, (0.01*turn.cos(), 0.01*turn.sin()))]);
            sk.lines = vec![(1, 2), (3, 4)];
            sk.curve_of.extend([(("line".into(), 1), "l1".into()), (("line".into(), 2), "l2".into())]);
            sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgAnglDim".into(), value,
                handles: vec![Handle { cls: "sgLineHandle".into(), id: 1 }, Handle { cls: "sgLineHandle".into(), id: 2 }] }];
            sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
            let written = sketch_feature(&mut sk, 1, true);
            let c = &written["sketch"]["constraints"][0];
            assert_eq!((c["type"].as_str().unwrap(), c["a"].as_u64().unwrap(), c["b"].as_u64().unwrap(), c["flip"].as_bool().unwrap()),
                       ("angle", a, b, flip));
            assert!(sk.dims_skipped.is_empty());
            sk.points.insert(4, (0.0, 0.0));
            sketch_feature(&mut sk, 1, true);
            assert_eq!(sk.dims_skipped, ["D1 (sgAnglDim)"]);
        }
    }

    #[test]
    fn offset_dimension_is_written_once_and_not_skipped() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.010, 0.010)), (4, (0.0, 0.010)),
                          (5, (-0.001, -0.001)), (6, (0.011, -0.001)), (7, (0.011, 0.011)), (8, (-0.001, 0.011))]);
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1), (5, 6), (6, 7), (7, 8), (8, 5)];
        for id in 1..=8 {
            sk.curve_of.insert(("line".into(), id), format!("l{id}"));
        }
        sk.relations = (1..=4).map(|id| crate::features::Relation {
            kind: if id % 2 == 1 { 4 } else { 5 },
            groups: vec![vec![Handle { cls: "line".into(), id }]],
        }).collect();
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgSkOffsetDim".into(), value: 0.001, handles: vec![] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.offsets.len(), 1);
        assert_eq!(sk.params.len(), 1);
        assert!(sk.dims_skipped.is_empty());
        assert!(written["sketch"]["constraints"].as_array().unwrap().iter().any(|c| c["param"] == "S_D1"));
        sk.dims[0].value = 0.002;
        sketch_feature(&mut sk, 1, true);
        assert!(sk.offsets.is_empty());
        assert!(sk.params.is_empty());
        assert_eq!(sk.dims_skipped, ["D1 (sgSkOffsetDim)"]);
    }

    #[test]
    fn offset_requires_parallel_lines_and_a_unique_source() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.001)), (4, (0.010, 0.001))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 1), "l1".into()), (("line".into(), 2), "l2".into())]);
        sk.relations = vec![crate::features::Relation { kind: 4, groups: vec![vec![Handle { cls: "line".into(), id: 1 }]] }];
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgSkOffsetDim".into(), value: 0.001, handles: vec![] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.offsets[0]["sources"], json!(["l1"]));
        sk.points.insert(4, (0.010, -0.001));
        sketch_feature(&mut sk, 1, true);
        assert!(sk.offsets.is_empty());
        sk.points.insert(4, (0.010, 0.001));
        sk.points.extend([(5, (0.0, 0.002)), (6, (0.010, 0.002))]);
        sk.lines.push((5, 6));
        sk.curve_of.insert(("line".into(), 3), "l3".into());
        sk.relations.push(crate::features::Relation { kind: 4, groups: vec![vec![Handle { cls: "line".into(), id: 3 }]] });
        sketch_feature(&mut sk, 1, true);
        assert!(sk.offsets.is_empty());
    }

    #[test]
    fn unnamed_offset_takes_the_one_pair_at_the_saved_distance() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.001)), (4, (0.010, 0.001))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.curve_of.extend([(("line".into(), 1), "l1".into()), (("line".into(), 2), "l2".into())]);
        sk.relations = vec![crate::features::Relation { kind: 4, groups: vec![vec![Handle { cls: "line".into(), id: 1 }], vec![Handle { cls: "line".into(), id: 2 }]] }];
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgSkOffsetDim".into(), value: 0.001, handles: vec![] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let d = sketch_feature(&mut sk, 1, true);
        assert!(sk.dims_skipped.is_empty());
        assert!(d["sketch"]["constraints"].as_array().unwrap().iter().any(|c| c["type"] == "point_line_distance" && c["value"] == 1.0));
        // a second pair at the same distance leaves no telling which was offset
        sk.points.extend([(5, (0.0, 0.002)), (6, (0.010, 0.002))]);
        sk.lines.push((5, 6));
        sk.curve_of.insert(("line".into(), 3), "l3".into());
        sk.relations.push(crate::features::Relation { kind: 4, groups: vec![vec![Handle { cls: "line".into(), id: 3 }]] });
        sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.dims_skipped, ["D1 (sgSkOffsetDim)"]);
    }

    #[test]
    fn unnamed_offset_of_several_pairs_is_told_by_a_half_round_end() {
        let mut sk = Sketch::new("S", 0);
        // two pairs 1 apart; only the first is closed by a half round of radius 0.5
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.0, 0.001)), (4, (0.010, 0.001)), (5, (0.0, 0.0005)),
                          (6, (0.0, 0.005)), (7, (0.010, 0.005)), (8, (0.0, 0.006)), (9, (0.010, 0.006))]);
        sk.lines = vec![(1, 2), (3, 4), (6, 7), (8, 9)];
        sk.arcs = vec![(3, 1, 5)];
        sk.curve_of.extend((1..=4).map(|n| (("line".into(), n), format!("l{n}"))));
        sk.relations = (1..=4).map(|id| crate::features::Relation { kind: 4, groups: vec![vec![Handle { cls: "line".into(), id }]] }).collect();
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgSkOffsetDim".into(), value: 0.001, handles: vec![] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let d = sketch_feature(&mut sk, 1, true);
        assert!(sk.dims_skipped.is_empty());
        let held = d["sketch"]["constraints"].as_array().unwrap().iter().filter(|c| c["type"] == "point_line_distance").count();
        assert_eq!(held, 1);
    }

    #[test]
    fn a_distance_to_the_far_side_of_a_circle_holds_a_point_there() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.001, 0.009))]);
        sk.circles = vec![(1, 0.005)];
        sk.raw_point_ids = vec![Some(1), Some(2)];
        sk.curve_of.insert(("arc".into(), 0), "c1".into());
        sk.dims = vec![crate::features::Dim { name: "D1".into(), cls: "sgPntPntVertDist".into(), value: 0.014,
            handles: vec![Handle { cls: "sgPointHandle".into(), id: 1 }, Handle { cls: "sgArcHandle".into(), id: 0 }] }];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let d = sketch_feature(&mut sk, 1, true);
        assert!(sk.dims_skipped.is_empty());
        let side = d["sketch"]["points"].as_array().unwrap().iter().find(|p| p["id"] == "e_D1").unwrap();
        assert_eq!(side["pos"], json!([0.0, -5.0]));
    }

    #[test]
    fn capped_offset_requires_unique_paths_and_a_dimensioned_source() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.010, 0.010)), (4, (0.0, 0.010)),
                          (5, (0.0, -0.001)), (6, (0.011, -0.001)), (7, (0.011, 0.011)), (8, (0.0, 0.011))]);
        sk.lines = vec![(1, 2), (2, 3), (3, 4), (5, 6), (6, 7), (7, 8), (1, 5), (4, 8)];
        for id in 1..=8 { sk.curve_of.insert(("line".into(), id), format!("l{id}")); }
        sk.dims = vec![
            crate::features::Dim { name: "D1".into(), cls: "sgPntLineDist".into(), value: 0.010,
                handles: vec![Handle { cls: "sgPointHandle".into(), id: 2 }, Handle { cls: "sgLineHandle".into(), id: 1 }] },
            crate::features::Dim { name: "D2".into(), cls: "sgSkOffsetDim".into(), value: 0.001, handles: vec![] },
        ];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.offsets[0]["loop"], json!(["l4", "l5", "l6"]));
        assert_eq!(sk.offsets[0]["sources"], json!(["l1", "l2", "l3"]));
        assert_eq!(written["sketch"]["constraints"].as_array().unwrap().iter().filter(|c| c["param"] == "S_D2").count(), 3);
        sk.dims.push(crate::features::Dim { name: "D3".into(), cls: "sgPntLineDist".into(), value: 0.010,
            handles: vec![Handle { cls: "sgLineHandle".into(), id: 4 }] });
        sketch_feature(&mut sk, 1, true);
        assert!(sk.offsets.is_empty());
        sk.dims.pop();
        sk.points.insert(5, (0.0, -0.002));
        sketch_feature(&mut sk, 1, true);
        assert!(sk.offsets.is_empty());
    }

    #[test]
    fn capped_offset_carries_tangent_arcs_with_the_line() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.010, 0.0)), (3, (0.015, 0.005)), (4, (0.010, 0.005)),
                          (5, (0.0, -0.001)), (6, (0.010, -0.001)), (7, (0.016, 0.005))]);
        sk.lines = vec![(1, 2), (5, 6), (1, 5), (3, 7)];
        sk.arcs = vec![(2, 3, 4), (6, 7, 4)];
        for id in 1..=4 { sk.curve_of.insert(("line".into(), id), format!("l{id}")); }
        sk.curve_of.insert(("arc".into(), 1), "a1".into());
        sk.curve_of.insert(("arc".into(), 2), "a2".into());
        sk.dims = vec![
            crate::features::Dim { name: "D1".into(), cls: "sgCircleDim".into(), value: 0.005,
                handles: vec![Handle { cls: "sgArcHandle".into(), id: 1 }] },
            crate::features::Dim { name: "D2".into(), cls: "sgSkOffsetDim".into(), value: 0.001, handles: vec![] },
        ];
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let written = sketch_feature(&mut sk, 1, true);
        assert_eq!(sk.offsets[0]["loop"], json!(["a2", "l2"]));
        assert_eq!(sk.offsets[0]["sources"], json!(["a1", "l1"]));
        assert!(written["sketch"]["constraints"].as_array().unwrap().iter().any(|c| c["type"] == "tangent"));

    }

    #[test]
    fn revolve_uses_a_recorded_line_in_its_owning_sketch() {
        let mut axis_sketch = Sketch::new("Axis", 1);
        axis_sketch.points.extend([(1, (0.0, -1.0)), (2, (0.0, 1.0))]);
        axis_sketch.lines.push((1, 2));
        axis_sketch.curve_of.insert(("line".into(), 0), "l1".into());
        axis_sketch.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut axis = Feature::new("sketch", "Axis", 1, "moProfileFeature_c");
        axis.fid = 2076;
        axis.sketch = Some(axis_sketch);

        let mut profile_sketch = Sketch::new("Profile", 2);
        profile_sketch.points.extend([(1, (2.0, 1.0)), (2, (3.0, 1.0)), (3, (3.0, 2.0)), (4, (2.0, 2.0))]);
        profile_sketch.lines.extend([(1, 2), (2, 3), (3, 4), (4, 1)]);
        for (i, curve) in (0..4u16).zip(1..=4) { profile_sketch.curve_of.insert(("line".into(), i), format!("l{curve}")); }
        profile_sketch.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let mut profile = Feature::new("sketch", "Profile", 2, "moProfileFeature_c");
        profile.fid = 2077;
        profile.sketch = Some(profile_sketch);

        let mut revolve = Feature::new("revolve", "Revolution2", 3, "moRevolution_c");
        revolve.profile = Some("Profile".into());
        revolve.revolve_axis = Some((2076, 0));
        let mut features = vec![axis, profile, revolve];
        let built = super::design("part", &mut features, &Choices::new(), &HashMap::new(), true, &Picks::new(), None);
        let op = built["features"].as_array().unwrap().iter().find(|f| f["name"] == "Revolution2").unwrap();
        assert_eq!(op["axis"], json!({"type":"sketch_line", "sketch":1, "curve":"l1"}));
    }
}
