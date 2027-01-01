//! A SolidWorks part as a SolidCraft design with its feature tree (port of the part path of
//! `solidcraft.convert` and `_feature_tree` in `sw2sc/solidcraft.py`).
//!
//! The tree read from the file is used when every feature converts and its rebuild matches the
//! solid SolidWorks saved (read from the part's Parasolid body); otherwise the part keeps that
//! solid, and the report says which features are still TBD.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{json, Value};

use crate::features::{read, Feature};
use crate::search::{readable, rebuild_placed, Outcome, Partial};
use crate::step::{part_to_step, VERSION};
use crate::swfile::SwFile;
use crate::verify::{fully_decoded, mismatch_signature, same, same_volume, same_volume_within, shape_rel, Eval, Evaluator};

#[path = "standalone.rs"]
mod standalone;
#[path = "saved_text.rs"]
mod saved_text;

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
    if !rep.tree && !rep.partial {
        // a sheet metal part whose tree didn't rebuild: its solid recognised as sheet metal, so
        // it has its flat pattern, bend table and DXF (its flanges aren't features to edit)
        if let Some(mut feats) = read(sw) {
            // the thickness read first, then the other one the file states
            let mut rules: Vec<Value> = crate::design::sheet_rules(&feats).into_iter().collect();
            if let Some(r) = feats.iter_mut().find(|f| f.kind == "sheetrule" && f.alt_thin_mm.is_some()) {
                r.thin_mm = r.alt_thin_mm;
                rules.extend(crate::design::sheet_rules(&feats));
            }
            let kept = recognise_sheet(&mut design, &bodies, &rules, ev);
            if !kept.is_empty() {
                rep.item("info", "Recognised as sheet metal", name, &format!("{}: flat pattern, bend table and DXF available; its flanges aren't editable features", kept.join(", ")), "sheet_recognised");
                rep.summary = format!("{}; recognised as sheet metal", rep.summary);
            }
        }
    }
    let done = crate::props::apply(sw, &mut design, &bodies, METADATA_KEY);
    if !done.is_empty() {
        rep.item("info", "Properties taken over", name, &done.join(", "), "properties");
    }
    Ok((design, rep))
}

/// How far (a fraction of the volume) recognising sheet metal may change the solid.
const RECOGNISE_TOL: f64 = 0.01;

/// How far (mm, and as a fraction of a body's longest side) recognising sheet metal may move a side
/// of any body's box.
const RECOGNISE_BOX_MM: f64 = 0.05;
const RECOGNISE_BOX_REL: f64 = 0.001;

/// Whether every body of `before` is still there with the same box and, within RECOGNISE_TOL, its
/// own volume. The whole part's volume can't tell: one body of many may be remade far thinner and
/// hardly move it.
fn bodies_kept(before: &crate::verify::Eval, after: &crate::verify::Eval) -> bool {
    before.names.iter().enumerate().all(|(i, name)| {
        let j = after.names.iter().position(|n| n == name);
        let boxed = before.boxes.get(i).copied().flatten().is_none_or(|b| {
            let side = (0..3).map(|k| b[k + 3] - b[k]).fold(0.0, f64::max);
            let tol = RECOGNISE_BOX_MM.max(RECOGNISE_BOX_REL * side);
            j.and_then(|j| after.boxes.get(j).copied().flatten()).is_some_and(|a| (0..6).all(|k| (a[k] - b[k]).abs() <= tol))
        });
        let filled = before.volumes.get(i).copied().flatten().is_none_or(|v| {
            j.and_then(|j| after.volumes.get(j).copied().flatten()).is_some_and(|a| (a - v).abs() <= RECOGNISE_TOL * v.abs())
        });
        boxed && filled
    })
}

