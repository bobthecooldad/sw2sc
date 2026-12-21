//! Colours for a part rebuilt from its feature tree (F-014). Python `sw2sc/colours.py`.
//!
//! The imported solid carries the part's colours in its STEP styles; a rebuilt tree makes new
//! bodies and faces, so its colours are written as the design's own appearances: the body's colour
//! by the rebuilt body's name, and each coloured face by a point inside the saved face, which
//! SolidCraft finds its face again by. Only for a part of one body rebuilt as one body: with more,
//! which saved body is which rebuilt one isn't known here.

use serde_json::{json, Value};

use crate::parasolid;
use crate::step::parasolid_sources;
use crate::swfile::SwFile;
use crate::xtgeom::{colour, Converter, V};

/// A SolidCraft look for an RGB colour in fractions: unnamed, as a file's colour is.
pub fn look(rgb: V) -> Value {
    let c = rgb.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8);
    json!({"name": format!("Custom({},{},{})", c[0], c[1], c[2]), "color": c, "opacity": 1.0})
}

/// The design's `appearances` for the rebuilt body, and a line on what was carried.
pub fn appearances(sw: &SwFile, body_names: &[String]) -> (Option<Value>, String) {
    if body_names.len() != 1 {
        return (None, format!("colours not carried: the rebuild has {} bodies", body_names.len()));
    }
    let sources = parasolid_sources(sw);
    if sources.len() != 1 {
        return (None, format!("colours not carried: {} saved bodies", sources.len()));
    }
    let part = match parasolid::read(&sources[0].1) {
        Ok(p) => p,
        Err(e) => return (None, format!("colours not carried: geometry unreadable ({})", e.0)),
    };
    let solids: Vec<_> = part.of_type("BODY").into_iter().filter(|b| b.i("body_type") == 1).collect(); // 1: solid
    if solids.len() != 1 {
        return (None, format!("colours not carried: {} saved solid bodies", solids.len()));
    }
    let name = &body_names[0];
    let body_rgb = colour(&part, solids[0]);
    let mut conv = Converter::new(&part);
    let (mut faces, mut missed) = (Vec::new(), 0usize);
    for fnode in part.of_type("FACE") {
        let Some(rgb) = colour(&part, fnode) else { continue };
        if Some(rgb) == body_rgb {
            continue;
        }
        match conv.face_point(fnode.index, 0.0005) {
            Some(q) => faces.push(json!({"body": name, "point": q.map(|c| (c * 1000.0 * 1e6).round() / 1e6), "look": look(rgb)})),
            None => missed += 1,
        }
    }
    let mut out = serde_json::Map::new();
    if let Some(rgb) = body_rgb {
        let mut bodies = serde_json::Map::new();
        bodies.insert(name.clone(), look(rgb));
        out.insert("bodies".into(), Value::Object(bodies));
    }
    let n_faces = faces.len();
    if !faces.is_empty() {
        out.insert("faces".into(), Value::Array(faces));
    }
    if out.is_empty() {
        let why = if missed == 0 { "no colours to carry".to_string() } else { format!("colours not carried: {missed} faces placed nowhere") };
        return (None, why);
    }
    let mut said = Vec::new();
    if body_rgb.is_some() {
        said.push("the body's colour".to_string());
    }
    if n_faces > 0 {
        said.push(format!("{n_faces} face colours"));
    }
    let left = if missed > 0 { format!(" ({missed} faces left out)") } else { String::new() };
    (Some(Value::Object(out)), format!("carried {}{left}", said.join(" and ")))
}
