//! A SolidWorks part as a SolidCraft design with its feature tree (port of the part path of
//! `solidcraft.convert` and `_feature_tree` in `sw2sc/solidcraft.py`).
//!
//! The tree read from the file is used when every feature converts and its rebuild matches the
//! solid SolidWorks saved (read from the part's Parasolid body); otherwise the part keeps that
//! solid, and the report says which features are still TBD.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{json, Value};

use crate::features::{read, Feature};
use crate::search::{direct, readable, Partial};
use crate::step::{part_to_step, VERSION};
use crate::swfile::SwFile;
use crate::verify::{fully_decoded, same, same_volume, Eval, Evaluator};

#[path = "standalone.rs"]
mod standalone;

pub const FORMAT: &str = "solidcraft/28";
pub const METADATA_KEY: &str = "io.sw2sc.solidworks";

/// Preserve the picked edges' directions and body bounds for SolidCraft's reference recovery
/// after a dimension edit. Only a complete, unambiguous single-body pick is annotated.
fn retain_edge_references(design: &mut Value, ev: &mut dyn Evaluator) {
    let original = design.clone();
    let Some(features) = original["features"].as_array() else { return };
    let mut changed = false;
    for (i, f) in features.iter().enumerate() {
        if ev.out_of_time() { *design = original.clone(); return; }
        if !matches!(f["type"].as_str(), Some("fillet" | "chamfer")) || f["suppressed"] == true
            || f["edge_refs"].is_array() { continue; }
        let Some(names) = f["edge_names"].as_array().filter(|n| !n.is_empty()) else { continue };
        let mut prefix = design.clone();
        prefix["features"] = json!(&design["features"].as_array().unwrap()[..i]);
        let Some(measured) = ev.evaluate(&prefix) else { continue };
        if !measured.errors.is_empty() || measured.bodies.len() != 1 { continue; }
        let Some(bounds) = measured.boxes.first().copied().flatten() else { continue };
        let Some(edges) = ev.edges(&prefix).and_then(|e| e.as_array().cloned()) else { continue };
        if let Some(refs) = crate::fillets::saved_edge_refs(names, &edges, bounds) {
            design["features"][i]["edge_refs"] = json!(refs);
            changed = true;
        }
    }
    if changed {
        let before = ev.evaluate(&original);
        let after = ev.evaluate(design);
        if !same(before.as_ref(), after.as_ref()) || !same_volume(before.as_ref(), after.as_ref())
            || !ev.shape_matches(&original, design) {
            *design = original;
        }
    }
}

