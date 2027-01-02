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
use sw2sc_core::convert::{convert_part, convert_solid, report_shape_check};
use sw2sc_core::swfile::SwFile;
use sw2sc_core::verify::{check_shape_by_faces, eval_from, same, a_plane_apart, same_boundary, same_volume, shape_differences_within, Eval, Evaluator};

const CHUNK: usize = 1 << 20;

/// Restrict staged differences to a single, unplaced part. Combining independent document
/// timelines requires remapping every reference. Appending the self-contained STEP import to
/// the other timeline preserves its existing feature IDs and sketch references instead.
fn unplaced_part(d: &Value) -> bool {
    let components = d.get("components").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let occurrences = d.get("occurrences").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    if components.is_empty() && occurrences.is_empty() {
        return d["features"].as_array().is_some_and(|fs| fs.iter().all(|f| f.get("component").is_none()));
    }
    if components.len() != 1 || occurrences.len() != 1 || components[0]["parent"].as_u64() != Some(0)
        || occurrences[0]["parent"].as_u64() != Some(0)
    {
        return false;
    }
    let Some(component) = components[0]["id"].as_u64() else { return false };
    if occurrences[0]["component"].as_u64() != Some(component)
        || !d["features"].as_array().is_some_and(|fs| fs.iter().all(|f| f["component"].as_u64() == Some(component)))
    {
        return false;
    }
    let Some(matrix) = occurrences[0]["transform"].as_array() else { return false };
    matrix.len() == 4 && matrix.iter().enumerate().all(|(r, row)| {
        row.as_array().is_some_and(|row| row.len() == 4 && row.iter().enumerate().all(|(c, v)| {
            v.as_f64().is_some_and(|n| (n - if r == c { 1.0 } else { 0.0 }).abs() <= 1e-12)
        }))
    })
}

/// Whether the note SolidCraft puts on a cut leaves its result usable. Since 0.69 a cut that leaves
/// nothing says "the cut removes all of `Body`": what a perfect match should give, so it is taken
/// where no body is left. Any other note means the cut may not be what was asked for.
fn cut_note_allows(note: Option<&Value>, nothing_left: bool) -> bool {
    match note {
        None | Some(Value::Null) => true,
        Some(Value::String(note)) => note.is_empty() || nothing_left && note.strip_prefix("the cut removes all of `")
            .and_then(|rest| rest.strip_suffix('`')).is_some_and(|name| !name.is_empty() && !name.contains('`')),
        Some(_) => false,
    }
}

/// Make an inspection-only design that cuts one independently evaluated body from another.
/// One side must be a self-contained imported reference and both sides must be single parts.
fn difference_design(target: &Value, tool: &Value, target_name: &str, tool_name: &str) -> Option<(Value, u64)> {
    if target_name.is_empty() || tool_name.is_empty() || !unplaced_part(target) || !unplaced_part(tool) {
        return None;
    }
    let import = |d: &Value| -> Option<Value> {
        let fs = d["features"].as_array()?;
        if fs.len() != 1 || fs[0]["type"] != "import" || fs[0]["suppressed"] == true
            || !fs[0]["step"].as_str().is_some_and(|s| !s.is_empty())
        {
            return None;
        }
        Some(fs[0].clone())
    };
    let (base, mut reference, reference_is_target) = if let Some(f) = import(tool) {
        (target, f, false)
    } else {
        (tool, import(target)?, true)
    };
    let mut result = base.clone();
    let fs = base["features"].as_array()?;
    if fs.is_empty() { return None; }
    let mut max_id = base["next_id"].as_u64().unwrap_or(0);
    for value in base.as_object()?.values().filter_map(Value::as_array).flatten() {
        if let Some(id) = value.get("id").and_then(Value::as_u64) { max_id = max_id.max(id); }
    }
    let import_id = max_id.checked_add(1)?;
    let cut_id = import_id.checked_add(1)?;
    result["next_id"] = json!(cut_id.checked_add(1)?);
    let component = base["components"].as_array().and_then(|cs| cs.first()).and_then(|c| c.get("id")).cloned();
    reference["id"] = json!(import_id);
    if let Some(id) = &component { reference["component"] = id.clone(); } else { reference.as_object_mut()?.remove("component"); }
    // STEP can name its body identically to a body in the other document. Request a fresh
    // body name for the staged import, using the document's explicit naming fields. All
    // references in the original timeline remain unchanged.
    fn contains_string(v: &Value, s: &str) -> bool {
        match v {
            Value::String(t) => t == s,
            Value::Array(a) => a.iter().any(|v| contains_string(v, s)),
            Value::Object(o) => o.values().any(|v| contains_string(v, s)),
            _ => false,
        }
    }
    let body_name = (0..=fs.len() * 3 + 3).map(|i| if i == 0 { "__comparison_body".to_owned() } else { format!("__comparison_body{i}") })
        .find(|name| name != target_name && name != tool_name && !contains_string(base, name))?;
    reference["body_names"] = json!([body_name]);
    reference["requested_body_names"] = json!([body_name]);
    // Feature names are used by some timeline references, so avoid a duplicate in the base.
    let unique_name = |prefix: &str| -> Option<String> {
        (0..=fs.len()).map(|i| if i == 0 { prefix.to_owned() } else { format!("{prefix}{i}") })
            .find(|name| fs.iter().all(|f| f["name"].as_str() != Some(name.as_str())))
    };
    if fs.iter().any(|f| f["name"] == reference["name"]) { reference["name"] = json!(unique_name("__comparison_reference")?); }
    let (target_name, tool_name) = if reference_is_target { (body_name.as_str(), tool_name) } else { (target_name, body_name.as_str()) };
    let mut cut = json!({"id": cut_id, "name": unique_name("__comparison_cut")?, "type": "combine", "suppressed": false,
        "target": target_name, "tools": [tool_name], "operation": "cut", "keep_tools": false});
    if let Some(id) = component { cut["component"] = id; }
    result["features"].as_array_mut()?.extend([reference, cut]);
    Some((result, cut_id))
}

