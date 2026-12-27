//! A part's properties and material, as SolidWorks keeps them in its package's XML parts:
//! `docProps/custom.xml` (the custom properties, ECMA-376 custom properties with SolidWorks'
//! evaluated values), `docProps/Config-0-Properties.xml` (the first configuration's own, the
//! same layout), `docProps/core.xml` (author and dates, ECMA-376 core properties) and
//! `swXmlContents/MATERIALTREE` (the material: its name, density and colour, UTF-16 XML).
//!
//! They are written to the part's component in the design: the properties SolidCraft has a
//! field for (part number, description, revision, finish) by the names SolidWorks templates
//! commonly use, every property as a free property, and the material as a material of the
//! design with its density and colour, assigned to the bodies, so mass and bills of materials
//! come out right.

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::features::read::unescape;
use crate::swfile::SwFile;

/// What SolidWorks calls a property (template names in English and German) -> SolidCraft's field.
fn field_of(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase();
    Some(match n.as_str() {
        "artikelnummer" | "teilenummer" | "part number" | "partnumber" | "partno" | "part no" | "zeichnungsnummer" | "zeichnungsnr" | "sachnummer" | "number" => "part_number",
        "benennung" | "benennung_dt" | "bezeichnung" | "description" | "beschreibung" | "titel" | "title" => "description",
        "revision" | "rev" | "index" | "änderungsindex" | "aenderungsindex" => "revision",
        "oberflächenbehandlung" | "oberflaechenbehandlung" | "finish" | "surface treatment" | "beschichtung" => "finish",
        _ => return None,
    })
}

/// A value SolidWorks shows where none was set (`Material <nicht festgelegt>`, `<not specified>`).
fn placeholder(v: &str) -> bool {
    let l = v.to_lowercase();
    v.trim().is_empty() || l.contains("<nicht festgelegt>") || l.contains("<not specified>") || l.contains("&lt;nicht festgelegt&gt;")
}

/// The properties of one ECMA-376 custom properties part: name -> value as SolidWorks shows it.
fn custom_props(text: &str) -> IndexMap<String, String> {
    let re = Regex::new(r#"(?s)<property name="([^"]+)"[^>]*>\s*<vt:\w+>([^<]*)</vt:\w+>"#).unwrap();
    let mut out = IndexMap::new();
    for c in re.captures_iter(text) {
        let (name, value) = (unescape(&c[1]), unescape(&c[2]));
        if name.trim().is_empty() || placeholder(&value) {
            continue;
        }
        out.insert(name.trim().to_string(), value.trim().to_string());
    }
    out
}

/// A stream's text: UTF-16 where it starts with its byte order mark, else UTF-8.
fn text_of(sw: &SwFile, name: &str) -> Option<String> {
    let b = sw.get(&[name])?;
    if b.len() >= 2 && b[0] == 0xff && b[1] == 0xfe {
        let units: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&units));
    }
    sw.xml(name)
}

/// The part's material: (name, density g/cm³, colour [r, g, b]).
fn material(sw: &SwFile) -> Option<(String, f64, Option<[u8; 3]>)> {
    let t = text_of(sw, "swXmlContents/MATERIALTREE")?;
    let m = Regex::new(r#"(?s)<material name="([^"]+)"[^>]*>(.*?)</material>"#).unwrap().captures(&t)?;
    let full = unescape(&m[1]);
    let name = full.rsplit('|').next().unwrap_or(&full).trim().to_string();
    let body = &m[2];
    let dens = Regex::new(r#"<DENS [^>]*value="([0-9.eE+-]+)""#).unwrap().captures(body)?[1].parse::<f64>().ok()?;
    let rgb = Regex::new(r#"<swatchcolor RGB="([0-9a-fA-F]{6})""#).unwrap().captures(body).and_then(|c| {
        let h = &c[1];
        Some([u8::from_str_radix(&h[0..2], 16).ok()?, u8::from_str_radix(&h[2..4], 16).ok()?, u8::from_str_radix(&h[4..6], 16).ok()?])
    });
    // kg/m³ -> g/cm³
    (dens > 0.0 && !name.is_empty()).then_some((name, dens / 1000.0, rgb))
}

/// Author and dates from the core properties.
fn core(sw: &SwFile) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(t) = sw.xml("docProps/core.xml") else { return out };
    // (SolidWorks writes lastModifiedBy under either prefix)
    for (tag, key) in [("dc:creator", "author"), ("(?:cp|dc):lastModifiedBy", "last_modified_by"), ("dcterms:created", "created"), ("dcterms:modified", "modified")] {
        if let Some(c) = Regex::new(&format!(r"<{tag}[^>]*>([^<]*)</{tag}>")).unwrap().captures(&t) {
            let v = unescape(&c[1]);
            if !v.trim().is_empty() {
                out.insert(key.into(), json!(v.trim()));
            }
        }
    }
    out
}

