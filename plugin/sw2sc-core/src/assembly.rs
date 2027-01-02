//! A SolidWorks assembly as a SolidCraft design (port of `sw2sc/model.py`'s tree and
//! `sw2sc/solidcraft.py`'s assembly conversion): each part or subassembly a component, each
//! placed instance an occurrence where SolidWorks placed it, each part's solid an import feature.
//!
//! `swXmlContents/COMPINSTANCETREE` holds the whole nested tree: the files referenced, every part
//! and subassembly definition (`swModel`) and each instance placed in a definition
//! (`swReference`, with its 4×4 transform in metres and its suppressed and hidden flags). The
//! transform is four groups of four: the images of X, Y and Z, then the translation; SolidCraft's
//! occurrence transform has the same layout (`m[column][row]`) in millimetres.

use std::collections::{BTreeMap, HashMap, HashSet};

use regex::Regex;
use serde_json::{json, Value};

use crate::convert::{Report, FORMAT, METADATA_KEY};
use crate::features::read::unescape;
use crate::mates::Entity;
use crate::step::{part_to_step, VERSION};
use crate::swfile::SwFile;

mod tree;
pub use tree::*;
mod convert;
pub use convert::*;
mod geometry;
use geometry::*;
mod saved_faces;
use saved_faces::*;
mod recover;
use recover::*;
mod mate_faces;
use mate_faces::*;
mod joints;
pub use joints::*;
mod patterns;
pub use patterns::*;

#[cfg(test)]
mod tests {
    use super::{coaxial, explicit_face_identity, explicit_parallel_pair_holds, joint_for_check, legacy_owner_issue, lookup_paths, outer_centre, parse_tree, placement, saved_path_ends, split_missing, unique_legacy_pair, unique_saved_round, unique_saved_surface};

    struct AlwaysEvaluates;
    impl crate::verify::Evaluator for AlwaysEvaluates {
        fn evaluate(&mut self, _design: &serde_json::Value) -> Option<crate::verify::Eval> {
            Some(crate::verify::Eval {
                volume: Some(1.0), area: Some(6.0), lo: Some([0.0; 3]), hi: Some([1.0; 3]),
                errors: vec![], failed: vec![], com: Some([0.5; 3]), bodies: vec!["mock".into()],
                names: vec!["mock".into()], coms: vec![Some([0.5; 3])], boxes: vec![Some([0.0, 0.0, 0.0, 1.0, 1.0, 1.0])], volumes: vec![Some(1.0)],
            })
        }
        fn edges(&mut self, _design: &serde_json::Value) -> Option<serde_json::Value> { None }
        fn faces(&mut self, _design: &serde_json::Value) -> Option<serde_json::Value> { None }
        fn difference_volume(&mut self, _target: &serde_json::Value, _tool: &serde_json::Value) -> Option<f64> { None }
        fn now(&self) -> f64 { 0.0 }
    }

    fn frame_design(tree: &super::Tree) -> serde_json::Value {
        use std::collections::{HashMap, HashSet, VecDeque};
        use serde_json::json;
        let mut components = vec![json!({"id": 0, "name": "root", "parent": 0})];
        let mut occurrences = Vec::new();
        let mut comp_of = HashMap::from([(tree.root.clone(), 0i64)]);
        let mut queue = VecDeque::from([(tree.root.clone(), 0i64, 0usize)]);
        let mut expanded = HashSet::new();
        let mut next = 1i64;
        while let Some((mid, parent_component, depth)) = queue.pop_front() {
            if !expanded.insert(mid.clone()) || depth > super::MAX_DEPTH { continue; }
            let Some(model) = tree.models.get(&mid) else { continue };
            for inst in &model.instances {
                let Some(child) = tree.models.get(&inst.model) else { continue };
                let Some(transform) = placement(&inst.transform) else { continue };
                let component = *comp_of.entry(inst.model.clone()).or_insert_with(|| {
                    let id = next;
                    next += 1;
                    components.push(json!({"id": id, "name": child.name, "parent": parent_component}));
                    id
                });
                let id = next;
                next += 1;
                occurrences.push(json!({"id": id, "component": component, "parent": parent_component,
                    "name": format!("{}:{}", inst.name, inst.number), "transform": transform, "grounded": parent_component == 0}));
                queue.push_back((inst.model.clone(), component, depth + 1));
            }
        }
        json!({"format": super::FORMAT, "name": "frame probe", "units": "mm", "params": [], "components": components,
            "occurrences": occurrences, "features": [], "next_id": next})
    }