/// A design that measures both differences between a part and the solid it should be, in one build.
struct BothWays {
    design: Value,
    /// The cuts: the part out of a box round both, the solid out of what is left of the box, the
    /// solid out of the part.
    cuts: [u64; 3],
    box_name: String,
    box_volume: f64,
}

/// `difference_design` for both directions at once. What the part has too much is the part without
/// the solid, as there. What it lacks is what the solid takes from a box with the part cut out of it:
/// cutting the part from the solid itself takes SolidCraft up to twenty times as long.
fn both_ways_design(part: &Value, solid: &Value, part_name: &str, solid_name: &str, lo: [f64; 3], hi: [f64; 3]) -> Option<BothWays> {
    let (mut design, last) = difference_design(part, solid, part_name, solid_name)?;
    let fs = design["features"].as_array_mut()?;
    let cut = fs.pop()?;
    if cut["target"] != part_name { return None; } // (the part is an import itself)
    let import = fs.pop()?;
    let box_name = "__comparison_box";
    if fs.iter().any(|f| f.to_string().contains(box_name)) { return None; }
    let size: [f64; 3] = std::array::from_fn(|k| hi[k] - lo[k]);
    let margin = 1.0 + 0.1 * size.iter().copied().fold(0.0, f64::max);
    if !margin.is_finite() || size.iter().any(|s| *s < 0.0) { return None; }
    let side: [f64; 3] = std::array::from_fn(|k| (size[k] + 2.0 * margin).ceil());
    let corner: [f64; 3] = std::array::from_fn(|k| lo[k] - margin);
    let cuts = [last + 1, last + 2, last + 3];
    let step = |id: u64, name: &str, target: &str, tools: &Value| {
        let mut c = cut.clone();
        c["id"] = json!(id);
        c["name"] = json!(name);
        c["target"] = json!(target);
        c["tools"] = tools.clone();
        c["keep_tools"] = json!(true);
        c
    };
    let mut block = json!({"id": last, "name": box_name, "type": "box", "suppressed": false, "corner": corner,
        "length": side[0].to_string(), "width": side[1].to_string(), "height": side[2].to_string(),
        "operation": "new_body", "body_names": [box_name]});
    if let Some(c) = cut.get("component") { block["component"] = c.clone(); }
    let around = step(cuts[0], "__comparison_box_1", box_name, &json!([part_name]));
    let lacking = step(cuts[1], "__comparison_box_2", box_name, &cut["tools"]);
    let mut extra = cut.clone();
    extra["id"] = json!(cuts[2]);
    fs.extend([import, block, around, lacking, extra]);
    design["next_id"] = json!(last + 4);
    Some(BothWays { design, cuts, box_name: box_name.into(), box_volume: side.iter().product() })
}

/// (Too much, lacking) as `both_ways_design` measured them, where every step did what it should.
/// What the box still has shows that the part went out of it whole: a step that did nothing leaves
/// far too much, and the part is refused.
fn read_both_ways(b: &BothWays, timeline: &[Value], bodies: &[Value], part_volume: f64) -> Option<(f64, f64)> {
    if timeline.iter().any(|f| f.get("error").is_some_and(|e| !e.is_null() && e.as_str() != Some(""))) { return None; }
    let volume = |b: &Value| b["volume_mm3"].as_f64().filter(|v| v.is_finite() && *v > 0.0);
    // (a part with a closed cavity leaves a piece of the box in it, which the second cut passes by)
    let piece = format!("{} (", b.box_name);
    if bodies.iter().any(|x| x["name"].as_str().is_some_and(|n| n.starts_with(&piece))) { return None; }
    let (left, too_much): (Vec<&Value>, Vec<&Value>) = bodies.iter().partition(|x| x["name"] == b.box_name.as_str());
    let [left] = left[..] else { return None };
    let extra = too_much.iter().map(|x| volume(x)).sum::<Option<f64>>()?;
    for (k, id) in b.cuts.iter().enumerate() {
        let cut = timeline.iter().find(|f| f["id"].as_u64() == Some(*id))?;
        if cut["type"] != "CombineFeature" || cut["suppressed"] == true || cut["rolled_back"] == true { return None; }
        let note = cut.get("warning");
        let text = note.and_then(Value::as_str).unwrap_or("");
        let usual = match k {
            0 => text.starts_with(&format!("the cut leaves a closed cavity inside `{}` that opens on no face", b.box_name)),
            1 => text == format!("the cut removes no material; check that the tool bodies overlap `{}`", b.box_name),
            _ => cut_note_allows(note, too_much.is_empty()),
        };
        if !usual && !cut_note_allows(note, false) { return None; }
    }
    Some((extra, b.box_volume - part_volume - volume(left)?))
}

/// What SolidCraft was last given and what it measured, so it does not build a design again only
/// to be asked something else about it (a large part takes ten seconds and more to build). Designs
/// are compared by all their bytes: only the very same design is answered from here.
#[derive(Default)]
struct Memory {
    /// The design staged now.
    staged: Option<Vec<u8>>,
    measured: Vec<Measured>,
}