/// Count decoded dimensions actually linked to model parameters in the delivered sketches.
fn sketch_dimension_coverage(feats: &[Feature], design: &Value) -> Value {
    let params: HashMap<&str, &Value> = design["params"].as_array().into_iter().flatten()
        .filter(|p| p["model"] == true).filter_map(|p| Some((p["name"].as_str()?, p))).collect();
    let features = design["features"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut expected = BTreeSet::new();
    let mut retained = BTreeSet::new();
    for f in feats.iter().filter(|f| f.kind == "sketch") {
        let Some(sk) = &f.sketch else { continue };
        let linked: HashSet<&str> = features.iter()
            .filter(|g| g["type"] == "sketch" && g["name"] == f.name && g["suppressed"] != true)
            .filter_map(|g| g["sketch"]["constraints"].as_array()).flatten()
            .filter_map(|c| c["param"].as_str()).collect();
        for dim in &sk.dims {
            if dim.name.is_empty() { continue; }
            let name = crate::design::param_name(&f.name, &dim.name);
            let radial_expr = format!("{name} / 2");
            let drives = params.contains_key(name.as_str()) && (linked.contains(name.as_str()) || params.iter().any(|(alias, p)| {
                linked.contains(*alias) && p["expr"].as_str() == Some(radial_expr.as_str())
            }));
            if drives { retained.insert(name.clone()); }
            expected.insert(name);
        }
    }
    let missing: Vec<_> = expected.difference(&retained).collect();
    json!({"decoded": expected.len(), "retained": retained.len(), "missing": missing})
}

/// What happened to the part, for the import report.
#[derive(Debug, Default)]
pub struct Report {
    /// The tree was rebuilt and matches the solid (but for the rounds `summary` names, where
    /// SolidCraft couldn't build them).
    pub tree: bool,
    /// The tree was kept as far as it builds, though it isn't the part's shape.
    pub partial: bool,
    pub summary: String,
    /// (severity, title, subject, message, code)
    pub items: Vec<(String, String, String, String, String)>,
    pub details: Value,
}

impl Report {
    pub fn item(&mut self, severity: &str, title: &str, subject: &str, message: &str, code: &str) {
        self.items.push((severity.into(), title.into(), subject.into(), message.into(), code.into()));
    }

    /// The loss report SolidCraft's importer interface accepts. Keep full
    /// feature details in `details` when the host's display limits are reached.
    pub fn to_json(&self) -> Value {
        fn printable(text: &str, max: usize) -> String {
            text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(max).collect::<String>().trim().to_string()
        }
        const MAX_ITEMS: usize = 4096;
        let keep = if self.items.len() > MAX_ITEMS { MAX_ITEMS - 1 } else { self.items.len() };
        let mut items: Vec<Value> = self.items.iter().take(keep).map(|(s, t, sub, m, c)| {
            let message = printable(m, 1024);
            let message = if message.is_empty() { "No additional details were recorded.".into() } else { message };
            json!({"severity": s, "title": printable(t, 120), "subject": printable(sub, 256),
                   "message": message, "code": printable(c, 128)})
        }).collect();
        if keep < self.items.len() {
            items.push(json!({"severity": "info", "title": "Additional report entries",
                "subject": "", "message": format!("{} additional entries are available in the report details.", self.items.len() - keep),
                "code": "report_truncated"}));
        }
        let mut details = self.details.clone();
        if keep < self.items.len() {
            if !details.is_object() {
                details = json!({"original_details": details});
            }
            details["report_items"] = json!(self.items);
        }
        json!({"summary": printable(&self.summary, 240), "items": items, "details": details})
    }
}

/// The feature tree for the design's metadata: each feature's name, kind and whether it converted.
pub fn tree_summary(feats: &[Feature]) -> Vec<Value> {
    feats
        .iter()
        .map(|f| {
            let sk_bad = f.kind == "sketch" && f.sketch.as_ref().is_some_and(|s| s.planes.is_empty() || !s.problems.is_empty());
            let tbd = f.kind == "tbd" || !f.reason.is_empty() || sk_bad;
            // an absorbed feature is in the tree, making no solid (an unused sketch, a reference
            // axis …): no blocker
            let status = if f.kind == "absorbed" { "kept" } else if tbd { "tbd" } else { "read" };
            let mut item = json!({"name": f.name, "kind": f.kind, "status": status});
            if status == "kept" && !f.reason.is_empty() {
                item["why"] = json!(f.reason);
            }
            if status == "tbd" {
                let why = if !f.reason.is_empty() {
                    f.reason.clone()
                } else if let Some(s) = f.sketch.as_ref().filter(|s| !s.problems.is_empty()) {
                    s.problems.join("; ")
                } else if f.kind == "sketch" {
                    "sketch plane not read".into()
                } else {
                    String::new()
                };
                item["why"] = json!(why);
                if f.kind == "tbd" {
                    item["solidworks_class"] = json!(f.cls);
                }
            }
            item
        })
        .collect()
}

fn identity() -> Value {
    json!([[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]])
}

/// The part as SolidCraft design JSON, with the loss report: its solid or its rebuilt tree,
/// then its properties and material (`props`).
pub fn convert_part(sw: &SwFile, name: &str, file_name: &str, ev: &mut dyn Evaluator) -> Result<(Value, Report), String> {
    let (mut design, mut rep) = convert_shape(sw, name, file_name, ev)?;
    // (its bodies' names are the same without its colours: the design as it was checked, which a
    // host need not build again)
    let mut plain = design.clone();
    if let Some(o) = plain.as_object_mut() {
        o.remove("appearances");
    }
    let bodies = ev.evaluate(&plain).map(|e| e.names).unwrap_or_default();
    let done = crate::props::apply(sw, &mut design, &bodies, METADATA_KEY);
    if !done.is_empty() {
        rep.item("info", "Properties taken over", name, &done.join(", "), "properties");
    }
    Ok((design, rep))
}

/// The part as its saved solid alone, with its properties and material: no feature tree is
/// read, so it takes seconds where a rebuild can take minutes.
pub fn convert_solid(sw: &SwFile, name: &str, file_name: &str, ev: &mut dyn Evaluator) -> Result<(Value, Report), String> {
    let mut rep = Report::default();
    let mut design = solid_design(sw, name, file_name, &mut rep)?;
    let bodies = ev.evaluate(&design).map(|e| e.names).unwrap_or_default();
    crate::props::apply(sw, &mut design, &bodies, METADATA_KEY);
    rep.summary = format!("{name}: its solid");
    Ok((design, rep))
}

/// How a finished tree compares with the solid SolidWorks saved.
#[derive(Debug, PartialEq)]
pub enum ShapeCheck {
    Matches,
    /// By how much, in words.
    Differs(String),
    /// The totals agree, but the closer comparison didn't confirm the shape.
    Unconfirmed,
    /// Why it couldn't be compared.
    NotChecked(String),
}

/// The import option that brings a part in as its saved solid, as its title in plugin.json.
pub const PLAIN_SOLID_OPTION: &str = "Import as a plain solid, without a feature tree";

/// Compare a finished design with the saved solid and say so in the report. This runs after the
/// conversion and only writes the report: the design is read, never changed or tried again.
/// Nothing is done for a part with no tree of its own (nothing built, or only its solid).
pub fn report_shape_check(sw: &SwFile, name: &str, file_name: &str, design: &Value, rep: &mut Report, ev: &mut dyn Evaluator) {
    let has_tree = (rep.tree || rep.partial) && design["features"].as_array().is_some_and(|f| !f.is_empty());
    if !has_tree {
        if rep.partial {
            // nothing was built: there is no shape to compare, and the solid is the way in
            rep.item("info", "The part can be opened as a plain solid", name, &format!("Import it again with \"{PLAIN_SOLID_OPTION}\" ticked."), "plain_solid_available");
        }
        return;
    }
    // (the notes from reading the solid are about the reference, not the design delivered)
    let outcome = match solid_design(sw, name, file_name, &mut Report::default()) {
        Ok(reference) => compare_shape(&reference, design, ev),
        Err(why) => ShapeCheck::NotChecked(format!("the file's saved solid couldn't be read: {why}")),
    };
    note_shape_check(outcome, name, rep);
}

fn compare_shape(reference: &Value, design: &Value, ev: &mut dyn Evaluator) -> ShapeCheck {
    let not = |why: &str| ShapeCheck::NotChecked(why.into());
    let Some(solid) = ev.evaluate(reference).filter(|e| e.errors.is_empty() && e.area.is_some_and(|a| a > 0.0)) else {
        return not("SolidCraft couldn't evaluate the saved solid, or the time ran out");
    };
    let Some(built) = ev.evaluate(design) else {
        return not("SolidCraft couldn't evaluate the converted design, or the time ran out");
    };
    if !same(Some(&built), Some(&solid)) || !same_volume(Some(&built), Some(&solid)) {
        return ShapeCheck::Differs(differences(&built, &solid));
    }
    if ev.shape_matches(reference, design) { ShapeCheck::Matches } else { ShapeCheck::Unconfirmed }
}

fn differences(built: &Eval, solid: &Eval) -> String {
    let percent = |what: &str, a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) if b.abs() > 0.0 => Some(format!("{what} {:+.3}%", (a - b) / b.abs() * 100.0)),
        (Some(a), _) if a != 0.0 => Some(format!("{what} {a:.3} where the saved solid has none")),
        (_, Some(b)) if b != 0.0 => Some(format!("{what} none where the saved solid has {b:.3}")),
        _ => None,
    };
    let mut said: Vec<String> = [percent("volume", built.volume, solid.volume), percent("area", built.area, solid.area)]
        .into_iter().flatten().collect();
    if let (Some(a), Some(b), Some(c), Some(d)) = (built.lo, built.hi, solid.lo, solid.hi) {
        let side = (0..3).map(|k| (a[k] - c[k]).abs().max((b[k] - d[k]).abs())).fold(0.0, f64::max);
        said.push(format!("box by up to {side:.3} mm"));
    }
    if !built.errors.is_empty() {
        said.push(format!("SolidCraft reports {} errors in the design", built.errors.len()));
    }
    said.join(", ")
}