    #[test]
    fn explicit_surface_ids_and_ambiguous_saved_geometry_are_rejected() {
        assert_eq!(explicit_face_identity("moSimpleSurfIdRep_c,39,31"), Some((39, 31)));
        assert_eq!(explicit_face_identity("moFromSktEntSurfIdRep_c,58,30"), Some((58, 30)));
        assert_eq!(explicit_face_identity("moFromSktEnt3IntSurfIdRep_c,404,7,-1,0"), None);
        assert_eq!(explicit_face_identity("moSimpleSurfIdRep_c,39,31,extra"), None);
        let one = ([0.0; 3], [0.0, 0.0, 1.0], 1.0);
        assert_eq!(unique_saved_round(&std::collections::HashSet::from([1]), 1, &[one]), Some(one));
        assert_eq!(unique_saved_round(&std::collections::HashSet::from([1]), 2, &[one]), None);
        assert_eq!(unique_saved_round(&std::collections::HashSet::from([1]), 2, &[one, one]), None);
        assert_eq!(unique_saved_round(&std::collections::HashSet::from([1, 2]), 2, &[one]), None);
        assert_eq!(unique_saved_round(&std::collections::HashSet::new(), 0, &[]), None);
        let plane = ("plane", [0.0; 3], [0.0, 0.0, 1.0], None);
        assert_eq!(unique_saved_surface(&std::collections::HashSet::from([1]), 1, &[plane]), Some(plane));
        assert_eq!(unique_saved_surface(&std::collections::HashSet::from([1]), 2, &[plane]), None);
        assert_eq!(unique_saved_surface(&std::collections::HashSet::from([1, 2]), 2, &[plane]), None);
        assert_eq!(unique_saved_surface(&std::collections::HashSet::from([1]), 1, &[plane, plane]), None);
    }

    #[test]
    fn explicit_parallel_recovery_requires_parallel_planar_sides() {
        let plane = |dir| Entity { kind: "plane", component: None, face: None, point: [0.0; 3], dir, radius: None };
        let cylinder = Entity { kind: "cylinder", component: None, face: None, point: [0.0; 3], dir: [0.0, 0.0, 1.0], radius: Some(2.0) };
        assert!(explicit_parallel_pair_holds(&plane([0.0, 0.0, 1.0]), &plane([0.0, 0.0, -1.0])));
        assert!(!explicit_parallel_pair_holds(&plane([0.0, 0.0, 1.0]), &plane([0.0, 1.0, 0.0])));
        assert!(!explicit_parallel_pair_holds(&plane([0.0, 0.0, 1.0]), &cylinder));
    }
    #[test]
    fn explicit_coincident_faces_must_already_meet_at_kernel_precision() {
        let plane = |point, dir| crate::mates::Entity { kind: "plane", component: None, face: None, point, dir, radius: None };
        let cylinder = |point, dir| crate::mates::Entity { kind: "cylinder", component: None, face: None, point, dir, radius: Some(5.0) };
        assert!(super::explicit_coincident_holds(&plane([0.0; 3], [0.0, 0.0, 1.0]), &plane([10.0, 0.0, 0.0], [0.0, 0.0, -1.0]), false));
        assert!(!super::explicit_coincident_holds(&plane([0.0; 3], [0.0, 0.0, 1.0]), &plane([10.0, 0.0, 5e-7], [0.0, 0.0, 1.0]), false));
        assert!(!super::explicit_coincident_holds(&cylinder([0.0; 3], [0.0, 0.0, 1.0]), &cylinder([0.0, 0.0, 10.0], [0.0, 0.0, -1.0]), false));
        assert!(!super::explicit_coincident_holds(&cylinder([0.0; 3], [0.0, 0.0, 1.0]), &cylinder([5e-7, 0.0, 10.0], [0.0, 0.0, 1.0]), false));
        assert!(super::explicit_coincident_holds(&plane([0.0; 3], [0.0, 0.0, 1.0]), &cylinder([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]), true));
        assert!(!super::explicit_coincident_holds(&plane([0.0; 3], [0.0, 0.0, 1.0]), &cylinder([1.0, 0.0, 5e-7], [1.0, 0.0, 0.0]), true));
    }