struct Measured {
    design: Vec<u8>,
    eval: Eval,
    /// The name of its only body, once that is checked.
    only_body: Option<String>,
}

impl Memory {
    const DESIGNS: usize = 4;
    /// Larger ones (assemblies) aren't kept.
    const BYTES: usize = 16 << 20;

    fn is_staged(&self, design: &[u8]) -> bool {
        self.staged.as_deref() == Some(design)
    }

    fn set_staged(&mut self, design: Vec<u8>) {
        self.staged = (design.len() <= Self::BYTES).then_some(design);
    }

    fn find(&self, design: &[u8]) -> Option<&Measured> {
        self.measured.iter().find(|m| m.design == design)
    }

    fn keep(&mut self, design: Vec<u8>, eval: Eval) {
        if design.len() > Self::BYTES || self.find(&design).is_some() { return; }
        if self.measured.len() == Self::DESIGNS { self.measured.remove(0); }
        self.measured.push(Measured { design, eval, only_body: None });
    }

    fn set_only_body(&mut self, design: &[u8], name: &str) {
        if let Some(m) = self.measured.iter_mut().find(|m| m.design == design) { m.only_body = Some(name.into()); }
    }
}

struct HostEvaluator {
    /// The user ticked "Keep the tree when the rebuild fails".
    keep_partial: bool,
    memory: Memory,
    /// SolidCraft's clock returns Unix seconds. Zero means the clock was not granted.
    start_seconds: u64,
    /// Used as a conservative fallback only when the clock was not granted.
    evals: std::cell::Cell<u64>,
    shape_failure: Option<&'static str>,
    shape_note: Option<&'static str>,
    /// Why the last evaluation that failed failed (for the import report).
    last_error: std::cell::RefCell<String>,
    /// How many seconds the latest design took the host (`elapsed_seconds`).
    last_seconds: std::cell::Cell<u64>,
}

/// Bound search work in seconds when the host clock is available. A missing or backwards
/// clock after a valid start cannot establish elapsed time, so stop the search safely.
/// `last`: how long the host took for the latest design; one that takes as long again must end
/// within the budget too, for nothing stops a call once it runs.
fn elapsed_seconds(start: u64, current: u64, evaluations: u64, last: u64) -> f64 {
    let elapsed = if start == 0 { evaluations as f64 } else {
        if current == 0 || current < start { return f64::INFINITY; }
        (current - start) as f64
    };
    if elapsed + last as f64 >= sw2sc_core::verify::TIME_BUDGET { f64::INFINITY } else { elapsed }
}

impl HostEvaluator {
    /// A host command is synchronous. Check on both sides so a slow call cannot start a
    /// sequence of further calls after cancellation or the search budget has elapsed.
    fn command(&self, cmd: &str, args: &Value) -> Result<Value, String> {
        if !self.now().is_finite() { return Err("evaluate: search stopped".into()); }
        let reply = evaluate::run(cmd, &args.to_string()).map_err(|e| format!("evaluate: {cmd} failed: {e:?}"))?;
        if !self.now().is_finite() { return Err("evaluate: search stopped".into()); }
        let v: Value = serde_json::from_str(&reply).map_err(|_| format!("evaluate: {cmd}: a reply of {} bytes that isn't JSON", reply.len()))?;
        if v.get("error").is_some_and(|e| !e.is_null()) && v.as_object().is_some_and(|o| o.len() == 1) {
            return Err(format!("evaluate: {cmd}: {}", v["error"]));
        }
        Ok(v)
    }

    /// The host's clock in whole Unix seconds, or 0 where it isn't to be asked.
    fn clock(&self) -> u64 {
        if self.start_seconds == 0 { 0 } else { clock::now() }
    }

    /// Stage a design and run commands on it, one reply per command (None for a failed one).
    fn run(&mut self, d: &Value, commands: &[(&str, Value)]) -> Option<Vec<Value>> {
        if !self.now().is_finite() { return None; }
        let started = self.clock();
        // (while it runs, only the limit itself counts)
        self.last_seconds.set(0);
        let out = self.run_design(d, commands);
        self.last_seconds.set(self.clock().saturating_sub(started));
        out
    }

    fn run_design(&mut self, d: &Value, commands: &[(&str, Value)]) -> Option<Vec<Value>> {
        let bytes = serde_json::to_vec(d).ok()?;
        // (the host refuses a staged design over 256 MiB, and stops the import with it)
        if bytes.len() > sw2sc_core::assembly::EVAL_LIMIT {
            self.fail(&format!("evaluate: a design of {} MB is more than SolidCraft stages", bytes.len() >> 20));
            return None;
        }
        if !self.memory.is_staged(&bytes) {
            self.evals.set(self.evals.get() + 1);
            let n = self.evals.get();
            if n % 5 == 1 {
                // the search can take minutes: say what it's doing (its budget is 300 s)
                let f = (self.now() / sw2sc_core::verify::TIME_BUDGET).min(1.0) as f32;
                control::progress(0.15 + 0.8 * f, &format!("Rebuilding the feature tree: {n} designs tried"));
            }
            self.memory.staged = None;
            evaluate::reset();
            for chunk in bytes.chunks(CHUNK) {
                if !self.now().is_finite() { return None; }
                if let Err(e) = evaluate::stage(chunk) {
                    self.fail(&format!("evaluate: staging failed: {e:?}"));
                    return None;
                }
            }
            self.memory.set_staged(bytes);
        }
        let mut out = Vec::new();
        for (cmd, args) in commands {
            match self.command(cmd, args) {
                Ok(v) => out.push(v),
                Err(e) => { self.fail(&e); self.memory.staged = None; return None; }
            }
        }
        Some(out)
    }

