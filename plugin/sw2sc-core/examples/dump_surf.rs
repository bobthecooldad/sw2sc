//! Emits the design for a part up to a named feature with a deletebody pick, to compare with Python.
use std::collections::HashMap;
use serde_json::{json, Value};
use sw2sc_core::design::{design, Choices, Picks};
use sw2sc_core::features::read;
use sw2sc_core::swfile::SwFile;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = &args[1];
    let upto = &args[2];
    let sw = SwFile::open(std::path::Path::new(path)).unwrap();
    let mut fs = read(&sw).unwrap();
    let mut picks = Picks::new();
    picks.v.insert("deletebody:Body-Delete1".to_string(), json!(["Boss-Extrude1 (1)", "Boss-Extrude1 (1)'"]));
    let d = design("cylinder", &mut fs, &Choices::new(), &HashMap::new(), true, &picks, Some(upto));
    println!("{}", serde_json::to_string(&d["features"]).unwrap());
    let _ = Value::Null;
}