fn note_shape_check(outcome: ShapeCheck, name: &str, rep: &mut Report) {
    let instead = format!("To open the part as its saved solid, import it again with \"{PLAIN_SOLID_OPTION}\" ticked.");
    let (severity, title, said, word) = match &outcome {
        ShapeCheck::Matches => ("info", "Shape checked", "The converted shape matches the solid saved in the file.".to_string(), "shape matches the saved solid"),
        ShapeCheck::Differs(by) => ("degraded", "Shape differs from the saved solid", format!("Compared with the solid saved in the file: {by}. {instead}"), "shape DIFFERS from the saved solid"),
        ShapeCheck::Unconfirmed => ("degraded", "Shape not confirmed", format!("Volume, area and box agree with the saved solid, but the closer comparison didn't confirm the shape. {instead}"), "shape not confirmed"),
        ShapeCheck::NotChecked(why) => ("info", "Shape could not be checked", format!("{why}. Compare it with your part yourself. {instead}"), "shape could not be checked"),
    };
    rep.item(severity, title, name, &said, "shape_check");
    rep.summary = rep.summary.replace("(shape not checked)", &format!("({word})"));
    if !rep.details.is_object() {
        rep.details = json!({});
    }
    rep.details["saved_solid_check"] = json!(said);
}

/// The design that holds the part's saved solid as an import feature.
fn solid_design(sw: &SwFile, name: &str, file_name: &str, rep: &mut Report) -> Result<Value, String> {
    let (step, warnings, left_out) = part_to_step(sw, name);
    for w in warnings.iter().filter(|w| !w.starts_with("face ")) {
        rep.item("info", "Notes from reading the geometry", name, w, "geometry");
    }
    if left_out > 0 {
        rep.item("degraded", "Faces left out of the solid", name, &format!("{left_out} faces left out; the body will be open"), "faces_left_out");
    }
    let Some(step) = step else {
        return Err(warnings.first().cloned().unwrap_or_else(|| "no geometry in the part".into()));
    };
    let design = json!({
        "format": FORMAT, "name": name, "units": "mm", "params": [],
        "metadata": {METADATA_KEY: {"converter": format!("sw2sc {} (plugin)", VERSION.trim())}},
        "components": [{"id": 1, "name": name, "parent": 0, "metadata": {METADATA_KEY: {"file": file_name}}}],
        "occurrences": [{"id": 2, "component": 1, "parent": 0, "name": format!("{name}:1"), "transform": identity(), "grounded": true}],
        "features": [{"id": 3, "name": name, "suppressed": false, "component": 1, "type": "import", "file": file_name, "step": step}],
        "next_id": 4,
    });
    Ok(design)
}

