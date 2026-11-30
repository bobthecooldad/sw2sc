//! Diagnostic: reproduce the final "placed in its component" check for one part and print
//! both evaluations. diag_place PART.SLDPRT

use serde_json::json;
use sw2sc_core::cli::CliEvaluator;
use sw2sc_core::features::read;
use sw2sc_core::search::rebuild;
use sw2sc_core::step::part_to_step;
use sw2sc_core::swfile::SwFile;
use sw2sc_core::verify::{same, Evaluator};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = std::path::Path::new(&a[1]);
    let name = path.file_stem().unwrap().to_string_lossy().to_string();
    let sw = SwFile::open(path).unwrap();
    let (step, _w, _l) = part_to_step(&sw, &name);
    let step = step.expect("step");
    let design = json!({
        "format": "solidcraft/28", "name": name, "units": "mm", "params": [],
        "components": [{"id": 1, "name": name, "parent": 0}],
        "occurrences": [{"id": 2, "component": 1, "parent": 0, "name": format!("{name}:1"),
                         "transform": [[1.0,0,0,0],[0,1.0,0,0],[0,0,1.0,0],[0,0,0,1.0]], "grounded": true}],
        "features": [{"id": 3, "name": name, "suppressed": false, "component": 1, "type": "import", "file": "part.step", "step": step}],
        "next_id": 4,
    });
    let mut ev = CliEvaluator::find().expect("solidcraft-cli");
    let mut feats = read(&sw).unwrap_or_default();
    let (built, outcome) = rebuild(&mut feats, &design, &name, &mut ev);
    println!("rebuild matched: {} tries={} timed_out={}", built.is_some(), outcome.tries, outcome.timed_out);
    let Some(built) = built else { return };
    let base_id = design["next_id"].as_i64().unwrap_or(4);
    let feats_out = sw2sc_core::convert::renumbered_features(&built, base_id);
    let mut final_design = design.clone();
    final_design["format"] = built["format"].clone();
    final_design["next_id"] = json!(base_id + feats_out.len() as i64);
    let mut params = design["params"].as_array().cloned().unwrap_or_default();
    params.extend(built["params"].as_array().cloned().unwrap_or_default());
    final_design["params"] = json!(params);
    final_design["features"] = json!(feats_out);
    let ea = ev.evaluate(&design);
    let eb = ev.evaluate(&final_design);
    println!("import eval:   {}", json!({"volume": ea.as_ref().and_then(|e| e.volume), "area": ea.as_ref().and_then(|e| e.area),
                                         "lo": ea.as_ref().and_then(|e| e.lo), "hi": ea.as_ref().and_then(|e| e.hi),
                                         "errors": ea.as_ref().map(|e| e.errors.clone())}));
    println!("rebuilt eval:  {}", json!({"volume": eb.as_ref().and_then(|e| e.volume), "area": eb.as_ref().and_then(|e| e.area),
                                         "lo": eb.as_ref().and_then(|e| e.lo), "hi": eb.as_ref().and_then(|e| e.hi),
                                         "errors": eb.as_ref().map(|e| e.errors.clone())}));
    println!("same: {}", same(eb.as_ref(), ea.as_ref()));
    println!("rebuilt features: {}", json!(final_design["features"].clone()));
}
