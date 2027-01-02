//! A SolidWorks assembly as a folder of linked SolidCraft files: each part file one `.scprt`,
//! each subassembly one `.scasm` that links its children, and the assembly itself on top, with
//! the tree and the names SolidWorks has. An importer plugin hands over a single design, so
//! this runs beside SolidCraft, through `solidcraft-cli`: SolidCraft itself writes every link.
//!
//! `plan` lists the files to write from the assembly's component tree; `import` writes the
//! parts, then the assemblies from the bottom up, and reads the top one back to compare where
//! every part sits with where SolidWorks placed it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::assembly::{add_joints_on_frames, add_patterns, local_patterns, attrs, basename, colour_of, convert_assembly, lookup_paths, placement, stem, tree, Tree};
use crate::cli::CliEvaluator;
use crate::container::Container;
use crate::convert::{convert_part, convert_solid, Report, METADATA_KEY};
use crate::fasteners;
use crate::step::{configurations_with_solid, keep_configuration, VERSION};
use crate::swfile::SwFile;

const MAX_DEPTH: usize = 32;
/// The most placements a link keeps with its components (SolidCraft's own limit).
const MAX_PLACEMENTS: usize = 20_000;
/// How far (mm, and as a rotation's entries) a placement may be off where SolidWorks has it.
const PLACE_TOL: f64 = 1e-3;