fn convert_shape(sw: &SwFile, name: &str, file_name: &str, ev: &mut dyn Evaluator) -> Result<(Value, Report), String> {
    // Only what the file records is converted: the saved solid is for checking afterwards, and
    // neither supplies nor chooses a value here.
    let mut rep = Report::default();
    let Some(mut feats) = read(sw) else {
        return Err("the file's feature stream isn't numbered yet, so nothing can be converted from its records".into());
    };
    // an imported or derived part: its file holds a body and no history, so that body is all of it
    let no_history = standalone::applies(&feats)
        || feats.iter().all(|f| ["import", "sketch", "plane", "absorbed"].contains(&f.kind.as_str()))
            && (feats.is_empty() || feats.iter().any(|f| f.kind == "import" && f.import_step.is_none() && f.import_body.is_none()));
    if no_history {
        let mut design = solid_design(sw, name, file_name, &mut rep)?;
        let mut summary = tree_summary(&feats);
        let mut count = 0;
        if standalone::applies(&feats) {
            let (candidate, sketches) = standalone::append(&feats, &design, &mut summary);
            if sketches > 0 {
                design = candidate;
                count = sketches;
                crate::visibility::hide_sketches(&mut design, &feats);
            }
        }
        design["metadata"][METADATA_KEY]["feature_tree"] = json!(summary);
        rep.details = json!({"feature_tree": summary, "sketch_dimensions": sketch_dimension_coverage(&feats, &design)});
        rep.summary = format!("{name}: its imported body, with {count} independent sketches (the part has no feature history)");
        rep.item("info", "No editable solid feature history", name, "the solid was imported or derived from another part file", "no_history");
        return Ok((design, rep));
    }
    let mut design = json!({
        "format": FORMAT, "name": name, "units": "mm", "params": [],
        "metadata": {METADATA_KEY: {"converter": format!("sw2sc {} (plugin)", VERSION.trim())}},
        "components": [{"id": 1, "name": name, "parent": 0, "metadata": {METADATA_KEY: {"file": file_name}}}],
        "occurrences": [{"id": 2, "component": 1, "parent": 0, "name": format!("{name}:1"), "transform": identity(), "grounded": true}],
        "features": [],
        "next_id": 3,
    });
    let summary = tree_summary(&feats);
    design["metadata"][METADATA_KEY]["feature_tree"] = json!(summary);
    for s in &summary {
        let (name, why) = (s["name"].as_str().unwrap_or(""), s["why"].as_str().unwrap_or(""));
        if s["status"] == "tbd" {
            rep.item("dropped", "Features not converted yet", name, why, "feature_tbd");
        } else if s["status"] == "kept" {
            rep.item("info", "Kept in the tree, making no solid", name, why, "feature_kept");
        }
    }
    // a 3D sketch that isn't read whole doesn't stop the rest of the tree
    for f in feats.iter_mut() {
        if f.cls == "mo3DProfileFeature_c" && (f.kind == "tbd" || f.sketch.as_ref().is_some_and(|s| !s.problems.is_empty())) {
            f.kind = "absorbed".into();
        }
    }
    let (mut usable, unread) = if fully_decoded(&feats) { (feats.clone(), vec![]) } else { readable(&feats) };
    let built = direct(&mut usable, name, ev);
    let all = std::mem::replace(&mut feats, usable);
    rep.details = json!({"feature_tree": summary});
    let Some(built) = built else {
        rep.partial = true;
        rep.summary = format!("{name}: nothing could be converted from the file's records yet");
        rep.item("degraded", "No feature could be built", name, "see the feature tree in the metadata", "partial_tree_empty");
        rep.details["shape_check"] = json!("not checked: nothing was built");
        return Ok((design, rep));
    };
    if !unread.is_empty() || !built.missing.is_empty() || !built.suppressed.is_empty() || !built.short.is_empty() {
        let out = partial_delivery(&design, &built, &unread, &feats, &all, name, &mut rep);
        return Ok((out, rep));
    }
    let mut final_design = placed(&design, &built.design, &feats);
    rep.tree = true;
    let n = final_design["features"].as_array().map_or(0, Vec::len);
    let coverage = sketch_dimension_coverage(&feats, &final_design);
    let missing = coverage["missing"].as_array().map_or(0, Vec::len);
    rep.details["sketch_dimensions"] = coverage;
    rep.details["shape_check"] = json!("not checked: converted from the file's records alone");
    let eased: Vec<String> = final_design["features"].as_array().into_iter().flatten()
        .filter(|g| g["radius"].as_str().is_some_and(|r| r.ends_with(&format!(" - {}", crate::left_out::EASE_MM))))
        .filter_map(|g| g["name"].as_str().map(String::from)).collect();
    for f in &eased {
        rep.item("info", "Radius made 0.0001 mm smaller", f, "It is exactly as wide as a face beside its edge, which SolidCraft can't round at the full radius. Its dimension keeps the original value.", "radius_eased");
    }
    rep.summary = format!("{name}: built from its {n} features (shape not checked)");
    if missing > 0 {
        rep.item("degraded", "Sketch dimensions not retained", name,
            &format!("{missing} decoded sketch dimensions do not drive constraints in the delivered tree."), "dimensions_incomplete");
    }
    // (each of these compares the design with itself alone, so that tying it changes no shape)
    let tree = final_design.clone();
    if let Some(attached) = crate::on_face::attach(&tree, &final_design, &feats, ev) { final_design = attached; }
    if let Some(linked) = crate::link_points::link(&final_design, ev) { final_design = linked; }
    retain_edge_references(&mut final_design, ev);
    Ok((final_design, rep))
}