    /// The name of the design's only body, `e` being what the design measured; none where it has
    /// another number of bodies, an error or no volume.
    fn only_body(&mut self, d: &Value, e: &Eval) -> Option<String> {
        if !e.errors.is_empty() || e.names.len() != 1 || !e.volume.is_some_and(|v| v.is_finite() && v > 0.0) {
            return None;
        }
        let design = serde_json::to_vec(d).ok()?;
        if let Some(name) = self.memory.find(&design).and_then(|m| m.only_body.clone()) { return Some(name); }
        // A body that could not be measured may be absent from the totals. Check the
        // unfiltered count as well so an omitted body cannot make a part look single-body.
        let names = self.run(d, &[("inspect.measure", json!({"names_only": true}))])?.remove(0);
        let bodies = names["bodies"].as_array()?;
        if names["body_count"].as_u64()? != 1 || bodies.len() != 1 || bodies[0]["name"] != e.names[0] {
            return None;
        }
        self.memory.set_only_body(&design, &e.names[0]);
        Some(e.names[0].clone())
    }

    /// Every body of the staged design measured, and their total volume and area: at once, or,
    /// where that reply is more than the 1 MiB one may be (an assembly's thousands of bodies),
    /// by their names in batches.
    fn measure_all(&self) -> Option<(Value, Value)> {
        let call = |cmd: &str, args: Value| self.command(cmd, &args);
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

    /// (Too much, lacking) of a part against its solid, from one build (`both_ways_design`).
    fn both_differences(&mut self, part: &Value, solid: &Value) -> Option<(f64, f64)> {
        let (p, s) = (self.evaluate(part)?, self.evaluate(solid)?);
        let (part_name, solid_name) = (self.only_body(part, &p)?, self.only_body(solid, &s)?);
        let (a, b, c, d) = (p.lo?, s.lo?, p.hi?, s.hi?);
        let lo = std::array::from_fn(|k| a[k].min(b[k]));
        let hi = std::array::from_fn(|k| c[k].max(d[k]));
        let both = both_ways_design(part, solid, &part_name, &solid_name, lo, hi)?;
        let replies = self.run(&both.design, &[("document.inspect", json!({"timeline": "summary", "bodies": false})),
            ("inspect.measure", json!({"names_only": true}))])?;
        let (bodies, _) = self.measure_all()?;
        let bodies = bodies.as_array()?;
        // (a body that can't be measured is left out of the list)
        if replies[1]["body_count"].as_u64()? != bodies.len() as u64 { return None; }
        read_both_ways(&both, replies[0]["timeline"].as_array()?, bodies, p.volume?)
    }

    /// Target minus tool: the bodies left, measured, and their volume.
    fn difference(&mut self, target: &Value, tool: &Value) -> Option<(Value, f64)> {
        let single_body = |ev: &mut Self, d: &Value| -> Option<String> {
            let e = ev.evaluate(d)?;
            ev.only_body(d, &e)
        };
        let target_name = single_body(self, target)?;
        let tool_name = single_body(self, tool)?;
        let (design, cut_id) = difference_design(target, tool, &target_name, &tool_name)?;
        let replies = self.run(&design, &[("document.inspect", json!({"timeline": "summary", "bodies": false})),
            ("inspect.measure", json!({"names_only": true}))])?;
        let timeline = replies[0]["timeline"].as_array()?;
        let cut = timeline.iter().find(|f| f["id"].as_u64() == Some(cut_id))?;
        // An empty result is meaningful only after the cut actually completed. An error,
        // suppressed cut, missing timeline, or ambiguous body count cannot prove equality.
        if cut["type"] != "CombineFeature" || cut["suppressed"] == true || cut["rolled_back"] == true
            || timeline.iter().any(|f| f.get("error").is_some_and(|e| !e.is_null() && e.as_str() != Some("")))
        {
            return None;
        }
        let (bodies, total) = self.measure_all()?;
        let count = bodies.as_array()?.len();
        let body_count = replies[1]["body_count"].as_u64()?;
        let volume = total["volume_mm3"].as_f64()?;
        if !volume.is_finite() || volume < 0.0 || body_count != count as u64
            || (count == 0 && volume != 0.0) || (count > 0 && volume == 0.0)
            || !cut_note_allows(cut.get("warning"), count == 0)
        {
            return None;
        }
        Some((bodies, volume))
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
            let v = self.command(cmd, &args).ok()?;
            all.extend(sw2sc_core::verify::of_body(v[what].as_array().cloned().unwrap_or_default(), &args["body"]));
        }
        Some(Value::Array(all))
    }
}

impl Evaluator for HostEvaluator {
    fn keep_partial(&self) -> bool { self.keep_partial }

