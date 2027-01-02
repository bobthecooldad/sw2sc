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
use crate::features::{ribs, Feature, FrameMemberData, FrameMemberOrientation, Handle, Sketch, V3};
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

fn frame_member_command(id: i64, name: &str, sketch: i64, member: &FrameMemberData, orientation: FrameMemberOrientation) -> Value {
    let mut profile = json!({"kind": member.profile_kind});
    let mut dimensions = member.dimensions.clone();
    if orientation.swap_dimensions {
        let width = dimensions.get("width").cloned();
        let height = dimensions.get("height").cloned();
        if let (Some(width), Some(height)) = (width, height) {
            dimensions.insert("width".into(), height);
            dimensions.insert("height".into(), width);
        }
    }
    for (field, (dimension, _)) in &dimensions {
        profile[field] = json!(param_name(name, dimension));
    }
    json!({"id": id, "name": name, "type": "frame_member", "suppressed": false,
        "sketch": sketch, "lines": [member.line], "profile": profile, "corner": "none",
        "anchor": "bottom_left", "angle": orientation.angle_deg, "mirror": orientation.mirror,
        "up": "Z", "body_name": name})
}

fn frame_member_parameters(feature: &Feature) -> Vec<Value> {
    feature.frame_member.as_ref().map_or_else(Vec::new, |member| {
        member.dimensions.values().map(|(dimension, value)| {
            json!({"name": param_name(&feature.name, dimension), "expr": repr(round(*value, 9)), "model": true, "unit": "mm"})
        }).collect()
    })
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
            contours: vec![vec![Segment { kind: 1, points: vec![[0.5,0.0,0.0],[1.5,0.0,0.0]] }]],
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

#[cfg(test)]
mod frame_member_tests {
    use super::*;

    #[test]
    fn frame_member_writes_profile_dimensions_as_editable_parameters() {
        let mut member = FrameMemberData { line: "l3".into(), profile_kind: "angle".into(), ..Default::default() };
        member.dimensions.extend([
            ("width".into(), ("b".into(), 50.0)), ("height".into(), ("a".into(), 50.0)),
            ("thickness".into(), ("t".into(), 3.0)), ("root_radius".into(), ("r1".into(), 6.0)),
            ("toe_radius".into(), ("r2".into(), 3.0)),
        ]);
        let feature = Feature { frame_member: Some(member.clone()), ..Feature::new("framemember", "Member", 0, "moWeldMemberFeat_c") };
        let orientation = FrameMemberOrientation { angle_deg: -90.0, swap_dimensions: false, mirror: false };
        let command = frame_member_command(7, "Member", 3, &member, orientation);
        assert_eq!(command["type"], "frame_member");
        assert_eq!(command["sketch"], 3);
        assert_eq!(command["lines"], json!(["l3"]));
        assert_eq!(command["profile"]["width"], "Member_b");
        assert_eq!(command["profile"]["height"], "Member_a");
        assert_eq!(frame_member_parameters(&feature).len(), 5);
    }

    #[test]
    fn frame_member_swaps_only_width_and_height_parameter_links() {
        let mut member = FrameMemberData { line: "l1".into(), profile_kind: "angle".into(), ..Default::default() };
        member.dimensions.extend([("width".into(), ("a".into(), 60.0)), ("height".into(), ("b".into(), 30.0))]);
        let orientation = FrameMemberOrientation { angle_deg: 90.0, swap_dimensions: true, mirror: false };
        let command = frame_member_command(9, "Member", 2, &member, orientation);
        assert_eq!(command["profile"]["width"], "Member_b");
        assert_eq!(command["profile"]["height"], "Member_a");
    }

    #[test]
    fn frame_member_uses_the_orientation_for_the_selected_path_plane() {
        let mut sketch = Sketch::new("Path", 0);
        sketch.points.extend([(1, (0.0, 0.0)), (2, (0.0, 1.0))]);
        sketch.lines.push((1, 2));
        sketch.add_plane(&(crate::features::FRONT, [0.0; 3]), "first", false);
        sketch.add_plane(&(crate::features::STANDARD_PLANES[2], [0.0; 3]), "second", false);
        let mut path = Feature::new("sketch", "Path", 0, "moProfileFeature_c");
        path.sketch = Some(sketch);
        let mut member = FrameMemberData { line: "l1".into(), profile_kind: "angle".into(), ..Default::default() };
        member.dimensions.insert("width".into(), ("a".into(), 50.0));
        member.dimensions.insert("height".into(), ("b".into(), 50.0));
        member.orientations.extend([
            (0, FrameMemberOrientation { angle_deg: 90.0, swap_dimensions: false, mirror: true }),
            (1, FrameMemberOrientation { angle_deg: 90.0, swap_dimensions: false, mirror: false }),
        ]);
        let mut feature = Feature::new("framemember", "Member", 2, "moWeldMemberFeat_c");
        feature.path = Some("Path".into());
        feature.frame_member = Some(member);
        let selected = [("Path".to_string(), 1usize)].into_iter().collect();
        let mut features = vec![path, feature];
        let written = design("Part", &mut features, &Choices::new(), &selected, true, &Picks::new(), None);
        let command = written["features"].as_array().unwrap().iter().find(|f| f["type"] == "frame_member").unwrap();
        assert_eq!(command["angle"], 90.0);
        assert_eq!(command["mirror"], false);
    }
}

mod sketch_feature;
pub use sketch_feature::*;
mod dimensions;
use dimensions::*;
mod sketch_patterns;
use sketch_patterns::*;
mod record_dimensions;
use record_dimensions::*;
mod run_dimensions;
use run_dimensions::*;
mod constraints;
use constraints::*;
mod offsets;
use offsets::*;
mod relations;
use relations::*;
mod loops;
pub use loops::*;
mod paths;
mod thin_side;
pub use paths::*;
mod features;
pub use features::*;
mod copies;
pub(crate) use copies::*;
mod tail;
pub use tail::*;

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
    fn equal_unnamed_offsets_take_one_separate_pair_each() {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend([(1, (0.0, 0.001)), (2, (0.010, 0.001)), (3, (0.0, 0.004)), (4, (0.010, 0.004)),
                          (5, (0.0, -0.001)), (6, (0.010, -0.001)), (7, (0.0, -0.004)), (8, (0.010, -0.004))]);
        sk.lines = vec![(1, 2), (3, 4), (5, 6), (7, 8)];
        sk.curve_of.extend((1..=4).map(|n| (("line".into(), n), format!("l{n}"))));
        sk.relations = (1..=4).map(|id| crate::features::Relation { kind: 4, groups: vec![vec![Handle { cls: "line".into(), id }]] }).collect();
        sk.dims = ["D1", "D2"].map(|n| crate::features::Dim { name: n.into(), cls: "sgSkOffsetDim".into(), value: 0.003, handles: vec![] }).to_vec();
        sk.add_plane(&(crate::features::FRONT, [0.0; 3]), "test", false);
        let d = sketch_feature(&mut sk, 1, true);
        assert!(sk.dims_skipped.is_empty());
        let held = d["sketch"]["constraints"].as_array().unwrap().iter().filter(|c| c["type"] == "point_line_distance").count();
        assert_eq!(held, 2);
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