/// The tree as far as it builds, in place of the imported solid (`Evaluator::keep_partial`): it
/// says that the shape does not match, and which features are suppressed or missing.
fn partial_delivery(design: &Value, partial: &Partial, unread: &[(String, String)], feats: &[Feature], all: &[Feature], name: &str, rep: &mut Report) -> Value {
    let mut out = placed(design, &partial.design, feats);
    let missing: Vec<&(String, String)> = unread.iter().chain(&partial.missing).collect();
    // (the reading's own entries for these are replaced by what became of them)
    rep.items.retain(|i| i.4 != "tree_mismatch");
    for (feature, why) in &partial.suppressed {
        rep.item("degraded", "Suppressed: it didn't build", feature, why, "feature_suppressed");
    }
    for feature in &partial.short {
        rep.item("degraded", "Built with an edge fewer", feature, "it was built only without one of the edges SolidWorks names: check which edge is missing", "feature_edge_left_out");
    }
    for (feature, why) in &missing {
        rep.item("dropped", "Not in the tree", feature, why, "feature_missing");
    }
    if let Some(tree) = out["metadata"][METADATA_KEY]["feature_tree"].as_array_mut() {
        for s in tree {
            for (list, status) in [(partial.suppressed.iter().collect::<Vec<_>>(), "suppressed"), (missing.clone(), "missing")] {
                if let Some((_, why)) = list.into_iter().find(|x| s["name"] == x.0.as_str()) {
                    s["status"] = json!(status);
                    s["why"] = json!(why);
                }
            }
        }
    }
    let names = |list: Vec<&(String, String)>| list.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(", ");
    let suppressed = names(partial.suppressed.iter().collect());
    let left = names(missing.clone());
    let mut said = String::from("Not every feature is converted, so the shape differs from the original.");
    if !suppressed.is_empty() {
        said.push_str(&format!(" Suppressed: {suppressed}."));
    }
    if !left.is_empty() {
        said.push_str(&format!(" Not in the tree: {left}."));
    }
    rep.item("degraded", "Tree incomplete", name, &said, "partial_tree");
    rep.partial = true;
    rep.summary = format!("{name}: NOT the original shape: built as far as it converts ({} suppressed, {} not in the tree)", partial.suppressed.len(), missing.len());
    rep.details["feature_tree"] = out["metadata"][METADATA_KEY]["feature_tree"].clone();
    rep.details["shape_check"] = json!(said);
    rep.details["suppressed"] = json!(partial.suppressed.iter().map(|x| &x.0).collect::<Vec<_>>());
    rep.details["sketch_dimensions"] = sketch_dimension_coverage(all, &out);
    out
}

