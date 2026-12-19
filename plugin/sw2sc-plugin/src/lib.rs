//! The SolidCraft importer: a SolidWorks part (`.sldprt`) in, a SolidCraft design out, with its
//! feature tree where the tree rebuilds to the part's own solid.
//!
//! The converter is `sw2sc-core`; this crate gives it SolidCraft through the importer world:
//! the file through `source`, the result through `design`, and the rebuild check through
//! `evaluate` (the staged design measured in a private session, as `solidcraft-cli eval` does).

wit_bindgen::generate!({ path: "wit", world: "importer-plugin" });

use craft::plugin::types::{FieldFailure, PluginError};
use craft::plugin::{clock, control, design, evaluate, log, source};
use exports::craft::plugin::importer::Guest;
use serde_json::{json, Value};
use sw2sc_core::convert::convert_part;
use sw2sc_core::swfile::SwFile;
use sw2sc_core::verify::{check_shape_by_faces, eval_from, Eval, Evaluator};

const CHUNK: usize = 1 << 20;

struct HostEvaluator {
    start_ms: u64,
    /// Evaluations so far: a second each at least, so the time budget runs out even where the
    /// clock reads 0 (a plugin whose clock permission wasn't granted).
    evals: std::cell::Cell<u64>,
    shape_failure: Option<&'static str>,
    /// Why the last evaluation that failed failed (for the import report).
    last_error: std::cell::RefCell<String>,
}

impl HostEvaluator {
    /// Stage a design and run commands on it, one reply per command (None for a failed one).
    fn run(&mut self, d: &Value, commands: &[(&str, Value)]) -> Option<Vec<Value>> {
        self.evals.set(self.evals.get() + 1);
        let n = self.evals.get();
        if n % 5 == 1 {
            // the search can take minutes: say what it's doing (its budget is 300 s)
            let f = (self.now() / sw2sc_core::verify::TIME_BUDGET).min(1.0) as f32;
            control::progress(0.15 + 0.8 * f, &format!("Rebuilding the feature tree: {n} designs tried"));
        }
        evaluate::reset();
        let bytes = serde_json::to_vec(d).ok()?;
        // (the host refuses a staged design over 256 MiB, and stops the import with it)
        if bytes.len() > sw2sc_core::assembly::EVAL_LIMIT {
            self.fail(&format!("evaluate: a design of {} MB is more than SolidCraft stages", bytes.len() >> 20));
            return None;
        }
        for chunk in bytes.chunks(CHUNK) {
            if let Err(e) = evaluate::stage(chunk) {
                self.fail(&format!("evaluate: staging failed: {e:?}"));
                return None;
            }
        }
        let mut out = Vec::new();
        for (cmd, args) in commands {
            let reply = match evaluate::run(cmd, &args.to_string()) {
                Ok(r) => r,
                Err(e) => {
                    self.fail(&format!("evaluate: {cmd} failed: {e:?}"));
                    return None;
                }
            };
            let Ok(v) = serde_json::from_str::<Value>(&reply) else {
                self.fail(&format!("evaluate: {cmd}: a reply of {} bytes that isn't JSON", reply.len()));
                return None;
            };
            if v.get("error").is_some_and(|e| !e.is_null()) && v.as_object().is_some_and(|o| o.len() == 1) {
                self.fail(&format!("evaluate: {cmd}: {}", v["error"]));
                return None;
            }
            out.push(v);
        }
        Some(out)
    }