/// Preserve readable sketch geometry when no saved solid can be decoded.
/// Without a reference solid this is always a partial, unverified delivery.
fn sketches_without_solid(name: &str, file_name: &str, mut feats: Vec<Feature>) -> Option<(Value, Report)> {
    if !feats.iter().all(|f| ["sketch", "absorbed"].contains(&f.kind.as_str())) {
        return None;
    }
    let mut written = Vec::new();
    for f in &mut feats {
        let Some(sk) = f.sketch.as_mut().filter(|_| f.kind == "sketch") else { continue };
        let has_curves = !sk.lines.is_empty() || !sk.arcs.is_empty() || !sk.circles.is_empty()
            || !sk.ellipses.is_empty() || !sk.conics.is_empty() || !sk.splines.is_empty()
            || !sk.spatial_lines.is_empty() || !sk.spatial_points.is_empty();
        if sk.plane().is_none() || !has_curves { continue; }
        written.push(crate::design::sketch_feature(sk, written.len() as i64 + 1, true));
    }
    if written.is_empty() { return None; }
    let built = crate::design::design_tail(name, &feats, written.clone(), written.len() as i64 + 1);
    let features = renumbered_features(&built, 3);
    let mut summary = tree_summary(&feats);
    for s in &mut summary {
        if s["kind"] == "sketch" && !written.iter().any(|g| g["name"] == s["name"]) {
            s["status"] = json!("tbd");
            s["why"] = json!("no readable sketch curves or plane");
        }
    }
    let mut design = json!({
        "format": built["format"], "name": name, "units": "mm", "params": built["params"],
        "metadata": {METADATA_KEY: {"converter": format!("sw2sc {} (plugin)", VERSION.trim()), "feature_tree": summary}},
        "components": [{"id": 1, "name": name, "parent": 0, "metadata": {METADATA_KEY: {"file": file_name}}}],
        "occurrences": [{"id": 2, "component": 1, "parent": 0, "name": format!("{name}:1"), "transform": identity(), "grounded": true}],
        "next_id": 3 + features.len(), "features": features
    });
    crate::visibility::hide_sketches(&mut design, &feats);
    let mut rep = Report::default();
    rep.summary = format!("{name}: readable sketches only; no saved solid was decoded or checked");
    rep.item("degraded", "Sketches without a reference solid", name,
             "Only decoded sketch geometry was delivered. Its completeness and shape could not be checked against a saved solid.", "sketches_unverified");
    for s in &summary {
        if s["status"] == "tbd" {
            rep.item("dropped", "Features not converted yet", s["name"].as_str().unwrap_or(""),
                     s["why"].as_str().unwrap_or("unresolved"), "feature_tbd");
        }
    }
    rep.details = json!({"feature_tree": summary, "shape_check": "unverified: no saved solid decoded"});
    Some((design, rep))
}

/// Adds SolidCraft's "recognise sheet metal" for each body, with the part's own sheet metal rule
/// (its thickness, bend radius and K-factor, so the flat pattern comes out as SolidWorks'); a
/// body SolidCraft can't take as sheet metal (two thicknesses, …) is left as it is, and so is
/// one the rule would change by more than RECOGNISE_TOL, in the part or in any body, or would move
/// a side of a body's box (SolidCraft remakes the body at the
/// rule's thickness: a rule whose thickness isn't the body's would change the part). `rules` are
/// the candidates; the one changing the volume least is kept. Returns the bodies recognised.
fn recognise_sheet(design: &mut Value, bodies: &[String], rules: &[Value], ev: &mut dyn Evaluator) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let Some(solid) = ev.evaluate(design) else { return kept };
    let Some(before) = solid.volume.filter(|v| *v > 0.0) else { return kept };
    // SolidCraft remakes the bends as it takes them (a few tenths of a percent of the volume on
    // the parts tried); a rule of the wrong thickness changes it by far more
    let off = |v: f64| (v - before).abs() / before.abs().max(1.0);
    for b in bodies {
        let mut best: Option<(f64, Value)> = None;
        for rules in rules {
            let Some(rule) = rules["active"].as_str() else { continue };
            let mut trial = design.clone();
            let next = trial["next_id"].as_i64().unwrap_or(4);
            let mut feats = trial["features"].as_array().cloned().unwrap_or_default();
            feats.push(json!({"id": next, "name": format!("Sheet metal ({b})"), "suppressed": false, "component": 1,
                              "type": "sheet_recognize", "body": b, "rule": rule}));
            trial["features"] = json!(feats);
            trial["next_id"] = json!(next + 1);
            trial["sheet"] = rules.clone();
            // the format that knows sheet metal
            if trial["format"].as_str().is_some_and(|f| f < "solidcraft/55") {
                trial["format"] = json!("solidcraft/55");
            }
            let got = ev.evaluate(&trial);
            if std::env::var_os("SW2SC_TRACE").is_some() {
                let t = rules["rules"][0]["thickness"].clone();
                eprintln!("trace: recognise {b} at {t}: volume {:?} (solid {before}), errors {:?}", got.as_ref().and_then(|e| e.volume), got.as_ref().map(|e| &e.errors));
            }
            if let Some(o) = got.filter(|e| e.errors.is_empty() && bodies_kept(&solid, e)).and_then(|e| e.volume).map(off).filter(|o| *o <= RECOGNISE_TOL) {
                if best.as_ref().is_none_or(|(bo, _)| o < *bo) {
                    best = Some((o, trial));
                }
            }
        }
        if let Some((_, trial)) = best {
            *design = trial;
            kept.push(b.clone());
        }
    }
    kept
}