/// The design that is delivered: `built`'s features numbered after those of `design` (the part
/// with its imported solid) and in its component, in place of the solid.
fn placed(design: &Value, built: &Value, feats: &[Feature]) -> Value {
    let base_id = design["next_id"].as_i64().unwrap_or(4);
    let feats_out = renumbered_features(built, base_id);
    let mut out = design.clone();
    out["format"] = built["format"].clone();
    out["next_id"] = json!(base_id + feats_out.len() as i64);
    let mut params = design["params"].as_array().cloned().unwrap_or_default();
    params.extend(built["params"].as_array().cloned().unwrap_or_default());
    out["params"] = json!(params);
    out["features"] = json!(feats_out);
    crate::visibility::hide_sketches(&mut out, feats);
    if let Some(sheet) = built.get("sheet").filter(|s| !s.is_null()) {
        // sheet metal's rule goes with the flanges that use it
        out["sheet"] = sheet.clone();
    }
    out
}

/// The rebuilt features, renumbered after the part's own ids and placed in its component. Every
/// reference a feature makes to another feature follows the renumbering: its sketch, a sweep's path, a hole's
/// sketch, a fillet's edge names (`renamed_edge`), and a mirror's or pattern's repeated features.
pub fn renumbered_features(built: &Value, base_id: i64) -> Vec<Value> {
    let bf = built["features"].as_array().cloned().unwrap_or_default();
    let remap: HashMap<i64, i64> = bf.iter().enumerate().map(|(i, f)| (f["id"].as_i64().unwrap_or(0), base_id + i as i64)).collect();
    let mut feats_out = Vec::new();
    for f in &bf {
        let mut g = f.clone();
        g["id"] = json!(remap[&f["id"].as_i64().unwrap_or(0)]);
        // every reference to a sketch, wherever it stands: a feature's own, a sweep's path, a
        // loft's sections, a hole's points, a revolve's or pattern's axis line, a projected point
        remap_sketches(&mut g, &remap);
        // A sketch placed through a point also refers to the source sketch in
        // its plane definition. Its base may itself be a through-point plane.
        fn remap_plane(plane: &mut Value, remap: &HashMap<i64, i64>) {
            if !plane.is_object() { return; }
            if let Some(point) = plane.get_mut("point") {
                if let Some(s) = point.get("sketch").and_then(Value::as_i64) {
                    point["sketch"] = json!(remap.get(&s).copied().unwrap_or(s));
                }
            }
            if let Some(base) = plane.get_mut("base") { remap_plane(base, remap); }
        }
        if let Some(plane) = g.get_mut("plane") { remap_plane(plane, &remap); }
        if let Some(names) = g.get("edge_names").and_then(Value::as_array).cloned() {
            // a fillet's edges are named after the features that made them
            g["edge_names"] = json!(names.iter().map(|n| renamed_edge(n.as_str().unwrap_or(""), &remap)).collect::<Vec<_>>());
        }
        if let Some(ids) = g.get("features").and_then(Value::as_array).cloned() {
            // a mirror's or pattern's features are the features they repeat
            let mapped: Vec<Value> = ids
                .iter()
                .map(|v| v.as_i64().map_or_else(|| v.clone(), |id| json!(remap.get(&id).copied().unwrap_or(id))))
                .collect();
            g["features"] = json!(mapped);
        }
        g["component"] = json!(1);
        feats_out.push(g);
    }
    feats_out
}