    fn evaluate(&mut self, d: &Value) -> Option<Eval> {
        // (the timeline as a summary, each feature's error where it has one: an assembly's whole
        // timeline is more than the 1 MiB a reply may be)
        // (past the time limit nothing is answered, not from memory either)
        if !self.now().is_finite() { return None; }
        let design = serde_json::to_vec(d).ok()?;
        if let Some(m) = self.memory.find(&design) { return Some(m.eval.clone()); }
        let r = self.run(d, &[("document.inspect", json!({"timeline": "summary", "bodies": false}))])?;
        let (bodies, total) = self.measure_all()?;
        let eval = eval_from(&json!({"bodies": bodies, "total": total, "timeline": r[0]["timeline"],
            "sketches": r[0]["sketches"], "params": r[0]["params"]}));
        self.memory.keep(design, eval.clone());
        // (which body it is, asked while the design is still there: a comparison needs it)
        if eval.names.len() == 1 { self.only_body(d, &eval); }
        Some(eval)
    }

    fn edges(&mut self, d: &Value) -> Option<Value> {
        self.per_body(d, "edges")
    }

    fn faces(&mut self, d: &Value) -> Option<Value> {
        self.per_body(d, "faces")
    }

    fn difference_volume(&mut self, target: &Value, tool: &Value) -> Option<f64> {
        let (bodies, volume) = self.difference(target, tool)?;
        (bodies.as_array()?.len() <= 1).then_some(volume)
    }

    fn difference_pieces(&mut self, target: &Value, tool: &Value) -> Option<Vec<sw2sc_core::left_out::Piece>> {
        sw2sc_core::verify::pieces_from(&self.difference(target, tool)?.0)
    }

    fn shape_matches(&mut self, reference: &Value, candidate: &Value) -> bool {
        self.shape_failure = None;
        self.shape_note = None;
        let reference_eval = self.evaluate(reference);
        let candidate_eval = self.evaluate(candidate);
        if !same(candidate_eval.as_ref(), reference_eval.as_ref())
            || !same_volume(candidate_eval.as_ref(), reference_eval.as_ref())
        {
            self.shape_failure = Some("shape check: metrics differ or evaluation failed");
            return false;
        }
        let Some(volume) = reference_eval.and_then(|e| e.volume).filter(|v| *v > 0.0 && v.is_finite()) else {
            // Open shells have no volume to difference. Retain the strict face check.
            let result = check_shape_by_faces(self, reference, candidate);
            self.shape_failure = result.err();
            if result.is_ok() { self.shape_note = Some("Open shell compared by exact face measurements."); }
            return result.is_ok();
        };
        if same_boundary(self, reference, candidate) {
            self.shape_note = Some("Solid geometry checked face by face and edge by edge.");
            return true;
        }
        if a_plane_apart(self, reference, candidate) {
            self.shape_failure = Some("shape check: a flat face of one solid lies on no face of the other");
            return false;
        }
        let both = self.both_differences(candidate, reference)
            .filter(|(extra, missing)| shape_differences_within(Some(*extra), Some(*missing), volume));
        // (where that doesn't show a match, each direction in a build of its own decides)
        let (extra, missing) = match both {
            Some((extra, missing)) => (Some(extra), Some(missing)),
            None => (self.difference_volume(candidate, reference), self.difference_volume(reference, candidate)),
        };
        // A measured disagreement takes precedence over the face inspection fallback.
        if !shape_differences_within(Some(extra.unwrap_or(0.0)), Some(missing.unwrap_or(0.0)), volume) {
            self.shape_failure = Some("shape check: the two-way volume difference exceeds tolerance");
            return false;
        }
        if extra.is_none() || missing.is_none() {
            let result = check_shape_by_faces(self, reference, candidate);
            self.shape_failure = result.err();
            if result.is_ok() { self.shape_note = Some("Solid geometry checked by exact face measurements."); }
            return result.is_ok();
        }
        self.shape_note = Some("Solid geometry checked by two-way volume differences.");
        true
    }