    /// Every body of the staged design measured, and their total volume and area: at once, or,
    /// where that reply is more than the 1 MiB one may be (an assembly's thousands of bodies),
    /// by their names in batches.
    fn measure_all(&self) -> Option<(Value, Value)> {
        let call = |cmd: &str, args: Value| -> Result<Value, String> {
            let reply = evaluate::run(cmd, &args.to_string()).map_err(|e| format!("evaluate: {cmd} failed: {e:?}"))?;
            let v: Value = serde_json::from_str(&reply).map_err(|_| format!("evaluate: {cmd}: a reply of {} bytes that isn't JSON", reply.len()))?;
            match v.get("error").filter(|e| !e.is_null()) {
                Some(e) if v.as_object().is_some_and(|o| o.len() == 1) => Err(format!("evaluate: {cmd}: {e}")),
                _ => Ok(v),
            }
        };
        match call("inspect.measure", json!({})) {
            Ok(v) => return Some((v["bodies"].clone(), v["total"].clone())),
            Err(e) if !e.contains("LimitExceeded") => {
                self.fail(&e);
                return None;
            }
            Err(_) => {}
        }
        let names = match call("inspect.measure", json!({"names_only": true})) {
            Ok(v) => v["bodies"].as_array().map(|b| b.iter().filter_map(|x| x["name"].as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default(),
            Err(e) => {
                self.fail(&e);
                return None;
            }
        };
        let (mut all, mut volume, mut area) = (Vec::new(), 0.0, 0.0);
        for batch in names.chunks(1000) {
            match call("inspect.measure", json!({"bodies": batch})) {
                Ok(v) => {
                    volume += v["total"]["volume_mm3"].as_f64().unwrap_or(0.0);
                    area += v["total"]["area_mm2"].as_f64().unwrap_or(0.0);
                    all.extend(v["bodies"].as_array().cloned().unwrap_or_default());
                }
                Err(e) => {
                    self.fail(&e);
                    return None;
                }
            }
        }
        Some((Value::Array(all), json!({"volume_mm3": volume, "area_mm2": area})))
    }

    fn fail(&self, why: &str) {
        log::log(log::Level::Warn, why);
        *self.last_error.borrow_mut() = why.to_string();
    }

    fn per_body(&mut self, d: &Value, what: &str) -> Option<Value> {
        let r = self.run(d, &[("inspect.measure", json!({}))])?;
        let names: Vec<String> = r[0]["bodies"].as_array()?.iter().filter_map(|b| b["name"].as_str().map(String::from)).collect();
        if names.is_empty() {
            return None;
        }
        let cmds: Vec<(&str, Value)> = names.iter().map(|n| (if what == "edges" { "model.edges" } else { "model.faces" }, json!({"body": n}))).collect();
        // (the design is staged already: a run after staging uses it; staging again would reset)
        let mut all = Vec::new();
        for (cmd, args) in cmds {
            let reply = evaluate::run(cmd, &args.to_string()).ok()?;
            let v: Value = serde_json::from_str(&reply).ok()?;
            all.extend(v[what].as_array().cloned().unwrap_or_default());
        }
        Some(Value::Array(all))
    }
}

impl Evaluator for HostEvaluator {
    fn evaluate(&mut self, d: &Value) -> Option<Eval> {
        // (the timeline as a summary, each feature's error where it has one: an assembly's whole
        // timeline is more than the 1 MiB a reply may be)
        let r = self.run(d, &[("document.inspect", json!({"timeline": "summary", "bodies": false}))])?;
        let timeline = r[0]["timeline"].clone();
        let (bodies, total) = self.measure_all()?;
        Some(eval_from(&json!({"bodies": bodies, "total": total, "timeline": timeline})))
    }

    fn edges(&mut self, d: &Value) -> Option<Value> {
        self.per_body(d, "edges")
    }

    fn faces(&mut self, d: &Value) -> Option<Value> {
        self.per_body(d, "faces")
    }

    fn difference_volume(&mut self, _target: &Value, _tool: &Value) -> Option<f64> {
        None
    }

    fn shape_matches(&mut self, reference: &Value, candidate: &Value) -> bool {
        // The host permits read-only inspection only, not insertion or boolean commands.
        let result = check_shape_by_faces(self, reference, candidate);
        self.shape_failure = result.err();
        result.is_ok()
    }

    fn now(&self) -> f64 {
        if control::cancelled() {
            return f64::INFINITY; // the user cancelled: the search's time is up
        }
        // (a clock that reads 0 wasn't granted: then each evaluation counts as a second; where it
        // was, the time is the clock's, as an assembly's hundreds of quick ones take far less)
        if self.start_ms == 0 {
            return self.evals.get() as f64;
        }
        clock::now().saturating_sub(self.start_ms) as f64 / 1000.0
    }
}

fn invalid(field: &str, reason: impl ToString) -> PluginError {
    PluginError::InvalidInput(FieldFailure { field: field.into(), reason: reason.to_string() })
}

/// A file next to the one being imported, all of it (`input_folder`).
fn read_beside(path: &str) -> Option<Vec<u8>> {
    let size = source::size(path).ok()??;
    let mut bytes = Vec::with_capacity(size as usize);
    while (bytes.len() as u64) < size {
        let chunk = source::read(path, bytes.len() as u64, CHUNK as u32).ok()?;
        if chunk.is_empty() {
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

/// An assembly: its parts read from its folder (where SolidWorks saved them below the
/// assembly's own folder, else by their name), placed as SolidWorks placed them, its mates as
/// joints.
fn open_assembly(sw: &SwFile, name: &str, ev: &mut HostEvaluator) -> Result<(serde_json::Value, sw2sc_core::convert::Report), PluginError> {
    use sw2sc_core::assembly::{add_joints, basename, convert_assembly, tree};
    control::progress(0.1, "Reading the assembly's tree");
    let root_file = tree(sw).and_then(|t| t.models.get(&t.root).map(|m| m.file.clone())).unwrap_or_default();
    let mut n = 0usize;
    let mut open = |p: &str| -> Option<SwFile> {
        n += 1;
        control::progress((0.1 + 0.01 * n as f32).min(0.6), &format!("Reading part {n}: {}", basename(p)));
        // (saved outside the assembly's folder, `…\bought\maker\x.sldprt`: looked for under
        // the saved path's last folders below the assembly's, where a copy can put them)
        let found = sw2sc_core::assembly::lookup_paths(&root_file, p).iter().find_map(|r| source::resolve(r).ok().flatten())?;
        let bytes = read_beside(&found)?;
        // (a subassembly: only what its conversion reads, not its display data)
        if found.to_lowercase().ends_with(".sldasm") {
            SwFile::from_bytes_only(basename(&found), &bytes, &sw2sc_core::assembly::assembly_stream).ok()
        } else {
            SwFile::from_bytes(basename(&found), &bytes).ok()
        }
    };
    let (mut d, mut report) = convert_assembly(sw, name, &mut open).map_err(PluginError::Unsupported)?;
    let (patterns, left) = sw2sc_core::assembly::add_patterns(sw, &mut d, ev);
    if !patterns.is_empty() {
        report.item("info", "Component patterns taken", name, &patterns.join(", "), "patterns_taken");
    }
    for (p, why) in &left {
        report.item("dropped", "Component patterns kept as placements", p, why, "pattern_skipped");
    }
    control::progress(0.7, "Turning the mates into joints");
    let (taken, skipped) = add_joints(sw, &mut d, ev);
    if taken > 0 {
        report.item("info", "Mates taken as joints", name, &format!("{taken} mates"), "mates_taken");
    }
    for (m, why) in &skipped {
        report.item("dropped", "Mates not taken", m, why, "mate_skipped");
    }
    let failed = ev.last_error.borrow().clone();
    if !failed.is_empty() {
        report.item("info", "A check SolidCraft didn't evaluate", name, &failed, "evaluate_failed");
    }
    report.summary = format!("{}; {taken} mates as joints", report.summary);
    Ok((d, report))
}

struct Importer;

impl Guest for Importer {
    fn import_file(_entry: String, file: source::FileInfo, _options: String) -> Result<String, PluginError> {
        let mut bytes = Vec::with_capacity(file.size as usize);
        while (bytes.len() as u64) < file.size {
            let chunk = source::read("", bytes.len() as u64, CHUNK as u32)?;
            if chunk.is_empty() {
                break;
            }
            bytes.extend_from_slice(&chunk);
            control::progress(0.1 * bytes.len() as f32 / file.size.max(1) as f32, "Reading the part");
        }
        let name = file.name.rsplit_once('.').map_or(file.name.as_str(), |(n, _)| n).to_string();
        // (an assembly: only the streams its conversion reads, the file's bytes let go after)
        let sw = if file.name.to_lowercase().ends_with(".sldasm") {
            SwFile::from_bytes_only(&file.name, &bytes, &sw2sc_core::assembly::assembly_stream)
        } else {
            SwFile::from_bytes(&file.name, &bytes)
        }
        .map_err(|e| invalid("file", e.0))?;
        drop(bytes);
        let mut ev = HostEvaluator { start_ms: clock::now(), evals: std::cell::Cell::new(0), shape_failure: None, last_error: Default::default() };
        let (d, mut report) = if sw.streams.contains_key("swXmlContents/COMPINSTANCETREE") {
            open_assembly(&sw, &name, &mut ev)?
        } else {
            control::progress(0.15, "Reading the feature tree and the solid");
            convert_part(&sw, &name, &file.name, &mut ev).map_err(PluginError::Unsupported)?
        };
        if let Some(reason) = ev.shape_failure {
            report.details["host_shape_check"] = json!(reason);
        }
        log::log(log::Level::Info, &report.summary);
        control::progress(0.95, "Writing the design");
        let text = serde_json::to_vec(&d).map_err(|e| invalid("design", e))?;
        for chunk in text.chunks(CHUNK) {
            design::write(chunk)?;
        }
        Ok(report.to_json().to_string())
    }
}

export!(Importer);