fn remap_sketches(value: &mut Value, remap: &HashMap<i64, i64>) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                match v.as_i64() {
                    Some(s) if key == "sketch" || key == "path_sketch" => *v = json!(remap.get(&s).copied().unwrap_or(s)),
                    _ => remap_sketches(v, remap),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| remap_sketches(v, remap)),
        _ => {}
    }
}

/// An edge's name with the features in it numbered anew, wherever they stand in it: the one that
/// made a face (`F26:bottom`), the mirror or pattern that copied it (`@F64.1`), a face recognised
/// as sheet metal (`F50/face83`).
fn renamed_edge(name: &str, remap: &HashMap<i64, i64>) -> String {
    static FREF: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let fref = FREF.get_or_init(|| regex::Regex::new(r"\bF(\d+)\b").unwrap());
    fref.replace_all(name, |c: &regex::Captures| {
        let id: i64 = c[1].parse().unwrap_or(0);
        format!("F{}", remap.get(&id).copied().unwrap_or(id))
    })
    .into_owned()
}

#[cfg(test)]
mod report_tests {
    use super::renamed_edge;

    #[test]
    fn a_through_point_plane_follows_its_renumbered_sketch() {
        use serde_json::json;
        let built = json!({"features":[{"id":1,"type":"sketch"},
            {"id":2,"type":"sketch","plane":{"type":"through_point",
                "point":{"type":"sketch_point","sketch":1,"point":"p1"},
                "base":{"type":"through_point","point":{"type":"sketch_point","sketch":1,"point":"p2"}}}}]});
        let out = super::renumbered_features(&built, 10);
        assert_eq!(out[1]["plane"]["point"]["sketch"], 10);
        assert_eq!(out[1]["plane"]["base"]["point"]["sketch"], 10);
    }

    #[test]
    fn a_sweeps_path_is_renumbered_like_its_sketch() {
        let built = serde_json::json!({"features": [{"id": 1, "type": "sketch"}, {"id": 2, "type": "sketch"},
            {"id": 3, "type": "sweep", "sketch": 1, "path_sketch": 2},
            {"id": 4, "type": "pattern", "pattern": {"type": "path", "path_sketch": 2}}]});
        let out = super::renumbered_features(&built, 4);
        assert_eq!((&out[2]["id"], &out[2]["sketch"], &out[2]["path_sketch"]), (&serde_json::json!(6), &serde_json::json!(4), &serde_json::json!(5)));
        assert_eq!(out[3]["pattern"]["path_sketch"], 5);
    }

    #[test]
    fn every_feature_in_an_edges_name_is_renumbered() {
        let remap = [(26, 29), (64, 67), (50, 53)].into_iter().collect();
        assert_eq!(renamed_edge("F26:bottom@F64.1|F26:side:l2@F64.1", &remap), "F29:bottom@F67.1|F29:side:l2@F67.1");
        assert_eq!(renamed_edge("F50/face83|F50:end0#[F26:top]", &remap), "F53/face83|F53:end0#[F29:top]");
        assert_eq!(renamed_edge("F7:top", &remap), "F7:top");
    }
}