mod files;
pub use files::*;
mod plan;
pub use plan::*;
mod run;
pub use run::*;
mod part;
use part::*;
mod writer;
use writer::*;
mod import;
pub use import::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::{Instance, Model};

    fn at(x: f64) -> Vec<f64> {
        // (the axes, then the offset in metres, four numbers each)
        vec![1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., x, 0., 0., 1.]
    }

    fn inst(name: &str, number: i64, model: &str, transform: Vec<f64>) -> Instance {
        Instance { name: name.into(), number, model: model.into(), suppressed: false, hidden: false, transform }
    }

    fn model(id: &str, file: &str, conf: (&str, usize), instances: Vec<Instance>) -> Model {
        let doc_type = if file.ends_with("sldasm") { "ASSEMBLY" } else { "PART" };
        Model { id: id.into(), name: file.into(), configuration: conf.0.into(), configuration_id: Some(conf.1), bounds: None, file: format!("X:\\work\\{file}"), doc_type: doc_type.into(), instances }
    }

    fn tree_of(models: Vec<Model>) -> Tree {
        Tree { root: models[0].id.clone(), models: models.into_iter().map(|m| (m.id.clone(), m)).collect() }
    }

    fn found(f: &str) -> Option<PathBuf> {
        Some(PathBuf::from(basename(f)))
    }

    /// A machine of a frame placed once and a wheel placed twice, both with grommets.
    fn machine() -> Tree {
        let mut hidden = inst("grommet", 1, "4", at(0.0));
        hidden.hidden = true;
        tree_of(vec![
            model("1", "machine.sldasm", ("Default", 0), vec![inst("wheel", 1, "2", at(0.1)), inst("wheel", 2, "2", at(0.2)), inst("shim", 1, "3", at(0.0)), inst("grommet", 1, "5", at(0.0))]),
            model("2", "wheel.sldasm", ("Default", 0), vec![hidden, inst("grommet", 2, "4", at(0.3))]),
            model("3", "shim.sldprt", ("Default", 0), vec![]),
            model("4", "grommet.sldprt", ("grommet M8", 1), vec![]),
            model("5", "grommet.sldprt", ("wide", 2), vec![]),
        ])
    }

    fn outs(p: &Plan) -> (Vec<&str>, Vec<&str>) {
        let mut parts: Vec<&str> = p.parts.iter().map(|d| d.out.as_str()).collect();
        parts.sort();
        (parts, p.assemblies.iter().map(|a| a.doc.out.as_str()).collect())
    }

    /// A part file that lists `names` as configurations 0, 1, ... and holds solids of `solids`.
    fn listed(names: &'static [&'static str], solids: &'static [usize]) -> impl Fn(&Path) -> Configs {
        move |_| Configs { ids: names.iter().enumerate().map(|(i, n)| (n.to_string(), i)).collect(), solids: solids.to_vec() }
    }

    const SIZES: &[&str] = &["Default", "grommet M8", "wide"];

    #[test]
    fn a_configuration_s_solid_is_found_by_its_name() {
        // (renumbered since the assembly was saved: the part's own list is the one that holds)
        let part = Configs { ids: vec![("short".into(), 45), ("long".into(), 38)], solids: vec![38, 45] };
        assert_eq!((part.solid_for("short"), part.solid_for("long")), (Some(45), Some(38)));
        // no solid of its own, or a name the part doesn't have: not told
        let part = Configs { ids: vec![("a".into(), 0), ("b".into(), 1)], solids: vec![0] };
        assert_eq!((part.solid_for("a"), part.solid_for("b"), part.solid_for("c")), (Some(0), None, None));
        // one configuration and one solid, whatever it is called
        assert_eq!(Configs { ids: vec![("renamed".into(), 0)], solids: vec![0] }.solid_for("old"), Some(0));
        assert_eq!(Configs { ids: vec![], solids: vec![0, 1] }.solid_for("a"), None);
    }

    #[test]
    fn a_solid_of_another_size_does_not_fit_the_saved_box() {
        let saved = [-2.0, -2.0, 0.0, 2.0, 2.0, 8.0];
        assert!(fits(&saved, &saved) && fits(&[-2.1, -2.0, 0.0, 2.0, 2.0, 8.1], &saved));
        // a longer screw, and a shorter one
        assert!(!fits(&[-2.0, -2.0, 0.0, 2.0, 2.0, 46.0], &saved));
        assert!(!fits(&[-2.0, -2.0, 0.0, 2.0, 2.0, 6.0], &saved));
        let bodies = json!([{"bbox": {"min": [0, 0, 0], "max": [1, 1, 1]}}, {"bbox": {"min": [-1, 0, 0], "max": [0, 2, 1]}}]);
        assert_eq!(bounds_of(&bodies), Some([-1.0, 0.0, 0.0, 1.0, 2.0, 1.0]));
    }

    #[test]
    fn each_file_is_written_once_and_children_come_first() {
        let p = plan(&machine(), &found, &listed(SIZES, &[0, 1, 2]));
        assert_eq!(outs(&p), (vec!["grommet M8.scprt", "grommet [wide].scprt", "shim.scprt"], vec!["wheel.scasm", "machine.scasm"]));
        let names: Vec<&str> = p.assemblies[1].children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["wheel:1", "wheel:2", "shim:1", "grommet:1"]);
        assert_eq!(p.assemblies[1].children[0].target, Target::Assembly(0));
        assert_eq!(p.assemblies[1].children[0].transform[3], json!([100.0, 0.0, 0.0, 1.0]));
        assert!(p.assemblies[0].children[0].hidden && !p.assemblies[0].children[1].hidden);
        assert_eq!(p.notes, []);
        assert_eq!(placements(&p), 8);
    }

    #[test]
    fn configurations_without_a_solid_share_the_files_first() {
        let p = plan(&machine(), &found, &listed(SIZES, &[0]));
        assert_eq!(outs(&p).0, ["grommet.scprt", "shim.scprt"]);
        assert_eq!(p.parts.iter().find(|d| d.name == "grommet").unwrap().solid_of, None);
        assert!(p.parts.iter().find(|d| d.name == "grommet").unwrap().undetermined);
        assert_eq!(p.notes[0].what, "One solid for several configurations");
    }

    #[test]
    fn a_file_name_is_taken_once_whatever_its_case() {
        let mut t = tree_of(vec![
            model("1", "top.sldasm", ("Default", 0), vec![inst("a", 1, "2", at(0.0)), inst("a", 2, "3", at(0.0)), inst("b", 1, "4", at(0.0)), inst("b", 2, "5", at(0.0))]),
            model("2", "a/shim.sldprt", ("Default", 0), vec![]),
            model("3", "b/SHIM.sldprt", ("Default", 0), vec![]),
            model("4", "arm.sldasm", ("short", 0), vec![]),
            model("5", "arm.sldasm", ("long: 2", 1), vec![]),
        ]);
        t.models.get_mut("2").unwrap().file = "X:\\a\\shim.sldprt".into();
        t.models.get_mut("3").unwrap().file = "X:\\b\\SHIM.sldprt".into();
        let p = plan(&t, &|f| Some(PathBuf::from(f)), &listed(&["Default"], &[0]));
        assert_eq!(outs(&p), (vec!["SHIM (2).scprt", "shim.scprt"], vec!["arm.scasm", "arm [long_ 2].scasm", "top.scasm"]));
    }

    #[test]
    fn what_cannot_be_placed_is_said_and_left_out() {
        let mut scaled = at(0.0);
        scaled[0] = -1.0;
        let t = tree_of(vec![
            model("1", "top.sldasm", ("Default", 0), vec![inst("sub", 1, "2", at(0.0)), inst("shim", 1, "3", scaled), inst("gone", 1, "9", at(0.0)), inst("lost", 1, "4", at(0.0))]),
            // (a file that contains itself can't be opened by SolidWorks either, but must not hang)
            model("2", "sub.sldasm", ("Default", 0), vec![inst("top", 1, "1", at(0.0)), inst("sub", 1, "2", at(0.0))]),
            model("3", "shim.sldprt", ("Default", 0), vec![]),
            model("4", "lost.sldprt", ("Default", 0), vec![]),
        ]);
        let p = plan(&t, &|f| (!f.contains("lost")).then(|| PathBuf::from(f)), &listed(&["Default"], &[0]));
        assert_eq!(outs(&p), (vec!["lost.scprt"], vec!["sub.scasm", "top.scasm"]));
        let said: Vec<(&str, &str)> = p.notes.iter().map(|n| (n.what.as_str(), n.subject.as_str())).collect();
        assert_eq!(said, [("Not placed", "top:1 in sub"), ("Not placed", "sub:1 in sub"), ("Not placed", "shim:1 in top"), ("Not placed", "gone:1 in top"), ("Part not found", "lost")]);
    }

    #[test]
    fn file_names_suit_every_system() {
        assert_eq!(file_name("a/b: \"c\"?"), "a_b_ _c__");
        assert_eq!(file_name(" shim. "), "shim");
        assert_eq!(file_name("con"), "_con");
        assert_eq!(file_name("COM1.x"), "_COM1.x");
        assert_eq!(file_name("..."), "unnamed");
        assert_eq!(file_name("Träger 2"), "Träger 2");
    }

    #[test]
    fn placements_are_matched_by_part_and_place_not_by_order() {
        let (p, q) = (placement(&at(0.0)).unwrap(), placement(&at(0.5)).unwrap());
        assert_eq!(matched(&[("grommet", &p), ("grommet", &q), ("grommet", &q), ("bolt", &p)], &[("grommet", &q), ("grommet (2)", &p), ("grommets", &q), ("bolt", &q)]), [Some(1), Some(0), None, None]);
        assert_eq!(row_major(&q), [1.0, 0.0, 0.0, 500.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0].map(|v| json!(v)));
    }

    #[test]
    fn a_part_without_a_body_is_counted_and_not_matching() {
        let plan = plan(&machine(), &found, &listed(SIZES, &[0, 1, 2]));
        // SolidCraft built nothing of the shim; the rest are fine
        let parts: Vec<PartDone> = plan.parts.iter().map(|d| PartDone { bodies: usize::from(d.name != "shim"), ..Default::default() }).collect();
        let runner = Runner { cli: PathBuf::new(), dir: std::env::temp_dir().join("sw2sc-linked-test-none"), n: AtomicUsize::new(0) };
        let options = Options { features: false, part_time: None, joints: false, jobs: 1, overwrite: false };
        let w = Writer { plan: &plan, folder: Path::new("."), runner: &runner, parts: &parts, options: &options };
        let mut out = Outcome::default();
        w.compare(&json!({"components": []}), &[true, true], &mut out);
        assert_eq!((out.placements, out.matching), (placements(&plan) - 2, 0));
        assert!(out.notes.iter().any(|n| n.subject == "shim:1" && n.why == "left out: it has no body"));
        assert_eq!(refusal(&json!([{"error": null}, {"error": "STEP import: no bodies"}])).as_deref(), Some("STEP import: no bodies"));
    }

    #[test]
    fn missing_and_unplaceable_parts_stay_in_the_count() {
        let mut mirrored = at(0.0);
        mirrored[0] = -1.0;
        let t = tree_of(vec![
            model("1", "top.sldasm", ("Default", 0), vec![inst("shim", 1, "2", at(0.0)), inst("shim", 2, "2", mirrored), inst("gone", 1, "9", at(0.0)), inst("lost", 1, "3", at(0.0))]),
            model("2", "shim.sldprt", ("Default", 0), vec![]),
            model("3", "lost.sldprt", ("Default", 0), vec![]),
        ]);
        let plan = plan(&t, &|f| (!f.contains("lost")).then(|| PathBuf::from(f)), &listed(&["Default"], &[0]));
        let parts: Vec<PartDone> = plan.parts.iter().map(|d| PartDone { bodies: usize::from(d.source.is_some()), ..Default::default() }).collect();
        let runner = Runner { cli: PathBuf::new(), dir: std::env::temp_dir().join("sw2sc-linked-test-none"), n: AtomicUsize::new(0) };
        let options = Options { features: false, part_time: None, joints: false, jobs: 1, overwrite: false };
        let w = Writer { plan: &plan, folder: Path::new("."), runner: &runner, parts: &parts, options: &options };
        // the one shim that can be placed is where it belongs
        let list = json!({"components": [
            {"id": 0, "children": [{"component": 1, "transform": placement(&at(0.0)).unwrap()}]},
            {"id": 1, "name": "shim", "bodies": ["a"]}]});
        let mut out = Outcome::default();
        w.compare(&list, &[true], &mut out);
        assert_eq!((out.placements, out.matching), (4, 1));
    }

    #[test]
    fn hidden_placements_are_found_at_every_depth() {
        let plan = plan(&machine(), &found, &listed(SIZES, &[0, 1, 2]));
        let parts: Vec<PartDone> = plan.parts.iter().map(|_| PartDone { bodies: 1, ..Default::default() }).collect();
        let runner = Runner { cli: PathBuf::new(), dir: std::env::temp_dir().join("sw2sc-linked-test-none"), n: AtomicUsize::new(0) };
        let options = Options { features: false, part_time: None, joints: false, jobs: 1, overwrite: false };
        let w = Writer { plan: &plan, folder: Path::new("."), runner: &runner, parts: &parts, options: &options };
        let (p0, p100, p200, p300) = (placement(&at(0.0)).unwrap(), placement(&at(0.1)).unwrap(), placement(&at(0.2)).unwrap(), placement(&at(0.3)).unwrap());
        // as SolidCraft saves it: the wheel's own placements once, numbered its way
        let d = json!({
            "components": [{"id": 1, "name": "wheel"}, {"id": 2, "name": "grommet M8"}, {"id": 3, "name": "shim"}, {"id": 4, "name": "grommet [wide]"}],
            "occurrences": [
                {"id": 10, "component": 1, "parent": 0, "name": "wheel:1", "transform": p100},
                {"id": 11, "component": 2, "parent": 1, "name": "grommet M8:1", "transform": p300},
                {"id": 12, "component": 2, "parent": 1, "name": "grommet M8:2", "transform": p0},
                {"id": 13, "component": 1, "parent": 0, "name": "wheel:2", "transform": p200},
                {"id": 14, "component": 3, "parent": 0, "name": "shim:1", "transform": p0},
                {"id": 15, "component": 4, "parent": 0, "name": "grommet:1", "transform": p0}]});
        let (mut names, mut hidden) = (HashMap::new(), vec![]);
        w.below(&d, 0, &plan.assemblies[1], &[10, 13, 14, 15], &[true, true], &mut vec![], &mut names, &mut hidden);
        assert_eq!(hidden, [[10, 12], [13, 12]]);
        assert_eq!((names[&11].as_str(), names[&12].as_str(), names[&13].as_str()), ("grommet:2", "grommet:1", "wheel:2"));
    }

    #[test]
    fn a_component_is_known_by_its_file_s_name() {
        let t = tree_of(vec![
            model("1", "top.sldasm", ("Default", 0), vec![inst("arm", 1, "2", at(0.0)), inst("arm", 2, "3", at(0.0))]),
            model("2", "arm.sldasm", ("short", 0), vec![]),
            model("3", "arm.sldasm", ("long", 1), vec![]),
        ]);
        let plan = plan(&t, &found, &listed(&[], &[]));
        let runner = Runner { cli: PathBuf::new(), dir: std::env::temp_dir().join("sw2sc-linked-test-none"), n: AtomicUsize::new(0) };
        let options = Options { features: false, part_time: None, joints: false, jobs: 1, overwrite: false };
        let w = Writer { plan: &plan, folder: Path::new("."), runner: &runner, parts: &[], options: &options };
        let names: Vec<&str> = plan.assemblies[2].children.iter().map(|c| w.name(c.target)).collect();
        assert_eq!(names, ["arm", "arm [long]"]);
    }

    #[test]
    fn a_part_file_carries_its_component_s_properties_itself() {
        let d = as_part_file(json!({
            "name": "shim", "metadata": {METADATA_KEY: {"converter": "x"}, "part_number": "P-1"},
            "components": [{"id": 1, "name": "shim", "parent": 0, "metadata": {METADATA_KEY: {"file": "shim.sldprt"}, "description": "a shim"}, "properties": {"Weight": "2 kg"}}],
            "occurrences": [{"id": 2}], "features": [{"id": 3, "component": 1, "type": "import"}]}));
        assert_eq!(d["features"], json!([{"id": 3, "type": "import"}]));
        assert_eq!((&d["components"], &d["occurrences"]), (&json!([]), &json!([])));
        assert_eq!(d["metadata"], json!({METADATA_KEY: {"converter": "x", "file": "shim.sldprt", "properties": {"Weight": "2 kg"}}, "part_number": "P-1", "description": "a shim"}));
    }

    #[test]
    fn work_side_by_side_keeps_the_order() {
        let n: Vec<usize> = (0..50).collect();
        assert_eq!(side_by_side(&n, 4, |i| i * 2), n.iter().map(|i| i * 2).collect::<Vec<_>>());
        assert_eq!(side_by_side(&Vec::<usize>::new(), 4, |i| *i), Vec::<usize>::new());
    }
}