/// The part as its saved solid alone, with its properties and material: no feature tree is
/// read, so it takes seconds where a rebuild can take minutes.
pub fn convert_solid(sw: &SwFile, name: &str, file_name: &str, ev: &mut dyn Evaluator) -> Result<(Value, Report), String> {
    let mut rep = Report::default();
    let mut design = solid_design(sw, name, file_name, &mut rep, ev)?;
    let bodies = ev.evaluate(&design).map(|e| e.names).unwrap_or_default();
    crate::props::apply(sw, &mut design, &bodies, METADATA_KEY);
    rep.summary = format!("{name}: its solid");
    Ok((design, rep))
}

/// The design that holds the part's saved solid as an import feature.
fn solid_design(sw: &SwFile, name: &str, file_name: &str, rep: &mut Report, ev: &mut dyn Evaluator) -> Result<Value, String> {
    let ((step, warnings, left_out), bands) = crate::bands::noting(|| part_to_step(sw, name));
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
    if bands {
        // (see `bands`: the part written again with its folded bands parted, where that opens
        // with more of it solid)
        let mut other = design.clone();
        if let (Some(step), _, _) = crate::bands::parted(|| part_to_step(sw, name)) {
            other["features"][0]["step"] = json!(step);
            let volume = |e: Option<Eval>| e.and_then(|e| e.volume).map_or(0.0, f64::abs);
            let (was, now) = (volume(ev.evaluate(&design)), volume(ev.evaluate(&other)));
            if now > was * (1.0 + 1e-3) {
                return Ok(other);
            }
        }
    }
    Ok(design)
}