    fn shape_check_note(&self) -> Option<&'static str> {
        self.shape_note
    }

    fn may_overrun(&self) -> bool {
        false
    }

    fn now(&self) -> f64 {
        if control::cancelled() {
            return f64::INFINITY; // the user cancelled: the search's time is up
        }
        // The host clock is in whole Unix seconds. Only use the evaluation count when the
        // permission was not granted, so fast evaluations do not consume a second each.
        let current = self.clock();
        elapsed_seconds(self.start_seconds, current, self.evals.get(), self.last_seconds.get())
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
    let (taken, skipped) = add_joints(sw, &mut d, ev, &mut open);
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
    fn import_file(_entry: String, file: source::FileInfo, options: String) -> Result<String, PluginError> {
        let options = serde_json::from_str::<Value>(&options).unwrap_or_default();
        let close = options["close_rounds"] == true;
        sw2sc_core::verify::CLOSE_ROUNDS.store(close, std::sync::atomic::Ordering::Relaxed);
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
        let mut ev = HostEvaluator { keep_partial: options["keep_tree"] == true, memory: Memory::default(), start_seconds: clock::now(), evals: std::cell::Cell::new(0), shape_failure: None, shape_note: None, last_error: Default::default(), last_seconds: Default::default() };
        let (d, mut report) = if sw.streams.contains_key("swXmlContents/COMPINSTANCETREE") {
            open_assembly(&sw, &name, &mut ev)?
        } else if options["plain_solid"] == true {
            control::progress(0.15, "Reading the saved solid");
            let (d, mut report) = convert_solid(&sw, &name, &file.name, &mut ev).map_err(PluginError::Unsupported)?;
            report.summary = format!("{name}: a plain solid, derived from the solid saved in the file (no feature tree)");
            report.item("info", "Imported as a plain solid", &name, "Derived from the solid SolidWorks saved in the file, not built from its features.", "plain_solid");
            (d, report)
        } else {
            control::progress(0.15, "Reading the feature tree");
            let (d, mut report) = convert_part(&sw, &name, &file.name, &mut ev).map_err(PluginError::Unsupported)?;
            control::progress(0.9, "Checking the shape against the saved solid");
            report_shape_check(&sw, &name, &file.name, &d, &mut report, &mut ev);
            (d, report)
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

#[cfg(test)]
mod comparison_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn clock_uses_seconds_and_ignores_fast_evaluation_counts() {
        assert_eq!(elapsed_seconds(1_000, 1_001, 900, 0), 1.0);
        assert_eq!(elapsed_seconds(1_000, 1_299, 1, 0), 299.0);
        assert!(elapsed_seconds(1_000, 1_300, 1, 0).is_infinite());
        assert_eq!(elapsed_seconds(0, 0, 12, 0), 12.0);
        assert!(elapsed_seconds(0, 0, 300, 0).is_infinite());
        assert!(elapsed_seconds(1_000, 0, 0, 0).is_infinite());
        assert!(elapsed_seconds(1_000, 999, 0, 0).is_infinite());
        // a design that takes as long as the latest one would end past the limit
        assert_eq!(elapsed_seconds(1_000, 1_270, 1, 29), 270.0);
        assert!(elapsed_seconds(1_000, 1_270, 1, 30).is_infinite());
    }

    #[test]
    fn only_the_very_same_design_is_answered_from_memory() {
        let text = |d: &Value| serde_json::to_vec(d).unwrap();
        let (a, moved) = (text(&block("Body", 0.0)), text(&block("Body", 1e-9)));
        let eval = |volume: f64| Eval { volume: Some(volume), ..Default::default() };
        let mut m = Memory::default();
        assert!(!m.is_staged(&a) && m.find(&a).is_none());
        m.set_staged(a.clone());
        assert!(m.is_staged(&a) && !m.is_staged(&moved));
        m.keep(a.clone(), eval(1000.0));
        assert_eq!(m.find(&a).unwrap().eval, eval(1000.0));
        assert!(m.find(&moved).is_none());
        // which body it has is known only once that was checked
        assert!(m.find(&a).unwrap().only_body.is_none());
        m.set_only_body(&moved, "Other");
        assert!(m.find(&a).unwrap().only_body.is_none());
        m.set_only_body(&a, "Body");
        assert_eq!(m.find(&a).unwrap().only_body.as_deref(), Some("Body"));
        // the oldest goes first, and a design too large to keep is staged again each time
        for k in 0..Memory::DESIGNS { m.keep(vec![k as u8], eval(k as f64)); }
        assert!(m.find(&a).is_none() && m.measured.len() == Memory::DESIGNS);
        m.set_staged(vec![0; Memory::BYTES + 1]);
        assert!(m.staged.is_none());
    }

    fn block(name: &str, x: f64) -> Value {
        json!({"format": "solidcraft/55", "name": "Part", "units": "mm", "params": [],
            "features": [{"id": 1, "name": name, "type": "box", "suppressed": false,
                "corner": [x, 0, 0], "length": "10", "width": "10", "height": "10",
                "operation": "new_body", "body_names": [name]}], "next_id": 2})
    }

    fn imported(step: &str) -> Value {
        json!({"format": "solidcraft/55", "name": "Reference", "units": "mm", "params": [],
            "components": [{"id": 7, "parent": 0, "name": "Reference"}],
            "occurrences": [{"id": 8, "component": 7, "parent": 0, "name": "Reference:1", "grounded": true,
                "transform": [[1,0,0,0],[0,1,0,0],[0,0,1,0],[0,0,0,1]]}],
            "features": [{"id": 9, "name": "Reference", "type": "import", "component": 7,
                "suppressed": false, "file": "reference.step", "step": step}], "next_id": 10})
    }

    #[test]
    fn comparison_preserves_existing_references_in_both_directions() {
        let mut candidate = block("Candidate", 0.0);
        candidate["features"].as_array_mut().unwrap().push(json!({"id": 2, "name": "Move", "type": "move", "body": "Candidate"}));
        candidate["next_id"] = json!(3);
        let reference = imported("STEP data");
        for (target, tool, target_name, tool_name) in [
            (&candidate, &reference, "Candidate", "Reference"),
            (&reference, &candidate, "Reference", "Candidate"),
        ] {
            let (combined, id) = difference_design(target, tool, target_name, tool_name).unwrap();
            let fs = combined["features"].as_array().unwrap();
            assert_eq!(&fs[..2], candidate["features"].as_array().unwrap());
            assert_eq!(fs[2]["type"], "import");
            assert_eq!(fs[2]["id"], 4);
            assert!(fs[2].get("component").is_none());
            assert_eq!(fs[3]["id"], id);
            assert_eq!(fs[2]["requested_body_names"], json!(["__comparison_body"]));
            let expected_target = if target_name == "Reference" { "__comparison_body" } else { target_name };
            let expected_tool = if tool_name == "Reference" { "__comparison_body" } else { tool_name };
            assert_eq!(fs[3]["target"], expected_target);
            assert_eq!(fs[3]["tools"], json!([expected_tool]));
            assert_eq!(combined["next_id"], id + 1);
        }
    }

    #[test]
    fn comparison_rejects_ambiguous_placements_and_names() {
        let candidate = block("Candidate", 0.0);
        let mut reference = imported("STEP data");
        assert!(difference_design(&candidate, &reference, "Same", "Same").is_some());
        assert!(difference_design(&candidate, &reference, "", "Reference").is_none());
        reference["occurrences"][0]["transform"][0][3] = json!(1);
        assert!(difference_design(&candidate, &reference, "Candidate", "Reference").is_none());
        reference = imported("STEP data");
        reference["occurrences"].as_array_mut().unwrap().push(json!({"id": 10, "component": 7}));
        assert!(difference_design(&candidate, &reference, "Candidate", "Reference").is_none());
        assert!(difference_design(&candidate, &imported(""), "Candidate", "Reference").is_none());
    }

    #[test]
    fn comparison_remaps_import_to_the_candidate_component() {
        let mut candidate = imported("candidate data");
        candidate["features"] = block("Candidate", 0.0)["features"].clone();
        candidate["features"][0]["component"] = json!(7);
        let mut reference = imported("reference data");
        reference["components"][0]["id"] = json!(20);
        reference["occurrences"][0]["component"] = json!(20);
        reference["features"][0]["component"] = json!(20);
        // Make the candidate a non-import timeline.
        for (target, tool) in [(&candidate, &reference), (&reference, &candidate)] {
            let (combined, _) = difference_design(target, tool, "Target", "Tool").unwrap();
            let fs = combined["features"].as_array().unwrap();
            assert_eq!(fs[0], candidate["features"][0]);
            assert_eq!(fs[1]["component"], 7);
            assert_eq!(fs[2]["component"], 7);
            assert!(fs[1]["id"].as_u64().unwrap() > 10);
        }
    }

    #[test]
    fn both_differences_are_read_only_where_every_step_did_its_part() {
        let part = block("Candidate", 0.0);
        let b = both_ways_design(&part, &imported("STEP data"), "Candidate", "Reference", [0.0; 3], [10.0; 3]).unwrap();
        let fs = b.design["features"].as_array().unwrap();
        assert_eq!(fs[0], part["features"][0]);
        assert_eq!(fs.iter().map(|f| f["type"].as_str().unwrap()).collect::<Vec<_>>(), ["box", "import", "box", "combine", "combine", "combine"]);
        let cut = |k: usize| (fs[k]["target"].as_str().unwrap(), fs[k]["tools"][0].as_str().unwrap(), fs[k]["keep_tools"] == true);
        assert_eq!([cut(3), cut(4), cut(5)], [("__comparison_box", "Candidate", true), ("__comparison_box", "__comparison_body", true),
            ("Candidate", "__comparison_body", false)]);
        let ids: HashSet<u64> = fs.iter().map(|f| f["id"].as_u64().unwrap()).collect();
        assert!(ids.len() == 6 && ids.iter().all(|i| *i < b.design["next_id"].as_u64().unwrap()));
        assert_eq!(b.box_volume, 14.0f64.powi(3));

        let cavity = "the cut leaves a closed cavity inside `__comparison_box` that opens on no face, taking 1000 mm³";
        let nothing = "the cut removes no material; check that the tool bodies overlap `__comparison_box`";
        let gone = "the cut removes all of `Candidate`";
        let read = |notes: [&str; 3], left: f64, extra: Option<f64>, change: &dyn Fn(&mut Vec<Value>)| {
            let mut t: Vec<Value> = b.cuts.iter().zip(notes).map(|(id, n)| json!({"id": id, "type": "CombineFeature", "warning": n, "error": null})).collect();
            change(&mut t);
            let mut bodies = vec![json!({"name": "__comparison_box", "volume_mm3": left})];
            bodies.extend(extra.map(|v| json!({"name": "Candidate", "volume_mm3": v})));
            read_both_ways(&b, &t, &bodies, 1000.0)
        };
        let same = |_: &mut Vec<Value>| {};
        assert_eq!(read([cavity, nothing, gone], 1744.0, None, &same), Some((0.0, 0.0)));
        assert_eq!(read([cavity, nothing, ""], 1744.0, Some(3.0), &same), Some((3.0, 0.0)));
        assert_eq!(read([cavity, "", gone], 1740.0, None, &same), Some((0.0, 4.0)));
        // the part never went out of the box: far too much is left
        assert_eq!(read([cavity, nothing, gone], 2744.0, None, &same), Some((0.0, -1000.0)));
        // another note, a note that doesn't go with what is left, an error, a step that didn't run
        assert!(read(["the tool does not overlap the body", nothing, gone], 1744.0, None, &same).is_none());
        assert!(read([cavity, cavity, gone], 1744.0, None, &same).is_none());
        assert!(read([cavity, nothing, gone], 1744.0, Some(3.0), &same).is_none());
        assert!(read([cavity, nothing, gone], 1744.0, None, &|t| t[1]["error"] = json!("the kernel failed")).is_none());
        assert!(read([cavity, nothing, gone], 1744.0, None, &|t| t[0]["suppressed"] = json!(true)).is_none());
        assert!(read([cavity, nothing, gone], 1744.0, None, &|t| { t.pop(); }).is_none());
        // a part that has the box's name in it, or is an import itself, is left to the separate builds
        assert!(both_ways_design(&block("__comparison_box", 0.0), &imported("STEP data"), "__comparison_box", "Reference", [0.0; 3], [10.0; 3]).is_none());
    }

    #[test]
    fn a_cut_that_leaves_nothing_may_say_so() {
        let allows = |note: &str, nothing_left| cut_note_allows(Some(&json!(note)), nothing_left);
        assert!(cut_note_allows(None, false) && cut_note_allows(Some(&Value::Null), false) && allows("", false));
        assert!(allows("the cut removes all of `Body1`", true));
        // but not where a body is left, with a second note, or for anything else
        assert!(!allows("the cut removes all of `Body1`", false));
        assert!(!allows("the cut removes all of `Body1`; `Body2` does not overlap `Body1`", true));
        assert!(!allows("the cut removes all of `Body1`; the cut removes all of `Body2`", true));
        assert!(!allows("the tool does not overlap the body", true));
        assert!(!cut_note_allows(Some(&json!(1)), true));
    }

    #[test]
    #[ignore = "requires SOLIDCRAFT_CLI pointing to the verified release executable"]
    fn comparison_stages_real_boolean_in_both_directions() {
        use std::{fs, process::Command, time::{SystemTime, UNIX_EPOCH}};
        use sw2sc_core::cli::CliEvaluator;
        let cli = std::env::var_os("SOLIDCRAFT_CLI").expect("set SOLIDCRAFT_CLI");
        let root = std::env::temp_dir().join(format!("sw2sc-shape-test-{}-{}", std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();
        let design_path = root.join("source.solidcraft");
        let step_path = root.join("reference.step");
        let export = |d: &Value| {
            fs::write(&design_path, serde_json::to_vec(d).unwrap()).unwrap();
            let out = Command::new(&cli).arg("run").arg("--in").arg(&design_path)
                .arg("--out").arg(&step_path).arg("--quiet").output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            imported(&fs::read_to_string(&step_path).unwrap())
        };
        let mut ev = CliEvaluator::find().expect("verified CLI");
        let difference = |ev: &mut CliEvaluator, a: &Value, b: &Value| -> f64 {
            let a_eval = ev.evaluate(a).expect("target evaluates");
            let b_eval = ev.evaluate(b).expect("tool evaluates");
            assert!(a_eval.errors.is_empty() && b_eval.errors.is_empty());
            assert_eq!(a_eval.names.len(), 1);
            assert_eq!(b_eval.names.len(), 1);
            let (design, _) = difference_design(a, b, &a_eval.names[0], &b_eval.names[0]).unwrap();
            let e = ev.evaluate(&design).expect("difference evaluates");
            assert!(e.errors.is_empty(), "{:?}", e.errors);
            e.volume.expect("difference volume")
        };
        // the same from one build
        let solidcraft = std::ffi::OsString::from(&cli);
        let both = |ev: &mut CliEvaluator, part: &Value, solid: &Value| -> Option<(f64, f64)> {
            let (p, s) = (ev.evaluate(part).unwrap(), ev.evaluate(solid).unwrap());
            let (lo, hi) = ([-20.0; 3], [40.0; 3]);
            let b = both_ways_design(part, solid, &p.names[0], &s.names[0], lo, hi).unwrap();
            fs::write(&design_path, serde_json::to_vec(&b.design).unwrap()).unwrap();
            let out = Command::new(&solidcraft).arg("eval").arg(&design_path).output().unwrap();
            let r: Value = serde_json::from_slice(&out.stdout).unwrap();
            read_both_ways(&b, r["timeline"].as_array().unwrap(), r["bodies"].as_array().unwrap(), p.volume.unwrap())
        };
        let near = |a: Option<(f64, f64)>, b: (f64, f64)| {
            let a = a.expect("both differences");
            assert!((a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5, "{a:?} {b:?}")
        };
        let candidate = block("Candidate", 0.0);
        let reference = export(&block("Block", 0.0));
        near(both(&mut ev, &candidate, &reference), (0.0, 0.0));
        near(both(&mut ev, &block("Block", 0.0), &reference), (0.0, 0.0));
        near(both(&mut ev, &block("Candidate", 2.0), &reference), (200.0, 200.0));
        assert!(difference(&mut ev, &candidate, &reference).abs() < 1e-6);
        assert!(difference(&mut ev, &reference, &candidate).abs() < 1e-6);
        let same_name = block("Block", 0.0);
        assert!(difference(&mut ev, &same_name, &reference).abs() < 1e-6);
        assert!(difference(&mut ev, &reference, &same_name).abs() < 1e-6);
        let shifted = block("Candidate", 2.0);
        assert!((difference(&mut ev, &shifted, &reference) - 200.0).abs() < 1e-6);
        assert!((difference(&mut ev, &reference, &shifted) - 200.0).abs() < 1e-6);
        let mut with_cut = block("Block", 0.0);
        with_cut["features"].as_array_mut().unwrap().extend([
            json!({"id": 2, "name": "Cutter", "type": "box", "suppressed": false, "corner": [2,2,2],
                "length": "2", "width": "2", "height": "2", "operation": "new_body", "body_names": ["Cutter"]}),
            json!({"id": 3, "name": "Cut", "type": "combine", "suppressed": false, "target": "Block",
                "tools": ["Cutter"], "operation": "cut", "keep_tools": false}),
        ]);
        with_cut["next_id"] = json!(4);
        let cut_reference = export(&with_cut);
        near(both(&mut ev, &candidate, &cut_reference), (8.0, 0.0));
        // a part with a closed cavity splits the box: two builds decide
        assert!(both(&mut ev, &with_cut, &reference).is_none());
        assert!((difference(&mut ev, &candidate, &cut_reference) - 8.0).abs() < 1e-6);
        assert!(difference(&mut ev, &cut_reference, &candidate).abs() < 1e-6);
        fs::remove_file(&design_path).unwrap();
        fs::remove_file(&step_path).unwrap();
        fs::remove_dir(&root).unwrap();
    }
}