/// Writes the part's properties and material into `design` (its component 1), the material
/// assigned to `bodies`. Returns what was written, for the import report.
pub fn apply(sw: &SwFile, design: &mut Value, bodies: &[String], metadata_key: &str) -> Vec<String> {
    let mut done = Vec::new();
    let mut props = sw.xml("docProps/custom.xml").map(|t| custom_props(&t)).unwrap_or_default();
    // the first configuration's own properties stand over the part's
    // (or those of the one configuration the part was cut down to)
    let own: Vec<&String> = sw.streams.keys().filter(|n| n.starts_with("docProps/Config-") && n.ends_with("-Properties.xml")).collect();
    let own = if own.len() == 1 { own[0].as_str() } else { "docProps/Config-0-Properties.xml" };
    if let Some(t) = sw.xml(own) {
        props.extend(custom_props(&t));
    }
    // part number, description, revision, finish: the first property naming each
    let mut fields: Map<String, Value> = Map::new();
    for (k, v) in &props {
        if let Some(field) = field_of(k) {
            fields.entry(field.to_string()).or_insert_with(|| json!(v));
        }
    }
    // the design's own too: a design placed in an assembly brings those along, not its part's
    if !fields.is_empty() {
        if design.get("metadata").is_none_or(|m| !m.is_object()) {
            design["metadata"] = json!({});
        }
        if let Some(meta) = design["metadata"].as_object_mut() {
            for (f, v) in &fields {
                meta.entry(f.clone()).or_insert_with(|| v.clone());
            }
        }
    }
    let Some(comp) = design["components"].as_array_mut().and_then(|a| a.iter_mut().find(|c| c["id"] == 1)) else { return done };
    if !props.is_empty() {
        if comp.get("metadata").is_none_or(|m| !m.is_object()) {
            comp["metadata"] = json!({});
        }
        if let Some(meta) = comp["metadata"].as_object_mut() {
            for (f, v) in &fields {
                meta.entry(f.clone()).or_insert_with(|| v.clone());
            }
        }
        let free: Map<String, Value> = props.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        comp["properties"] = Value::Object(free);
        done.push(format!("{} properties", props.len()));
    }
    let c = core(sw);
    if !c.is_empty() {
        if let Some(m) = comp["metadata"][metadata_key].as_object_mut() {
            m.insert("document".into(), Value::Object(c));
        }
    }
    if let Some((name, dens, rgb)) = material(sw) {
        let mut look = json!({"name": name, "opacity": 1.0});
        if let Some(c) = rgb {
            look["color"] = json!(c);
        }
        design["user_materials"] = json!([{"name": name, "density": dens, "appearance": look}]);
        let assigned: Map<String, Value> = bodies.iter().map(|b| (b.clone(), json!(name))).collect();
        if !assigned.is_empty() {
            design["materials"] = Value::Object(assigned);
        }
        done.push(format!("material {name} ({dens} g/cm³)"));
    }
    done
}