    /// Optional research-only corpus sweep. It runs only when the caller explicitly supplies
    /// both approved public roots; saved paths are resolved by basename inside those roots.
    #[test]
    fn public_mate_simple_surface_sweep() {
        use std::collections::HashMap;
        use std::path::{Path, PathBuf};
        use serde_json::{json, Value};
        use crate::mates::read;
        use crate::swfile::SwFile;
        let Some(roots) = std::env::var_os("SW2SC_MATE_PROBE_ROOTS") else { return };
        let roots: Vec<PathBuf> = roots.to_string_lossy().split(';').map(PathBuf::from).collect();
        if roots.len() != 2 || roots.iter().any(|r| !r.is_dir()) { return; }
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() { walk(&p, out); }
                else if !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("~$")) { out.push(p); }
            }
        }
        let mut files = Vec::new();
        for root in &roots { walk(root, &mut files); }
        let mut by_name: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for p in &files {
            if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("sldprt") || x.eq_ignore_ascii_case("sldasm")) { continue; }
            if let Some(name) = p.file_name() { by_name.entry(name.to_string_lossy().to_lowercase()).or_default().push(p.clone()); }
        }
        let assemblies: Vec<_> = files.iter().filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("sldasm"))).cloned().collect();
        let (mut total_mates, mut total_pairs, mut before_entities, mut old_entities, mut combined_entities, mut eligible, mut old_pairs, mut combined_pairs, mut simple_delta, mut old_frame_emitted, mut combined_frame_emitted, mut same_owner_pairs, mut different_owner_pairs, mut recovered_top_gate_rejects) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
        let mut old_kinds = HashMap::<String, usize>::new();
        let mut combined_kinds = HashMap::<String, usize>::new();
        let mut delta_names = Vec::new();
        for path in &assemblies {
            let Ok(sw) = SwFile::open(path) else { continue };
            let Some(tree) = super::tree(&sw) else { continue };
            let Some(root) = tree.models.get(&tree.root) else { continue };
            let occs: Vec<Value> = root.instances.iter().enumerate().filter_map(|(i, inst)| {
                let transform = super::placement(&inst.transform)?;
                Some(json!({"id": i as i64 + 1, "parent": 0, "component": i as i64 + 1,
                    "name": format!("{}:{}", inst.name, inst.number), "transform": transform, "grounded": true}))
            }).collect();
            let base = read(&sw);
            total_mates += base.len();
            total_pairs += base.iter().filter(|m| m.side_refs.len() == 2).count();
            before_entities += base.iter().map(|m| m.entities.len()).sum::<usize>();
            eligible += base.iter().filter(|m| m.kind == "Concentric" && m.entities.len() < 2 && m.side_refs.len() == 2
                && m.side_refs.iter().any(|s| s.face.starts_with("moSimpleSurfIdRep_c,"))).count();
            let mut old = base.clone();
            let mut combined = base.clone();
            let assembly_dir = path.parent().unwrap_or(Path::new("."));
            let mut open = |saved: &str| {
                let name = Path::new(saved).file_name()?.to_string_lossy().to_lowercase();
                let all = by_name.get(&name)?;
                let local: Vec<_> = all.iter().filter(|p| p.starts_with(assembly_dir)).collect();
                let found = if local.len() == 1 { Some(local[0]) } else if local.is_empty() && all.len() == 1 { Some(&all[0]) } else { None }?;
                if !roots.iter().any(|r| found.starts_with(r)) { return None; }
                SwFile::open(found).ok()
            };
            super::recover_explicit_concentric_sides(&sw, &mut old, &occs, &mut open, &|| false);
            super::recover_explicit_concentric_sides(&sw, &mut combined, &occs, &mut open, &|| false);
            super::recover_explicit_simple_concentric_sides(&sw, &mut combined, &occs, &mut open, &|| false);
            old_entities += old.iter().map(|m| m.entities.len()).sum::<usize>();
            combined_entities += combined.iter().map(|m| m.entities.len()).sum::<usize>();
            for (i, ((before, old_mate), candidate)) in base.iter().zip(&old).zip(&combined).enumerate() {
                let _ = i;
                if before.entities.len() < 2 && old_mate.entities.len() == 2 {
                    old_pairs += 1;
                    *old_kinds.entry(old_mate.kind.clone()).or_default() += 1;
                }
                if before.entities.len() < 2 && candidate.entities.len() == 2 {
                    combined_pairs += 1;
                    *combined_kinds.entry(candidate.kind.clone()).or_default() += 1;
                    if candidate.entities[0].component == candidate.entities[1].component {
                        same_owner_pairs += 1;
                    } else {
                        different_owner_pairs += 1;
                    }
                }
                if old_mate.entities.len() < 2 && candidate.entities.len() == 2
                    && candidate.kind == "Concentric" && candidate.side_refs.len() == 2
                    && candidate.side_refs.iter().any(|s| s.face.starts_with("moSimpleSurfIdRep_c,")) {
                    simple_delta += 1;
                    delta_names.push(format!("{}:{}", path.file_name().unwrap().to_string_lossy(), candidate.name));
                }
            }
            let mut old_design = frame_design(&tree);
            let mut combined_design = old_design.clone();
            let mut old_eval = AlwaysEvaluates;
            let mut combined_eval = AlwaysEvaluates;
            old_frame_emitted += super::joints(&sw, &mut old_design, &mut old_eval, &mut open, true, false).0;
            let (frame_count, frame_skipped) = super::add_joints_on_frames(&sw, &mut combined_design, &mut combined_eval, &mut open);
            combined_frame_emitted += frame_count;
            recovered_top_gate_rejects += combined.iter().filter(|m| m.entities.len() == 2)
                .filter(|m| frame_skipped.iter().any(|(name, why)| name == &m.name && why == "both its sides are in one subassembly, which stays rigid")).count();
        }
        eprintln!("mate-simple-sweep assemblies={} mates={} side_ref_pairs={} before_entities={} old_entities={} combined_entities={} eligible_simple_concentric={} old_only_pairs={} combined_pairs={} incremental_simple_pairs={} no_resolver_ablation=0 old_kinds={:?} combined_kinds={:?} incremental_names={:?} same_owner_pairs={} different_owner_pairs={} recovered_top_gate_rejects={} mock_frame_source_emission_old={} mock_frame_source_emission_combined={} mock_frame_delta={}",
            assemblies.len(), total_mates, total_pairs, before_entities, old_entities, combined_entities, eligible, old_pairs, combined_pairs, simple_delta, old_kinds, combined_kinds, delta_names, same_owner_pairs, different_owner_pairs, recovered_top_gate_rejects, old_frame_emitted, combined_frame_emitted, combined_frame_emitted.saturating_sub(old_frame_emitted));
        assert_eq!(assemblies.len(), 54);
        assert_eq!(total_mates, 1622);
        assert_eq!(total_pairs, 672);
        assert!(combined_pairs >= old_pairs);
        assert_eq!(combined_pairs - old_pairs, simple_delta);
        assert!(combined_frame_emitted >= old_frame_emitted);
    }

    #[test]
    fn only_local_linear_and_circular_patterns_are_component_patterns() {
        assert_eq!(super::local_pattern("Local Linear Pattern"), Some(false));
        assert_eq!(super::local_pattern("Local Circular Pattern"), Some(true));
        assert_eq!(super::local_pattern("Linear Pattern"), None);
        assert_eq!(super::local_pattern("Local Sketch Pattern"), None);
    }

    #[test]
    fn legacy_owner_does_not_bind_an_unplaced_part_to_its_copy() {
        use crate::mates::FaceKey;
        use std::collections::HashMap;
        let key = FaceKey { feature: 1, stamp: 10, local: 0 };
        let owners = HashMap::from([(key, r"c:\source.sldprt".to_string())]);
        let mut placed = HashMap::from([(r"c:\copy.sldprt".to_string(), vec![1])]);
        assert!(legacy_owner_issue(&[key], &owners, &placed).unwrap().contains("absent"));
        placed.insert(r"c:\source.sldprt".to_string(), vec![2]);
        assert!(legacy_owner_issue(&[key], &owners, &placed).is_none());
        placed.insert(r"c:\source.sldprt".to_string(), vec![2, 3]);
        assert!(legacy_owner_issue(&[key], &owners, &placed).unwrap().contains("multiple"));
        assert!(legacy_owner_issue(&[key], &HashMap::new(), &placed).unwrap().contains("resolved"));
    }
    use crate::mates::Entity;
    use serde_json::json;

    #[test]
    fn unverified_face_snaps_use_the_saved_local_frames() {
        let faces = serde_json::json!({"a": {"occurrence": 1, "snap": {"type": "face_center", "face": "F1:face:1"}},
                                       "b": {"occurrence": 2, "snap": {"type": "circle_center", "face": "F2:face:2"}}});
        let frames = serde_json::json!({"a": {"occurrence": 1, "snap": {"type": "frame", "origin": [1, 2, 3], "z": [0, 0, 1]}},
                                        "b": {"occurrence": 2, "snap": {"type": "frame", "origin": [4, 5, 6], "z": [1, 0, 0]}}});
        assert_eq!(joint_for_check(faces.clone(), &frames, false), frames);
        assert_eq!(joint_for_check(faces.clone(), &frames, true), faces);
    }

    #[test]
    fn legacy_planes_require_one_pair_in_the_saved_placement() {
        let plane = |z, dir| Entity { kind: "plane", component: None, face: None, point: [0.0, 0.0, z], dir, radius: None };
        let a = plane(2.0, [0.0, 0.0, 1.0]);
        let b = plane(2.0, [0.0, 0.0, -1.0]);
        let off = plane(3.0, [0.0, 0.0, 1.0]);
        assert!(unique_legacy_pair(&[a.clone()], &[b.clone()]).is_some());
        assert!(unique_legacy_pair(&[a.clone(), off.clone()], &[b.clone()]).is_none());
        assert!(unique_legacy_pair(&[a.clone(), a], &[b.clone()]).is_none());
        assert!(unique_legacy_pair(&[off], &[b]).is_none());
    }

    #[test]
    fn circular_edges_require_equal_radius_and_coaxial_cylinders() {
        let a = ([1.0, 2.0, 3.0], [0.0, 0.0, 1.0], 4.0);
        assert!(coaxial(a, ([1.0, 2.0, 12.0], [0.0, 0.0, -1.0], 4.0)));
        assert!(!coaxial(a, ([1.1, 2.0, 12.0], [0.0, 0.0, 1.0], 4.0)));
        assert!(!coaxial(a, ([1.0, 2.0, 12.0], [0.0, 0.0, 1.0], 4.1)));
        assert!(!coaxial(a, ([1.0, 2.0, 12.0], [0.0, 1.0, 0.0], 4.0)));
    }

    #[test]
    fn assembly_root_uses_document_order() {
        let models = r#"<swModel id="child"/><swModel id="first"><swReference swModelRef="child"/></swModel><swModel id="second"/>"#;
        let root = |s: &str| parse_tree(&format!("<root>{s}</root>")).unwrap().root;
        assert_eq!(root(models), "first");
        let configs = r#"<swConfiguration swModelRef="missing" swMostRecentConfiguration="YES"/><swConfiguration swModelRef="first"/><swConfiguration swModelRef="second"/>"#;
        assert_eq!(root(&format!("{models}{configs}")), "first");
        assert_eq!(root(&format!(r#"{models}{configs}<swConfiguration swModelRef="second" swMostRecentConfiguration="YES"/>"#)), "second");
        let cycle = r#"<swModel id="a"><swReference swModelRef="b"/></swModel><swModel id="b"><swReference swModelRef="a"/></swModel>"#;
        assert_eq!(root(cycle), "a");
        assert_eq!(root("<swModel id='a'/><swModel id='b'/><swConfiguration swModelRef = 'b'/>"), "b");
    }

    #[test]
    fn invalid_instance_data_does_not_become_a_placement() {
        let xml = r#"<root><swModel id="root">
            <swReference swModelRef="child" swReferenceNumber="bad" swTransform="1 bad"/>
            <swReference swModelRef="child" swReferenceNumber="9223372036854775808"/>
            <swReference swModelRef="child" swReferenceNumber="-12"/>
            </swModel><swModel id="child"/></root>"#;
        let tree = parse_tree(xml).unwrap();
        let refs = &tree.models["root"].instances;
        assert_eq!(refs.iter().map(|r| r.number).collect::<Vec<_>>(), vec![0, 0, -12]);
        assert!(placement(&refs[0].transform).is_none());
        assert!(placement(&refs[1].transform).is_some());
    }

    #[test]
    fn placement_rejects_reflections_scales_and_nonfinite_values() {
        let identity = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        for (index, value) in [(0, 2.0), (10, -1.0), (3, f64::NAN), (12, f64::INFINITY), (14, 1e7)] {
            let mut t = identity;
            t[index] = value;
            assert!(placement(&t).is_none());
        }
        assert!(placement(&[1.0]).is_none());
        let mut t = identity;
        (t[0], t[1], t[4], t[5]) = (0.0, 1.000001, -1.0, 0.0);
        t[12..15].copy_from_slice(&[0.1, -0.2, 0.3]);
        assert_eq!(placement(&t).unwrap(), json!([[0.0, 1.0, 0.0, 0.0], [-1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [100.0, -200.0, 300.0, 1.0]]));
    }

    #[test]
    fn a_part_saved_elsewhere_is_looked_for_by_its_path_ends() {
        assert_eq!(saved_path_ends(r"C:\Data\bought\maker\a.SLDPRT"), vec!["Data/bought/maker/a.SLDPRT", "bought/maker/a.SLDPRT", "maker/a.SLDPRT"]);
        assert_eq!(saved_path_ends(r"a.SLDPRT"), Vec::<String>::new());
    }

    #[test]
    fn a_part_is_looked_for_at_its_saved_path_before_its_name() {
        // (a copy of the part with the same name in a subfolder must not win)
        assert_eq!(
            lookup_paths(r"C:\data\machine\top.SLDASM", r"C:\Data\Machine\a.SLDPRT"),
            vec!["a.SLDPRT", "Data/Machine/a.SLDPRT", "Machine/a.SLDPRT", "a.SLDPRT"]
        );
        assert_eq!(lookup_paths(r"C:\data\machine\top.SLDASM", r"D:\x\a.SLDPRT"), vec!["x/a.SLDPRT", "a.SLDPRT"]);
        assert_eq!(lookup_paths("", "a.SLDPRT"), vec!["a.SLDPRT"]);
    }

    #[test]
    fn parts_saved_outside_the_assembly_folder_are_said_apart() {
        let (out, gone) = split_missing(
            r"C:\data\machine\top.SLDASM",
            vec![r"C:\data\bought\maker\a.sldprt".into(), r"C:\data\machine\sub\b.SLDPRT".into(), r"D:\elsewhere\c.SLDPRT".into(), r"C:\data\d.SLDPRT".into(), r"C:\data\bought\maker\a.sldprt".into()],
        );
        assert_eq!(out, vec![r"a.sldprt (saved in C:\data\bought\maker)".to_string(), r"d.SLDPRT (saved in C:\data)".to_string()]);
        assert_eq!(gone, vec!["b.SLDPRT".to_string(), "c.SLDPRT".to_string()]);
    }

    #[test]
    fn distance_recovery_requires_parallel_planes_at_the_saved_value() {
        let a = crate::mates::Entity { kind: "plane", component: None, face: None, point: [0.0, 0.0, 0.0], dir: [0.0, 0.0, 1.0], radius: None };
        let b = crate::mates::Entity { kind: "plane", component: None, face: None, point: [2.0, 3.0, 10.0], dir: [0.0, 0.0, -1.0], radius: None };
        assert!(super::distance_planes_match(&a, &b, 10.0, 0.001));
        assert!(!super::distance_planes_match(&a, &b, 10.002, 0.001));
        let skew = crate::mates::Entity { dir: [1.0, 0.0, 0.0], ..b.clone() };
        assert!(!super::distance_planes_match(&a, &skew, 10.0, 0.001));
    }

    #[test]
    fn a_face_is_snapped_at_the_centre_of_its_outer_boundary() {
        // a 100 x 100 plate with a hole of radius 20 off its middle (as SolidCraft gives them)
        let face = json!({"name": "F1:+z", "plane_normal": [0.0, 0.0, 1.0], "centroid": [47.1467, 47.1467, 5.0]});
        let e = |n: &str, s: [f64; 3], m: [f64; 3], t: [f64; 3]| json!({"name": n, "start": s, "mid": m, "end": t});
        let edges = vec![
            e("F1:+z|F1:-x", [0.0, 100.0, 5.0], [0.0, 50.0, 5.0], [0.0, 0.0, 5.0]),
            e("F1:+z|F1:-y", [0.0, 0.0, 5.0], [50.0, 0.0, 5.0], [100.0, 0.0, 5.0]),
            e("F1:+x|F1:+z", [100.0, 0.0, 5.0], [100.0, 50.0, 5.0], [100.0, 100.0, 5.0]),
            e("F1:+y|F1:+z", [100.0, 100.0, 5.0], [50.0, 100.0, 5.0], [0.0, 100.0, 5.0]),
            e("F1:+z|F2:side", [86.3574, 81.5081, 5.0], [53.6426, 58.4919, 5.0], [86.3574, 81.5081, 5.0]),
            e("F1:-z|F1:-x", [0.0, 100.0, 0.0], [0.0, 50.0, 0.0], [0.0, 0.0, 0.0]),
        ];
        let c = outer_centre(&face, &edges).unwrap();
        assert!((c[0] - 50.0).abs() < 1e-6 && (c[1] - 50.0).abs() < 1e-6 && (c[2] - 5.0).abs() < 1e-9, "{c:?}");
        // an L: the centre of its area, not of its box
        let face = json!({"name": "F1:+z", "plane_normal": [0.0, 0.0, 1.0], "centroid": [35.0, 25.0, 5.0]});
        let pts = [[0.0, 0.0], [100.0, 0.0], [100.0, 20.0], [20.0, 20.0], [20.0, 80.0], [0.0, 80.0]];
        let edges: Vec<_> = (0..6).map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % 6]);
            e("F1:+z|F1:s", [a[0], a[1], 5.0], [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0, 5.0], [b[0], b[1], 5.0])
        }).collect();
        let c = outer_centre(&face, &edges).unwrap();
        assert!((c[0] - 35.0).abs() < 1e-6 && (c[1] - 25.0).abs() < 1e-6, "{c:?}");
    }
}