fn convert_shape(sw: &SwFile, name: &str, file_name: &str, ev: &mut dyn Evaluator) -> Result<(Value, Report), String> {
    let mut rep = Report::default();
    let base = match solid_design(sw, name, file_name, &mut rep, ev) {
        Ok(design) => design,
        Err(why) => return read(sw).and_then(|feats| sketches_without_solid(name, file_name, feats)).ok_or(why),
    };
    let mut feats = match read(sw) {
        Some(f) => f,
        None => {
            rep.summary = format!("{name}: the solid only (this file's feature stream isn't numbered yet)");
            rep.item("dropped", "Feature tree not read", name, "the file's feature stream isn't numbered yet; the part comes in as its solid", "tree_not_read");
            return Ok((base, rep));
        }
    };
    saved_text::prepare(sw, &mut feats);
    let mut design = base;
    if standalone::applies(&feats) {
        let mut summary = tree_summary(&feats);
        let (candidate, count) = standalone::append(&feats, &design, &mut summary);
        let checked = if count == 0 { true } else {
            let reference = ev.evaluate(&design);
            let proposed = ev.evaluate(&candidate);
            same(proposed.as_ref(), reference.as_ref()) && same_volume(proposed.as_ref(), reference.as_ref())
                && ev.shape_matches(&design, &candidate)
        };
        if checked {
            design = candidate;
            crate::visibility::hide_sketches(&mut design, &feats);
        } else {
            standalone::reject(&mut summary);
        }
        design["metadata"][METADATA_KEY]["feature_tree"] = json!(summary);
        for s in &summary {
            if s["status"] == "tbd" {
                rep.item("dropped", "Features not converted yet", s["name"].as_str().unwrap_or(""), s["why"].as_str().unwrap_or(""), "feature_tbd");
            } else if s["status"] == "kept" {
                rep.item("info", "Kept in the tree, making no solid", s["name"].as_str().unwrap_or(""), s["why"].as_str().unwrap_or(""), "feature_kept");
            }
        }
        rep.details = json!({"feature_tree": summary, "sketch_dimensions": sketch_dimension_coverage(&feats, &design)});
        rep.summary = format!("{name}: its imported solid, with {} independent sketches", if checked { count } else { 0 });
        rep.item("info", "No editable solid feature history", name, "the solid was imported or derived from another part file", "no_history");
        return Ok((design, rep));
    }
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
    let mut feats = feats;
    // a 3D sketch that isn't read whole doesn't stop the tree being tried: where no feature needs
    // it the rebuild matches the part without it, and where one does the check refuses the build
    for f in feats.iter_mut() {
        if f.cls == "mo3DProfileFeature_c" && (f.kind == "tbd" || f.sketch.as_ref().is_some_and(|s| !s.problems.is_empty())) {
            f.kind = "absorbed".into();
        }
    }
    let decoded = fully_decoded(&feats);
    // (with the partial tree wanted, what can be written is tried even where not all is read)
    let (mut usable, unread) = if !decoded && ev.keep_partial() { readable(&feats) } else { (feats.clone(), vec![]) };
    let import_choices = crate::design::imported_anchors::source_imports(&usable);
    let original = (!import_choices.is_empty()).then(|| usable.clone());
    let mut changed_import = false;
    for f in usable.iter_mut().filter(|f| f.kind == "import" && import_choices.contains(&f.name)) {
        let Some(body) = &f.import_body else { continue };
        let Some(step) = crate::step::body_step_with_snapping(body, &f.name, false) else { continue };
        if f.import_step.as_ref() != Some(&step) {
            f.import_step = Some(step);
            changed_import = true;
        }
    }
    let (mut built, mut outcome): (Option<Value>, Outcome) = if decoded || (ev.keep_partial() && fully_decoded(&usable)) {
        rebuild_placed(&mut usable, &design, name, ev, Some(&|built, feats| placed(&design, built, feats)))
    } else { (None, Outcome::default()) };
    // Source-confirmed sketch anchors can depend on the original tolerant edge. Try it first
    // before the search budget is spent, and retain the ordinary import as a fallback.
    if built.is_none() && changed_import && (decoded || (ev.keep_partial() && fully_decoded(&usable))) {
        if let Some(mut alt) = original {
            let (other, result) = rebuild_placed(&mut alt, &design, name, ev, Some(&|built, feats| placed(&design, built, feats)));
            if other.is_some() {
                built = other;
                outcome = result;
                usable = alt;
            }
        }
    }
    let all = std::mem::replace(&mut feats, usable);
    rep.details = json!({
        "feature_tree": summary,
        "rebuild": {"tries": outcome.tries, "timed_out": outcome.timed_out, "gave_up": outcome.gave_up, "stuck": outcome.stuck, "refused": outcome.refused,
                    "closest": if built.is_none() && decoded { json!(mismatch_signature(outcome.closest.as_ref(), outcome.reference.as_ref())) } else { Value::Null }},
    });
    let Some(built) = built else {
        if let Some(partial) = &outcome.partial {
            if let Some(why) = &outcome.not_compared {
                rep.item("degraded", "Shape could not be compared", name, &format!("{why}. Nothing checked the tree, so extrusion directions and sides are first guesses: check each one."), "shape_not_compared");
            }
            return Ok((partial_delivery(&design, partial, &unread, &feats, &all, name, &mut rep), rep));
        }
        if decoded {
            rep.summary = format!("{name}: its solid, with the feature tree in the metadata (the tree's rebuild didn't match the solid)");
            rep.item("degraded", "Feature tree read but not used", name,
                     &match (&outcome.closest, &outcome.stuck) {
                         // no whole build to compare: where it got no further says more
                         (None, Some(at)) => format!("its rebuild stops at {at}"),
                         _ => format!("its rebuild didn't match the part's own solid: {}", mismatch_signature(outcome.closest.as_ref(), outcome.reference.as_ref())),
                     },
                     "tree_mismatch");
        } else if feats.iter().all(|f| ["import", "sketch", "plane", "absorbed"].contains(&f.kind.as_str()))
            && (feats.is_empty() || feats.iter().any(|f| f.kind == "import"))
        {
            // an imported body, or a mirror of another part file: no history in this file to rebuild
            rep.summary = format!("{name}: its solid (the part has no feature history of its own: an imported or derived body)");
            rep.item("info", "No feature history in this file", name, "an imported body, or a part derived from another part file", "no_history");
        } else {
            rep.summary = format!("{name}: its solid, with the feature tree in the metadata (not every feature converts yet)");
        }
        if ev.keep_partial() {
            rep.item("info", "No tree to keep", name, "Nothing that makes a solid could be built, so the part comes in as its imported solid.", "partial_tree_empty");
        }
        return Ok((design, rep));
    };
    let mut final_design = placed(&design, &built, &feats);
    // the final design, components and all, must still match the imported solid (the search has
    // checked that, unless something was changed in it since)
    let checked = outcome.checked.as_ref() == Some(&final_design);
    let (a, b) = if checked { (None, None) } else { (ev.evaluate(&design), ev.evaluate(&final_design)) };
    if !checked && (!same(b.as_ref(), a.as_ref()) || !same_volume_within(b.as_ref(), a.as_ref(), shape_rel(&design, &final_design))
        || !ev.shape_matches(&design, &final_design) && crate::verify::close_round(ev, &design, &final_design).is_none()) {
        if std::env::var_os("SW2SC_TRACE").is_some() {
            eprintln!("trace: placed in its component: {:?}, the solid {:?}", b.as_ref().map(|e| (e.volume, e.area, e.com, &e.errors)), a.as_ref().map(|e| (e.volume, e.area, e.com)));
        }
        rep.summary = format!("{name}: its solid, with the feature tree in the metadata (the rebuilt design didn't match)");
        rep.item("degraded", "Feature tree read but not used", name, "the rebuilt design, placed in its component, didn't match the solid", "tree_mismatch");
        if ev.keep_partial() {
            let suppressed = outcome.left_out.iter().map(|x| (x.0.clone(), format!("SolidCraft can't build it: {}", x.1))).collect();
            let partial = Partial { design: built.clone(), suppressed, missing: vec![], short: vec![] };
            return Ok((partial_delivery(&design, &partial, &unread, &feats, &all, name, &mut rep), rep));
        }
        return Ok((design, rep));
    }
    rep.tree = true;
    let n = final_design["features"].as_array().map_or(0, Vec::len);
    let coverage = sketch_dimension_coverage(&feats, &final_design);
    let missing = coverage["missing"].as_array().map_or(0, Vec::len);
    rep.details["sketch_dimensions"] = coverage;
    if !outcome.left_out.is_empty() {
        let names = outcome.left_out.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(", ");
        for (feature, why) in &outcome.left_out {
            rep.item("degraded", "Suppressed: SolidCraft can't build it", feature,
                &format!("The shape differs from the original here: this feature is in the tree but suppressed. SolidCraft refuses it ({why}). The rest of the shape was compared with the original and agrees."), "feature_suppressed");
            for s in final_design["metadata"][METADATA_KEY]["feature_tree"].as_array_mut().into_iter().flatten().filter(|s| s["name"] == feature.as_str()) {
                s["status"] = json!("suppressed");
                s["why"] = json!(why);
            }
        }
        rep.details["feature_tree"] = final_design["metadata"][METADATA_KEY]["feature_tree"].clone();
        rep.details["shape_check"] = json!(format!("Differs from the original: {names} suppressed. The rest agrees."));
        rep.details["suppressed"] = json!(outcome.left_out.iter().map(|x| &x.0).collect::<Vec<_>>());
        rep.summary = format!("{name}: rebuilt from its {n} features, but NOT the original shape: SolidCraft can't build {names}, left suppressed. The rest agrees");
    } else if let Some(apart) = outcome.close_round {
        let note = format!("A round differs from the original by {apart:.2} mm3. The feature tree is kept because you ticked \"Keep the feature tree when a round differs slightly\".");
        rep.details["shape_check"] = json!(note);
        rep.item("degraded", "A round differs slightly", name, &note, "round_differs");
    } else if let Some(note) = ev.shape_check_note() {
        rep.details["shape_check"] = json!(note);
        rep.item("info", "Shape comparison", name, note, "shape_comparison");
    }
    let eased: Vec<String> = final_design["features"].as_array().into_iter().flatten()
        .filter(|g| g["radius"].as_str().is_some_and(|r| r.ends_with(&format!(" - {}", crate::left_out::EASE_MM))))
        .filter_map(|g| g["name"].as_str().map(String::from)).collect();
    for f in &eased {
        rep.item("info", "Radius made 0.0001 mm smaller", f, "It is exactly as wide as a face beside its edge, which SolidCraft can't round at the full radius. Its dimension keeps the original value.", "radius_eased");
    }
    if outcome.left_out.is_empty() {
        let how = if outcome.close_round.is_some() { "a round differs slightly" } else { "shape checked" };
        rep.summary = format!("{name}: rebuilt from its {n} features ({how})");
    }
    if missing > 0 {
        rep.item("degraded", "Sketch dimensions not retained", name,
            &format!("{missing} decoded sketch dimensions do not drive constraints in the delivered tree."), "dimensions_incomplete");
    }
    // (after what the comparison had to say is reported: this compares again)
    if outcome.left_out.is_empty() {
        if let Some(attached) = crate::on_face::attach(&design, &final_design, &feats, ev) { final_design = attached; }
        if let Some(linked) = crate::link_points::link(&final_design, ev) { final_design = linked; }
        retain_edge_references(&mut final_design, ev);
    }
    // the part's colours, which the imported solid carried in its STEP styles (F-014)
    let bodies: Vec<String> = final_design["features"].as_array().into_iter().flatten()
        .filter_map(|g| g.get("body_names").and_then(Value::as_array))
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let (looks, said) = crate::colours::appearances(sw, &bodies);
    if let Some(looks) = looks {
        final_design["appearances"] = looks;
    }
    rep.details["colours"] = json!(said);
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
    let mut said = String::from("The shape does NOT match the original.");
    if !suppressed.is_empty() {
        said.push_str(&format!(" Suppressed: {suppressed}."));
    }
    if !left.is_empty() {
        said.push_str(&format!(" Not in the tree: {left}."));
    }
    if suppressed.is_empty() && left.is_empty() {
        said.push_str(" Every feature builds, but the result differs: check each against your part.");
    }
    rep.item("degraded", "Shape does not match: tree kept as far as it builds", name,
        &format!("{said} The tree is kept instead of the imported solid because you ticked \"Keep the tree when the rebuild fails\"."), "partial_tree");
    rep.partial = true;
    rep.summary = format!("{name}: NOT the original shape: feature tree kept as far as it builds ({} suppressed, {} not in the tree)", partial.suppressed.len(), missing.len());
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
        // (a path pattern names its sketch inside its own "pattern")
        if let Some(s) = f["pattern"]["path_sketch"].as_i64() {
            g["pattern"]["path_sketch"] = serde_json::json!(remap.get(&s).copied().unwrap_or(s));
        }
        for key in ["sketch", "path_sketch"] {
            if let Some(s) = g.get(key).and_then(Value::as_i64) {
                g[key] = json!(remap.get(&s).copied().unwrap_or(s));
            }
        }
        for key in ["sections", "rails"] {
            // a loft's profiles and guide curves
            for item in g.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(s) = item.get("sketch").and_then(Value::as_i64) {
                    item["sketch"] = json!(remap.get(&s).copied().unwrap_or(s));
                }
            }
        }
        if let Some(s) = g.get("points").and_then(|p| p.get("sketch")).and_then(Value::as_i64) {
            g["points"]["sketch"] = json!(remap.get(&s).copied().unwrap_or(s)); // a hole's sketch
        }
        for link in g.pointer_mut("/sketch/links").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(s) = link["source"]["sketch"].as_i64() {
                link["source"]["sketch"] = json!(remap.get(&s).copied().unwrap_or(s)); // a point projected from another sketch
            }
        }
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
        if let Some(s) = g.get("extent").and_then(|e| e.get("to_ref")).and_then(|r| r.get("sketch")).and_then(Value::as_i64) {
            g["extent"]["to_ref"]["sketch"] = json!(remap.get(&s).copied().unwrap_or(s)); // the point an extrude ends at
        }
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

    #[test]
    fn a_sketch_without_a_saved_solid_is_delivered_as_unverified() {
        let mut sketch = Sketch::new("Path", 0);
        sketch.add_plane(&(FRONT, [0.0; 3]), "sketch frame", false);
        sketch.spatial_lines.push((7, [0.0; 3], [0.001, 0.002, 0.003]));
        sketch.problems.push("remaining curves unresolved".into());
        let mut feature = Feature::new("sketch", "Path", 0, "");
        feature.sketch = Some(sketch);
        let (design, report) = sketches_without_solid("Part", "part.sldprt", vec![feature]).unwrap();
        assert_eq!(design["features"][0]["type"], "sketch");
        assert_eq!(design["features"][0]["component"], 1);
        assert_eq!(design["features"][0]["sketch"]["wires"][0]["pts"][1], json!([1.0, 2.0, 3.0]));
        assert_eq!(design["metadata"][METADATA_KEY]["feature_tree"][0]["status"], "tbd");
        assert!(!report.tree);
        assert_eq!(report.details["shape_check"], "unverified: no saved solid decoded");
    }

    #[test]
    fn a_missing_solid_cannot_hide_a_solid_feature_or_an_empty_sketch() {
        assert!(sketches_without_solid("Part", "part.sldprt", vec![Feature::new("boss", "Boss", 0, "")]).is_none());
        let mut feature = Feature::new("sketch", "Sketch", 0, "");
        feature.sketch = Some(Sketch::new("Sketch", 0));
        assert!(sketches_without_solid("Part", "part.sldprt", vec![feature]).is_none());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_body_that_moves_is_not_kept_as_recognised() {
        let eval = |top: f64, volume: f64| crate::verify::Eval {
            volumes: vec![Some(10000.0), Some(volume)],
            names: vec!["a".into(), "b".into()],
            boxes: vec![Some([0.0, 0.0, 0.0, 100.0, 50.0, 2.0]), Some([0.0, 0.0, 10.0, 100.0, 50.0, top])],
            ..Default::default()
        };
        assert!(super::bodies_kept(&eval(12.0, 10000.0), &eval(12.001, 10020.0)));
        assert!(!super::bodies_kept(&eval(12.0, 10000.0), &eval(15.0, 10000.0)));
        assert!(!super::bodies_kept(&eval(12.0, 10000.0), &eval(12.0, 2500.0)));
        assert!(!super::bodies_kept(&eval(12.0, 10000.0), &crate::verify::Eval::default()));
    }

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