#[cfg(test)]
mod sketch_only_tests {
    use super::*;
    use crate::features::{Sketch, FRONT};


}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn coverage_requires_a_linked_model_dimension() {
        let mut sketch = crate::features::Sketch::new("Profile", 0);
        for name in ["D1", "D2"] {
            sketch.dims.push(crate::features::Dim { name: name.into(), cls: "distance".into(), value: 0.01, handles: vec![] });
        }
        let mut feature = Feature::new("sketch", "Profile", 0, "sketch");
        feature.sketch = Some(sketch);
        let mut design = json!({"params": [{"name": "Profile_D1", "model": true}, {"name": "Profile_D2", "model": true}],
            "features": [{"name": "Profile", "type": "sketch", "sketch": {"constraints": [{"param": "Profile_D1"}]}}]});
        assert_eq!(sketch_dimension_coverage(&[feature], &design),
            json!({"decoded": 2, "retained": 1, "missing": ["Profile_D2"]}));
        design["params"].as_array_mut().unwrap().push(json!({"name": "radial", "model": true, "expr": "Profile_D2 / 2"}));
        design["features"][0]["sketch"]["constraints"].as_array_mut().unwrap().push(json!({"param": "radial"}));
        let mut feature = Feature::new("sketch", "Profile", 0, "sketch");
        let mut sketch = crate::features::Sketch::new("Profile", 0);
        for name in ["D1", "D2"] {
            sketch.dims.push(crate::features::Dim { name: name.into(), cls: "distance".into(), value: 0.01, handles: vec![] });
        }
        feature.sketch = Some(sketch);
        assert_eq!(sketch_dimension_coverage(&[feature], &design), json!({"decoded": 2, "retained": 2, "missing": []}));
    }

    #[test]
    fn report_fits_host_limits_and_keeps_full_details() {
        let mut report = Report { summary: "é\n".repeat(300), details: json!({"full": true}), ..Default::default() };
        report.item("info", &"é".repeat(150), &"x".repeat(300), "\n", &"c".repeat(150));
        let value = report.to_json();
        assert!(value["summary"].as_str().unwrap().chars().count() <= 240);
        let item = &value["items"][0];
        for (field, max) in [("title", 120), ("subject", 256), ("message", 1024), ("code", 128)] {
            let text = item[field].as_str().unwrap();
            assert!(text.chars().count() <= max && !text.chars().any(char::is_control));
        }
        assert!(!item["message"].as_str().unwrap().trim().is_empty());
        for _ in 0..4096 { report.item("info", "", "", "kept", ""); }
        let value = report.to_json();
        assert_eq!(value["items"].as_array().unwrap().len(), 4096);
        assert_eq!(value["items"][4095]["code"], "report_truncated");
        assert_eq!(value["details"]["full"], true);
        assert_eq!(value["details"]["report_items"].as_array().unwrap().len(), 4097);
    }

    #[test]
    fn mirror_and_pattern_feature_references_follow_the_renumbering() {
        let built = json!({"features": [
            {"id": 1, "name": "Sketch1", "type": "sketch"},
            {"id": 2, "name": "Boss-Extrude1", "type": "extrude", "sketch": 1},
            {"id": 3, "name": "Mirror1", "type": "mirror", "features": [2]},
            {"id": 4, "name": "FIX_1", "type": "pattern", "features": [2, 3]},
        ]});
        let out = renumbered_features(&built, 4);
        assert_eq!(out[1]["sketch"], json!(4));
        assert_eq!(out[2]["features"], json!([5]));
        assert_eq!(out[3]["features"], json!([5, 6]));
    }
}

#[cfg(test)]
mod shape_report_tests {
    use super::*;

    /// Answers with the numbers a design names in its "is" field.
    struct Says(bool);

    impl Evaluator for Says {
        fn evaluate(&mut self, d: &Value) -> Option<Eval> {
            let v = d["is"].as_f64()?;
            Some(Eval { volume: Some(v), area: Some(600.0), lo: Some([0.0; 3]), hi: Some([10.0; 3]), ..Default::default() })
        }
        fn edges(&mut self, _: &Value) -> Option<Value> { None }
        fn faces(&mut self, _: &Value) -> Option<Value> { None }
        fn difference_volume(&mut self, _: &Value, _: &Value) -> Option<f64> { None }
        fn shape_matches(&mut self, _: &Value, _: &Value) -> bool { self.0 }
        fn now(&self) -> f64 { 0.0 }
    }

    #[test]
    fn a_finished_design_is_compared_and_left_as_it_is() {
        let (solid, same, other) = (json!({"is": 1000.0}), json!({"is": 1000.0}), json!({"is": 900.0}));
        assert_eq!(compare_shape(&solid, &same, &mut Says(true)), ShapeCheck::Matches);
        assert_eq!(compare_shape(&solid, &same, &mut Says(false)), ShapeCheck::Unconfirmed);
        let ShapeCheck::Differs(by) = compare_shape(&solid, &other, &mut Says(true)) else { panic!() };
        assert!(by.contains("volume -10.000%"), "{by}");
        assert!(matches!(compare_shape(&solid, &json!({}), &mut Says(true)), ShapeCheck::NotChecked(_)));
        assert!(matches!(compare_shape(&json!({}), &same, &mut Says(true)), ShapeCheck::NotChecked(_)));
    }

    #[test]
    fn the_report_says_what_was_found_and_names_the_option() {
        let mut rep = Report { tree: true, summary: "Part A: built from its 3 features (shape not checked)".into(), ..Default::default() };
        note_shape_check(ShapeCheck::Differs("volume -10.000%".into()), "Part A", &mut rep);
        assert_eq!(rep.summary, "Part A: built from its 3 features (shape DIFFERS from the saved solid)");
        assert!(rep.items[0].3.contains(PLAIN_SOLID_OPTION));
        assert!(include_str!("../../package/sw2sc/plugin.json").contains(PLAIN_SOLID_OPTION));
    }
}
