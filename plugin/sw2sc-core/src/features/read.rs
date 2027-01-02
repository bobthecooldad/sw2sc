//! The tree: every feature record in order, read (port of `read` and its helpers in
//! `sw2sc/features.py`).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::bytes::Regex as BRegex;
use regex::Regex;
use serde_json::{json, Value};

use super::planes::{self, data_start, plane_frames, plane_from_ref, plane_inside, plane_refs, sketch_plane, Got};
use super::sketch::{class_tags, dimension_handles, param_value, parameter_records, read_sketch, shown_unit, Tags};
use super::*;
use crate::archive::{self, Record};
use crate::swfile::SwFile;

// --- KeyWords ---------------------------------------------------------------------------------

/// Python's `html.unescape` for what KeyWords holds: the XML entities and numeric references.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let semi = tail.find(';').filter(|&j| j <= 12);
        let ent = semi.map(|j| &tail[1..j]);
        let rep = ent.and_then(|e| match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            "deg" => Some('°'),
            _ if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            _ if e.starts_with('#') => e[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        });
        match (rep, semi) {
            (Some(c), Some(j)) => {
                out.push(c);
                rest = &tail[j + 1..];
            }
            _ => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Python's `html.escape(s)` (quote=True).
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The inside of KeyWords' `<Feature ... Name="nm" ...>...</Feature>` (lazy, as the Python's
/// `<Feature [^>]*Name="%s"[^>]*>(.*?)</Feature>`).
pub fn kw_feature(kw: &str, nm: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?s)<Feature [^>]*Name="{}"[^>]*>(.*?)</Feature>"#, regex::escape(&escape(nm)))).ok()?;
    re.captures(kw).map(|c| c[1].to_string())
}

/// As `kw_feature`, but None for an element closed at once (`<Feature ... Name="nm" .../>`),
/// where `kw_feature` reads on into the next element's dimensions.
pub fn kw_feature_own(kw: &str, nm: &str) -> Option<String> {
    let open = Regex::new(&format!(r#"<Feature [^>]*Name="{}"[^>]*?(/?)>"#, regex::escape(&escape(nm)))).ok()?;
    if open.captures(kw).is_none_or(|c| &c[1] == "/") {
        return None;
    }
    kw_feature(kw, nm)
}

/// The inside of the first `<tag ... Name="nm" ...>...</tag>`, any tag (the Python's
/// `<(\w+) [^>]*Name="%s"[^>]*>(.*?)</\1>`, written without a back-reference).
pub fn kw_element(kw: &str, nm: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"<(\w+) [^>]*Name="{}"[^>]*>"#, regex::escape(&escape(nm)))).ok()?;
    let mut from = 0;
    while let Some(c) = re.captures_at(kw, from) {
        let m = c.get(0).unwrap();
        let close = format!("</{}>", &c[1]);
        if let Some(j) = kw[m.end()..].find(&close) {
            return Some(kw[m.end()..m.end() + j].to_string());
        }
        // no closing tag: Python's regex tries the next place
        from = m.start() + kw[m.start()..].chars().next().map_or(1, |ch| ch.len_utf8());
    }
    None
}

/// Where the sketch record `named[n]` ends. A bitmap is embedded in its sketch's records and
/// doesn't end them.
fn sketch_end(named: &[Named], n: usize, len: usize) -> usize {
    named.iter().skip(n + 1).find(|(_, x, _)| x.cls != "moSketchBitmap_c").map_or(len, |(_, x, _)| x.offset)
}

/// KeyWords' `<Dimension Name="Dn">value</Dimension>` inside `inner`, in order.
pub fn kw_dims(inner: &str) -> Vec<(String, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r#"<Dimension Name="(D\d+)">([^<]*)</Dimension>"#).unwrap());
    re.captures_iter(inner).map(|c| (c[1].to_string(), c[2].to_string())).collect()
}

/// KeyWords' dimensions inside `inner` with any name (`Thickness` too), in order.
pub fn kw_dims_any(inner: &str) -> Vec<(String, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r#"<Dimension Name="([^"]+)">([^<]*)</Dimension>"#).unwrap());
    re.captures_iter(inner).map(|c| (c[1].to_string(), c[2].to_string())).collect()
}

/// Every `<Dimension Name="...">value</Dimension>` inside `inner`, whatever its name (sheet metal
/// settings name their thickness in the document's language); the same as `kw_dims_any`.
pub fn kw_all_dims(inner: &str) -> Vec<(String, String)> {
    kw_dims_any(inner)
}

fn kw_pattern_dims(inner: &str) -> Vec<(String, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r#"<Dimension Name="(D\d+|FIX_\d+)">([^<]*)</Dimension>"#).unwrap());
    re.captures_iter(inner).map(|c| (c[1].to_string(), c[2].to_string())).collect()
}

fn fixed_pattern_dims(dims: &[(String, String)]) -> Option<(String, String)> {
    if dims.len() != 2 {
        return None;
    }
    let mut fixed = dims.iter().map(|(name, value)| {
        let number = name.strip_prefix("FIX_")?.parse::<u32>().ok()?;
        let value_number = value.parse::<f64>().ok()?;
        Some((number, value, value_number))
    }).collect::<Option<Vec<_>>>()?;
    fixed.sort_by_key(|x| x.0);
    if fixed[1].0 != fixed[0].0 + 1 || fixed[0].2 <= 0.0 || fixed[1].2 < 1.0 || fixed[1].2.fract() != 0.0 {
        return None;
    }
    Some((fixed[1].1.clone(), fixed[0].1.clone()))
}

/// The first number in `s` (`\d+(?:\.\d+)?`, or with a sign when `signed`).
pub fn first_number(s: &str, signed: bool) -> Option<f64> {
    static U: OnceLock<Regex> = OnceLock::new();
    static S: OnceLock<Regex> = OnceLock::new();
    let re = if signed {
        S.get_or_init(|| Regex::new(r"-?\d+(?:\.\d+)?").unwrap())
    } else {
        U.get_or_init(|| Regex::new(r"\d+(?:\.\d+)?").unwrap())
    };
    re.find(s).and_then(|m| m.as_str().parse::<f64>().ok())
}

/// The length units KeyWords can show a document's sizes in, as mm: mm, inch, cm, m, foot.
const UNITS: [f64; 5] = [1.0, 25.4, 10.0, 1000.0, 304.8];

/// A number as KeyWords shows it (`-?\d+(?:\.\d+)?`, unescaped): its value and its decimals.
fn shown_number(text: &str) -> Option<(f64, i32)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"-?\d+(?:\.(\d+))?").unwrap());
    let t = unescape(text);
    let c = re.captures(&t)?;
    Some((c[0].parse().ok()?, c.get(1).map_or(0, |m| m.as_str().len() as i32)))
}

/// A KeyWords length in mm. KeyWords shows it in the document's units, rounded as it displays
/// it; the feature's record (`b[lo..hi]`) keeps it exact in metres. For the unit found earlier
/// in this file (before one is, mm and inch), the record's doubles that round to the shown
/// value are found; the commonest is the value, and its unit is kept in `unit`. Where none
/// matches, the value as shown, in the unit found earlier (mm if none).
fn kw_length(text: Option<&str>, b: &[u8], lo: usize, hi: usize, unit: &mut Option<f64>) -> Option<f64> {
    let (v, dec) = shown_number(text?)?;
    if v == 0.0 {
        // nothing to look for: any tiny number in the record would do (a denormal read as one)
        return Some(0.0);
    }
    kw_found(v, dec, b, lo, hi, unit).or_else(|| Some(v * unit.unwrap_or(1.0)))
}

/// A length shown in KeyWords whose exact value must also occur in this feature's bytes.
/// Unlike `kw_length`, do not substitute the rounded display value when the source double is
/// absent.
fn kw_length_record(text: Option<&str>, b: &[u8], lo: usize, hi: usize, unit: &mut Option<f64>) -> Option<f64> {
    let (v, dec) = shown_number(text?)?;
    if v == 0.0 { return Some(0.0); }
    kw_found(v, dec, b, lo, hi, unit)
}

/// The record's own double that rounds to a shown length, where one does (see `kw_length`).
fn kw_found(v: f64, dec: i32, b: &[u8], lo: usize, hi: usize, unit: &mut Option<f64>) -> Option<f64> {
    let order: Vec<f64> = match *unit {
        Some(u) => vec![u],
        None => UNITS[..2].to_vec(),
    };
    for u in order {
        let (want, half) = (v * u, 0.5 * 10f64.powi(-dec) * u + 1e-9);
        let mut found: IndexMap<u64, usize> = IndexMap::new();
        for i in lo..hi.saturating_sub(8).max(lo) {
            let d = f64::from_le_bytes(b[i..i + 8].try_into().unwrap()) * 1000.0;
            if !d.is_nan() && (d - want).abs() <= half && d > 0.0 {
                *found.entry(d.to_bits()).or_insert(0) += 1;
            }
        }
        let mut best: Option<(f64, usize)> = None;
        for (&bits, &n) in &found {
            let d = f64::from_bits(bits);
            let better = match best {
                None => true,
                Some((bd, bn)) => n > bn || (n == bn && (d - want).abs() < (bd - want).abs()),
            };
            if better {
                best = Some((d, n));
            }
        }
        if let Some((d, _)) = best {
            *unit = Some(u);
            return Some(d);
        }
    }
    None
}

/// Whether KeyWords shows this length, in some unit and rounded as it shows it (or shows none).
fn shown_as(text: Option<&str>, mm: f64) -> bool {
    text.and_then(shown_number).is_none_or(|(v, dec)| {
        let half = 0.5 * 10f64.powi(-dec);
        UNITS.iter().any(|u| (mm / u - v.abs()).abs() <= half + 1e-9)
    })
}

/// The unit KeyWords shows lengths in (as mm), from a sketch's dimensions: KeyWords' value of
/// a length dimension against the sketch's own (exact, in metres).
fn sketch_unit(kw: &str, sk: &Sketch) -> Option<f64> {
    let re = Regex::new(&format!(r#"(?s)<Sketch [^>]*Name="{}"[^>/]*>(.*?)</Sketch>"#, regex::escape(&escape(&sk.name)))).ok()?;
    let inner = re.captures(kw)?[1].to_string();
    let shown: HashMap<String, String> = kw_dims(&inner).into_iter().collect();
    for d in &sk.dims {
        let t = unescape(shown.get(&d.name).map_or("", |s| s.as_str()));
        let Some((v, dec)) = shown_number(&t) else { continue };
        if t.contains('°') || d.value == 0.0 || v == 0.0 {
            continue;
        }
        for u in UNITS {
            // (a one-figure value rounds too widely to tell a unit, unless it is exact: Ø1 inch)
            let off = (d.value.abs() * 1000.0 - v.abs() * u).abs();
            if off <= 1e-9 || off <= 0.5 * 10f64.powi(-dec) * u + 1e-9 && v.abs() * u > 10f64.powi(-dec) * u {
                return Some(u);
            }
        }
    }
    None
}

/// Recover a missing or misclassified R/Ø/MOD-DIAM only when its shown value, raw parameter and
/// one existing curve agree. Repeated entity parameters with other values or targets are not evidence.
fn recover_radius_dimensions(b: &[u8], tags: &Tags, sk: &mut Sketch, kw: &str, shown: &[(String, String)]) {
    let Some(unit) = sketch_unit(kw, sk) else { return };
    let parameters = parameter_records(b, sk.offset, sk.end);
    let radius_of = |sk: &Sketch, curve: &(String, u16)| -> Option<f64> {
        let cid = sk.curve_of.get(curve)?;
        if cid.starts_with('c') {
            cid[1..].parse::<usize>().ok().and_then(|n| sk.circles.get(n.saturating_sub(1)).map(|c| c.1))
        } else {
            cid[1..].parse::<usize>().ok().and_then(|n| sk.arcs.get(n.saturating_sub(1))).and_then(|&(a, _b, centre)| {
                let pa = sk.points.get(&a)?;
                let pc = sk.points.get(&centre)?;
                Some((pa.0 - pc.0).hypot(pa.1 - pc.1))
            })
        }
    };
    for (nm, text) in shown {
        let trimmed = text.trim_start();
        let upper = trimmed.to_uppercase();
        let kind = if upper.starts_with('R') {
            "radius"
        } else if trimmed.starts_with('Ø') || upper.starts_with("DIA") || upper.contains("MOD-DIAM") {
            "diameter"
        } else {
            continue;
        };
        let Some((shown, dec)) = shown_number(trimmed) else { continue };
        let target = shown * unit / 1000.0;
        let tolerance = 0.5 * 10f64.powi(-dec) * unit / 1000.0 + 1e-12;
        let valid_existing = sk.dims.iter().filter(|d| d.name == *nm && d.cls == "sgCircleDim").any(|d| {
            d.handles.iter().filter(|h| h.cls == "sgArcHandle").any(|h| {
                let curve = ("arc".to_string(), h.id as u16);
                radius_of(sk, &curve).is_some_and(|r| {
                    let measured = if kind == "radius" { r } else { 2.0 * r };
                    (measured - target).abs() <= tolerance
                })
            })
        });
        if valid_existing {
            continue;
        }
        let mut accepted = Vec::new();
        for (j, name) in &parameters {
            if name != nm {
                continue;
            }
            let Some(value) = param_value(b, j.saturating_sub(2)) else { continue };
            if (value.abs() - target).abs() > tolerance {
                continue;
            }
            let mut seen = HashSet::new();
            let handles: Vec<Handle> = dimension_handles(b, tags, *j, sk.end, &parameters, sk.short_handles).into_iter().filter(|h| seen.insert(h.clone())).collect();
            let mut curve_seen = HashSet::new();
            let curves: Vec<(String, u16)> = handles.iter().filter(|h| h.cls == "sgArcHandle")
                .filter_map(|h| u16::try_from(h.id).ok().map(|id| ("arc".to_string(), id)))
                .filter(|key| sk.curve_of.contains_key(key) && curve_seen.insert(key.clone())).collect();
            for curve in curves {
                let radius = radius_of(sk, &curve);
                if radius.is_some_and(|r| {
                    let measured = if kind == "radius" { r } else { 2.0 * r };
                    (measured - target).abs() <= tolerance
                }) {
                    accepted.push((curve, value, handles.clone()));
                }
            }
        }
        let distinct: HashSet<((String, u16), u64)> = accepted.iter().map(|(curve, value, _)| (curve.clone(), value.to_bits())).collect();
        if distinct.len() == 1 {
            let (_curve, value, handles) = accepted.remove(0);
            let recovered = Dim { name: nm.clone(), cls: "sgCircleDim".into(), value, handles };
            if let Some(existing) = sk.dims.iter_mut().find(|d| d.name == *nm) {
                *existing = recovered;
            } else {
                sk.dims.push(recovered);
            }
        }
    }
}

const KW_TYPES: [(&str, &str); 16] = [
    ("Fillet", FILLET), ("Скругление", FILLET), ("Congé", FILLET), ("Verrundung", FILLET),
    ("Filete", FILLET), ("Redondeo", FILLET), ("Raccordo", FILLET),
    ("LPattern", "moLPattern_c"), ("CirPattern", "moCirPattern_c"),
    ("Chanfro", CHAMFER), ("Chaflán", CHAMFER), ("Smusso", CHAMFER),
    ("Chamfer", CHAMFER), ("Фаска", CHAMFER), ("Chanfrein", CHAMFER), ("Fase", CHAMFER),
];
const BOSS_TYPES: [&str; 7] = ["Boss-Extrude", "Бобышка-Вытянуть", "Boss.-Extru.", "Ressalto-extrusão", "Saliente-Extruir", "Aufsatz-Extrusion", "Estrusione base"];
const CUT_TYPES: [&str; 7] = ["Cut-Extrude", "Enlèv. mat.-Extru.", "Вырез-Вытянуть", "Corte-extrusão", "Cortar-Extruir", "Schnitt-Extrusion", "Taglio estruso"];
const ORIGIN_NAMES: [&str; 5] = ["Origin", "Origine", "Ursprung", "Origen", "Исходная точка"];

/// KeyWords' features: (element, name, type), in its order.
fn kw_features(kw: &str) -> Vec<(String, String, Option<String>)> {
    static E: OnceLock<Regex> = OnceLock::new();
    static N: OnceLock<Regex> = OnceLock::new();
    static T: OnceLock<Regex> = OnceLock::new();
    let e_re = E.get_or_init(|| Regex::new(r"<(Feature|Extrusion|HoleWizard|Cut|Sketch) ([^>]*)>").unwrap());
    let n_re = N.get_or_init(|| Regex::new(r#"Name="([^"]+)""#).unwrap());
    let t_re = T.get_or_init(|| Regex::new(r#"Type="([^"]+)""#).unwrap());
    let mut out = Vec::new();
    for c in e_re.captures_iter(kw) {
        let (e, rest) = (&c[1], &c[2]);
        let Some(n) = n_re.captures(rest) else { continue };
        let name = unescape(&n[1]);
        // (a sketch typed `Sketch` that isn't dissectable only where it is a 3D one, `3D...`: a Hole
        // Wizard's placement; others, found by name, are another record named alike)
        let typed_3d = rest.contains(r#"Type="Sketch""#) && name.starts_with("3D");
        if e == "Sketch" && ((!rest.contains(r#"Dissectable="true""#) && !typed_3d) || ORIGIN_NAMES.contains(&name.as_str())) {
            continue;
        }
        out.push((e.to_string(), name, t_re.captures(rest).map(|t| unescape(&t[1]))));
    }
    out
}

/// KeyWords' 2D sketches with no dimensions of their own (`Type="Sketch"`, not dissectable), which
/// kw_features leaves out.
fn kw_plain_sketches(kw: &str) -> Vec<String> {
    static E: OnceLock<Regex> = OnceLock::new();
    static N: OnceLock<Regex> = OnceLock::new();
    let e_re = E.get_or_init(|| Regex::new(r"<Sketch ([^>]*)>").unwrap());
    let n_re = N.get_or_init(|| Regex::new(r#"Name="([^"]+)""#).unwrap());
    e_re.captures_iter(kw)
        .filter(|c| c[1].contains(r#"Type="Sketch""#) && !c[1].contains(r#"Dissectable="true""#))
        .filter_map(|c| n_re.captures(&c[1]).map(|n| unescape(&n[1])))
        .filter(|n| !n.starts_with("3D") && !ORIGIN_NAMES.contains(&n.as_str()))
        .collect()
}

fn ci(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).unwrap()
}

fn says_cut(nm: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| ci("cut|вырез|enl|corte|cortar|schnitt|taglio|řez")).is_match(nm)
}

fn says_boss(nm: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| ci("boss|бобышка|ressalto|saliente|aufsatz|estrusione|bossage|výstupek")).is_match(nm)
}

/// (record index or None, record, name)
type Named = (Option<usize>, Record, String);

/// Correct a drifted tag only when distinct class introductions establish ownership.
/// A feature type may have multiple classes, so preserve ambiguous introductions.
fn recover_class_owners(named: Vec<Named>, by_name: &HashMap<&str, (&str, Option<&str>)>) -> Vec<Named> {
    let wants: Vec<Option<String>> = {
        let mut by_type: HashMap<&str, HashSet<&str>> = HashMap::new();
        let mut by_class: HashMap<&str, HashSet<&str>> = HashMap::new();
        for (k, r, name) in &named {
            if k.is_some() && r.new_class {
                if let Some(&(element, Some(kind))) = by_name.get(name.as_str()) {
                    if element == "Feature" {
                        by_type.entry(kind).or_default().insert(r.cls.as_str());
                        by_class.entry(r.cls.as_str()).or_default().insert(kind);
                    }
                }
            }
        }
        named.iter().map(|(k, r, name)| {
            let &(element, kind) = by_name.get(name.as_str())?;
            let kind = kind?;
            if k.is_none() || r.new_class || element != "Feature" { return None; }
            let choices = by_type.get(kind)?;
            if choices.len() != 1 { return None; }
            let want = *choices.iter().next()?;
            // (a face's or edge's id record is never a feature, so a class of that sort a tag
            // resolves to needs no introduction of its own to be wrong;
            //  nor is a `Feature` an extrude, which KeyWords lists as `Extrusion` or `Cut`)
            let never = r.cls.contains("SurfIdRep") || matches!(r.cls.as_str(), "moICE_c" | "moExtrusion_c" | "moCut_c");
            let wrong = by_class.get(r.cls.as_str()).map_or(never, |owned| !owned.contains(kind));
            if by_class.get(want)?.len() == 1 && wrong {
                Some(want.to_string())
            } else { None }
        }).collect()
    };
    named.into_iter().zip(wants).map(|((k, mut r, name), want)| {
        if let Some(cls) = want { r.cls = cls; }
        (k, r, name)
    }).collect()
}

/// Sketch name tails can resemble plane frames. A sketch id cannot name a reference plane.
fn exclude_sketch_plane_ids(by_id: &mut planes::ById, b: &[u8], named: &[Named]) {
    for (_, record, _) in named {
        if record.cls == SKETCH {
            by_id.remove(&fid(b, record));
        }
    }
}

/// Features KeyWords lists that the record numbering missed, found by their name; and boss /
/// cut corrected where KeyWords says which. Returned with the rest, in stream order.
fn recover(b: &[u8], named: Vec<Named>, kw: &str) -> Vec<Named> {
    let listed = kw_features(kw);
    let mut by_name: HashMap<&str, (&str, Option<&str>)> = HashMap::new();
    for (e, n, t) in &listed {
        by_name.insert(n.as_str(), (e.as_str(), t.as_deref())); // (later wins, as a dict)
    }
    let named = recover_class_owners(named, &by_name);
    let mut fixed = Vec::new();
    for (k, mut r, nm) in named {
        if let Some((e, t)) = by_name.get(nm.as_str()) {
            if (*e == "Extrusion" || *e == "Cut") && r.cls != "moCut_c" {
                let t = t.unwrap_or("");
                let mut want = if BOSS_TYPES.contains(&t) {
                    BOSS.to_string()
                } else if CUT_TYPES.contains(&t) {
                    CUT.to_string()
                } else {
                    r.cls.clone()
                };
                if want != BOSS && want != CUT {
                    want = if *e == "Cut" || says_cut(&nm) {
                        CUT.into()
                    } else if says_boss(&nm) {
                        BOSS.into()
                    } else {
                        want
                    };
                }
                if want != r.cls {
                    r = Record { offset: r.offset, number: r.number, cls: want, new_class: r.new_class };
                }
            }
        }
        fixed.push((k, r, nm));
    }
    // a record read as a fillet, chamfer or corner relief (its tag drifted) that KeyWords lists as
    // a type of another kind, which another record of that type has the class of: that class (an
    // edge flange read as a fillet, a break corner as a corner relief)
    let round = |c: &str| c == FILLET || c == CHAMFER || c == "moCornerRelief_c";
    let mut of_type: HashMap<&str, String> = HashMap::new();
    for (_k, r, nm) in &fixed {
        if let Some((_e, Some(t))) = by_name.get(nm.as_str()) {
            if !round(&r.cls) {
                of_type.entry(*t).or_insert_with(|| r.cls.clone());
            }
        }
    }
    let named: Vec<Named> = fixed
        .into_iter()
        .map(|(k, r, nm)| {
            let t = by_name.get(nm.as_str()).and_then(|(_e, t)| *t);
            match t.filter(|t| round(&r.cls) && !KW_TYPES.iter().any(|(kt, _)| kt == t)).and_then(|t| of_type.get(t)) {
                Some(c) => (k, Record { offset: r.offset, number: r.number, cls: c.clone(), new_class: r.new_class }, nm),
                None => (k, r, nm),
            }
        })
        .collect();
    let found: HashSet<&str> = named.iter().map(|x| x.2.as_str()).collect();
    let mut learned: HashMap<&str, &str> = HashMap::new();
    for (_k, r, nm) in &named {
        if let Some((_e, Some(t))) = by_name.get(nm.as_str()) {
            learned.insert(t, r.cls.as_str());
        }
    }
    let mut tag_cls: HashMap<u16, &str> = HashMap::new();
    for (_k, r, _nm) in &named {
        if !r.new_class && r.offset + 2 <= b.len() {
            tag_cls.entry(u16_at(b, r.offset)).or_insert(r.cls.as_str());
        }
    }
    let taken: HashSet<usize> = named.iter().map(|x| x.1.offset).collect();
    // the one thin extrude class the file declares: a later thin extrude is a reference to it
    let thin_classes: HashSet<&str> = named.iter().map(|x| x.1.cls.as_str()).filter(|c| matches!(*c, "moBossThin_c" | "moCutThin_c" | "moExtruThin_c")).collect();
    let thin_class: Option<&str> = thin_classes.iter().next().copied().filter(|_| thin_classes.len() == 1);
    let walls = walled_extrudes(kw);
    let mut extra: Vec<Named> = Vec::new();
    for (e, nm, t) in &listed {
        let units: Vec<u16> = nm.encode_utf16().collect();
        let n_chars = nm.chars().count(); // (Python's len: code points)
        if found.contains(nm.as_str()) || n_chars > 255 {
            continue;
        }
        let t = t.as_deref();
        let cls: Option<String> = match (e.as_str(), t) {
            ("HoleWizard", _) => Some(HOLE.into()),
            ("Sketch", _) => Some(SKETCH.into()),
            ("Extrusion", Some(t)) if BOSS_TYPES.contains(&t) => Some(BOSS.into()),
            ("Extrusion", Some(t)) if CUT_TYPES.contains(&t) => Some(CUT.into()),
            (_, Some(t)) => learned
                .get(t)
                .map(|s| s.to_string())
                .or_else(|| KW_TYPES.iter().find(|(k, _)| *k == t).map(|(_, v)| v.to_string())),
            (_, None) => None,
        };
        let mut needle = vec![0xff, 0xfe, 0xff, n_chars as u8];
        for u in &units {
            needle.extend_from_slice(&u.to_le_bytes());
        }
        let mut i = crate::swfile::find(b, &needle, 0);
        while let Some(at) = i {
            if at < 4 {
                break;
            }
            // (the class tag's high bit too: a record found where the numbering has run past it
            // is, on SolidWorks 2014-2025 parts, more often another record named alike)
            if b[at - 1] & 0x80 != 0 && b[at - 3] & 0x80 != 0 && !taken.contains(&(at - 4)) {
                let mut c = cls.clone().or_else(|| tag_cls.get(&u16_at(b, at - 4)).map(|s| s.to_string()));
                if c.is_none() && e == "Extrusion" && nm.contains("Thin") && walls.contains(nm.as_str()) {
                    c = thin_class.map(str::to_string);
                }
                if (e == "Extrusion" || e == "Cut") && !thin_class.is_some_and(|k| c.as_deref() == Some(k)) && !matches!(c.as_deref(), Some(BOSS) | Some(CUT) | Some("moCut_c")) {
                    // An untyped extrusion can be a boss or a cut. A name or
                    // an independently identified class must establish its kind.
                    c = if e == "Cut" || says_cut(nm) {
                        Some(CUT.into())
                    } else if says_boss(nm) {
                        Some(BOSS.into())
                    } else {
                        None
                    };
                }
                if let Some(c) = c {
                    if is_feature_class(&c) {
                        extra.push((None, Record { offset: at - 4, number: -1, cls: c, new_class: false }, nm.clone()));
                    }
                } else if e == "Extrusion" && t.is_none() && untyped_extrusion_id(b, at).is_some() {
                    // The named record identifies an operation and can be referenced by later
                    // features even when its direction is unknown. Retain its boundary and ID.
                    extra.push((None, Record { offset: at - 4, number: -1, cls: String::new(), new_class: false }, nm.clone()));
                }
                break;
            }
            i = crate::swfile::find(b, &needle, at + 1);
        }
    }
    let mut all: Vec<Named> = named.into_iter().chain(extra).collect();
    all.sort_by_key(|x| x.1.offset); // stable
    // A hole's placement sketch with no dimensions is listed as a plain sketch. Its name alone
    // can be another record's, so it is taken only where it comes right after a hole.
    for nm in kw_plain_sketches(kw) {
        let n_chars = nm.chars().count();
        if n_chars > 255 || all.iter().any(|x| x.2 == nm) {
            continue;
        }
        let mut needle = vec![0xff, 0xfe, 0xff, n_chars as u8];
        needle.extend(nm.encode_utf16().flat_map(|u| u.to_le_bytes()));
        let mut i = crate::swfile::find(b, &needle, 0);
        while let Some(at) = i {
            if at >= 4 && b[at - 1] & 0x80 != 0 && b[at - 3] & 0x80 != 0 {
                let place = all.partition_point(|x| x.1.offset < at - 4);
                if place > 0 && all[place - 1].1.cls == HOLE && all.get(place).is_none_or(|x| x.1.offset != at - 4) {
                    all.insert(place, (None, Record { offset: at - 4, number: -1, cls: SKETCH.into(), new_class: false }, nm.clone()));
                    break;
                }
            }
            i = crate::swfile::find(b, &needle, at + 1);
        }
    }
    // what an extrude's own record says goes before its tag, its type and its name
    let walled = walled_extrudes(kw);
    for (_, r, nm) in &mut all {
        if r.cls == BOSS || r.cls == CUT || r.cls.is_empty() {
            match extrude_kind(b, r, walled.contains(nm.as_str())) {
                Some("boss") => r.cls = BOSS.into(),
                Some(_) => r.cls = CUT.into(),
                None => {}
            }
        }
    }
    all
}

/// The names of the thin extrudes in KeyWords: those with a D5, their wall's thickness.
fn walled_extrudes(kw: &str) -> HashSet<String> {
    let re = Regex::new(r#"(?s)<Extrusion [^>]*Name="([^"]*)"[^>/]*>(.*?)</Extrusion>"#).unwrap();
    re.captures_iter(kw).filter(|c| c[2].contains(r#"<Dimension Name="D5">"#)).map(|c| unescape(&c[1])).collect()
}

/// Whether an extrude adds or removes material, from its record: 4 zero bytes after its name, a
/// u16 is 0x0140 for a boss and 0x01CA or 0x02CA for a cut, whatever the language and the name.
/// A thin extrude (`walled`) has 0x0140 for a cut as well, so that says nothing there.
/// None where it is something else (a feature made another way).
fn extrude_kind(b: &[u8], r: &Record, walled: bool) -> Option<&'static str> {
    let s = planes::data_start(b, r);
    if b.get(s + 2..s + 5)? != [0xff, 0xfe, 0xff] {
        return None;
    }
    let i = s + 6 + 2 * *b.get(s + 5)? as usize;
    if b.get(i..i + 4)? != [0; 4] {
        return None;
    }
    match u16_at(b.get(i..i + 6)?, 4) {
        0x0140 => (!walled).then_some("boss"),
        0x01ca | 0x02ca => Some("cut"),
        _ => None,
    }
}

/// The ID after a named object's fixed prefix. An incomplete or malformed record cannot
/// establish an untyped extrusion's identity.
fn untyped_extrusion_id(b: &[u8], name_at: usize) -> Option<u32> {
    let n = *b.get(name_at + 3)? as usize;
    let tail = name_at + 4 + 2 * n;
    let prefix = b.get(tail..tail + 12)?;
    if prefix[..4] != [0; 4] {
        return None;
    }
    let id = u32::from_le_bytes(prefix[8..12].try_into().ok()?);
    (id > 0 && id <= u16::MAX as u32).then_some(id)
}

/// A feature's id: the u16 8 bytes after its name (7 zero bytes and a flag byte between).
fn fid(b: &[u8], r: &Record) -> u32 {
    let Some(i) = find_in(b, &[0xff, 0xfe, 0xff], r.offset, r.offset + 40) else { return 0 };
    let j = i + 4 + 2 * *b.get(i + 3).unwrap_or(&0) as usize;
    u16_at(b, j + 8) as u32
}

fn face_ref_re() -> &'static BRegex {
    static R: OnceLock<BRegex> = OnceLock::new();
    R.get_or_init(|| {
        BRegex::new(r"(?s-u)([\x00-\xff][\x80-\xff])\x00\x00([\x00-\xff][\x80-\xff])[\x00-\xff]{2}([\x00-\xff]{4})[\x00-\xff]{4}([\x00-\xff]{4})([\x00-\xff]{4})")
            .unwrap()
    })
}

/// A face reference found: (class tag, feature id, value, next u32, offset).
type RawRef = (u16, u32, u32, u32, usize);

/// A stream can use an earlier class number for the same end-face record as a
/// locally declared class. Require the complete tag's trailing values to match
/// a declared end-face signature before including it.
fn end_face_tags(refs: &[RawRef], tags: &Tags) -> HashSet<u16> {
    let mut named: HashSet<u16> = refs.iter().filter(|r| tags.get(&(r.0 as u32)).is_some_and(|c| c == "moEndFaceSurfIdRep_c"))
        .map(|r| r.0).collect();
    let signatures: HashSet<(u32, u32)> = refs.iter().filter(|r| named.contains(&r.0) && r.2 <= 1 && r.3 == 0)
        .map(|r| (r.2, r.3)).collect();
    let inconsistent: HashSet<u16> = refs.iter().filter(|r| !signatures.contains(&(r.2, r.3))).map(|r| r.0).collect();
    named.extend(refs.iter().filter(|r| !tags.contains_key(&(r.0 as u32)) && !inconsistent.contains(&r.0)).map(|r| r.0));
    named
}

/// The class tags whose references name the end of one region of an extrude: numbered 0 or 1, with
/// the region's number, from 100000, after it. A side has no such number. Where the file names the
/// class, an end face between three others is one too.
fn region_end_tags<'a>(refs: impl Iterator<Item = &'a RawRef>, tags: Option<&Tags>) -> HashSet<u16> {
    refs.filter(|r| r.2 <= 1 && ((100000..101000).contains(&r.3)
        || tags.and_then(|t| t.get(&(r.0 as u32))).is_some_and(|c| c == "moEndFace3IntSurfIdRep_c"))).map(|r| r.0).collect()
}

/// The end-face class tags of each selection whose stream doesn't name the class, from every such
/// selection of the file together.
///
/// A class tag stands for one kind of face throughout a file. An end face is numbered 0 or 1, so a
/// tag with a higher number in any fillet or chamfer names sketch entities in all of them, and one
/// that names a face of a fillet or chamfer (`blends`, their ids) is no extrude's end either.
/// `extrudes`: the ids of the bosses and cuts; a tag that names face 0 of one names ends, whatever
/// its trailing words. `unread`: ids of features that aren't read, which may number other faces of
/// that class higher (see the Python).
fn resolve_end_faces(selections: &[&[RawRef]], blends: &HashSet<u32>, extrudes: &HashSet<u32>, unread: &HashSet<u32>) -> Vec<HashSet<u16>> {
    let every = || selections.iter().flat_map(|refs| refs.iter());
    let known: HashSet<u16> = every().filter(|r| blends.contains(&r.1) || r.2 > 1 && !unread.contains(&r.1)).map(|r| r.0).collect();
    let zero: HashSet<u16> = every().filter(|r| r.2 == 0 && extrudes.contains(&r.1)).map(|r| r.0).filter(|t| !known.contains(t)).collect();
    let sides: HashSet<u16> = every().filter(|r| known.contains(&r.0) || r.2 > 1).map(|r| r.0).filter(|t| !zero.contains(t)).collect();
    // (an entity's trailing word is a number of its own, an end face's next to nothing)
    let wordy: HashSet<u16> = every().filter(|r| r.3 >= 16 && !zero.contains(&r.0)).map(|r| r.0).collect();
    // two classes naming one face number of one extrude are different kinds of face
    let numbered: HashSet<u16> = every().filter(|r| r.2 > 1 && extrudes.contains(&r.1)).map(|r| r.0).collect();
    let shared: HashSet<u32> = every().filter(|r| r.2 == 1 && numbered.contains(&r.0) && extrudes.contains(&r.1)).map(|r| r.1).collect();
    let twins: HashSet<u16> = every().filter(|r| r.2 == 1 && shared.contains(&r.1) && !numbered.contains(&r.0)).map(|r| r.0).collect();
    selections
        .iter()
        .map(|refs| {
            let small: HashSet<u16> = refs.iter().map(|r| r.0).filter(|t| !sides.contains(t)).collect();
            let ends: HashSet<u16> = if small.len() == 1 { small } else { small.difference(&wordy).copied().collect() };
            ends.union(&twins).copied().collect()
        })
        .collect()
}

/// A fillet or chamfer (by its record's offset) with its face references as read: its selection's
/// and its grouped alternative's, each empty where the stream names the end-face class.
type EdgeTags = (usize, Vec<RawRef>, Vec<RawRef>);

/// Tell end faces from sides in every fillet and chamfer by the whole file's class tags.
fn apply_end_faces(out: &mut [Feature], edge_tags: &[EdgeTags]) {
    let blends: HashSet<u32> = out.iter().filter(|f| f.kind == "fillet" || f.kind == "chamfer" || f.cls == "VarFillet_c").map(|f| f.fid).collect();
    let parts: Vec<&[RawRef]> = edge_tags.iter().flat_map(|(_, a, b)| [a.as_slice(), b.as_slice()]).collect();
    let extrudes: HashSet<u32> = out.iter().filter(|f| f.kind == "boss" || f.kind == "cut").map(|f| f.fid).collect();
    let read: HashSet<u32> = out.iter().filter(|f| f.kind != "tbd").map(|f| f.fid).collect();
    let unread: HashSet<u32> = parts.iter().flat_map(|p| p.iter()).map(|r| r.1).filter(|fd| !read.contains(fd)).collect();
    let regional = region_end_tags(parts.iter().flat_map(|p| p.iter()), None);
    let named: Vec<HashSet<u16>> = resolve_end_faces(&parts, &blends, &extrudes, &unread).into_iter().map(|n| &n | &regional).collect();
    let groups = |refs: &[RawRef], ends: &HashSet<u16>| -> (Vec<Edge>, Vec<Edge>) {
        let face = |r: &RawRef| FaceRef { side: r.2 > 1 || blends.contains(&r.1) || !ends.contains(&r.0), fid: r.1, v: r.2 };
        refs.chunks_exact(4).map(|c| ((face(&c[0]), face(&c[1])), (face(&c[2]), face(&c[3])))).unzip()
    };
    for (n, (offset, tagged, alt)) in edge_tags.iter().enumerate() {
        let Some(f) = out.iter_mut().find(|f| f.offset == *offset) else { continue };
        if !tagged.is_empty() {
            (f.edges, f.edge_ends) = groups(tagged, &named[2 * n]);
        }
        if !alt.is_empty() && !f.edge_alternatives.is_empty() {
            let (edges, ends) = groups(alt, &named[2 * n + 1]);
            f.edge_alternatives.clear();
            if edges != f.edges || ends != f.edge_ends {
                f.edge_alternatives.push((edges, ends));
            }
        }
    }
}

fn face_ref_at(b: &[u8], end: usize, from: usize) -> Option<RawRef> {
    let end = end.min(b.len());
    if from >= end {
        return None;
    }
    let c = face_ref_re().captures_at(&b[..end], from)?;
    let at = c.get(0).unwrap().start();
    let g = |n: usize| c.get(n).unwrap().as_bytes();
    Some((u16_at(g(1), 0), u32_at(g(3), 0), u32_at(g(4), 0), u32_at(g(5), 0), at))
}

/// A feature's recorded bounding-box center, in model millimetres.
/// Conflicting or incomplete records are left unresolved.
fn bbox_center_mm(b: &[u8], records: &[Record], start: usize, end: usize) -> Option<V3> {
    let mut result: Option<V3> = None;
    let first = records.partition_point(|r| r.offset < start);
    for r in records[first..].iter().take_while(|r| r.offset < end) {
        if r.cls != "moBBoxCenterData_c" {
            continue;
        }
        let p = data_start(b, r);
        if p + 28 > end.min(b.len()) || u32_at(b, p) != 1 {
            return None;
        }
        let center = std::array::from_fn(|i| f64_at(b, p + 4 + 8 * i) * 1000.0);
        if !center.iter().all(|x| x.is_finite()) {
            return None;
        }
        if result.is_some_and(|old| (0..3).any(|i| (old[i] - center[i]).abs() > 1e-6)) {
            return None;
        }
        result = Some(center);
    }
    result
}

/// A neutral-plane draft whose record gives its whole geometry (see the Python
/// `drafts.recorded_draft`): either a plane block after the neutral face's wrapper or a
/// standalone plane block before the drafted-face wrappers, then one point per drafted face
/// after the last wrapper, all in model space.
fn recorded_draft(b: &[u8], start: usize, end: usize) -> Option<DraftRecord> {
    static HEADER: OnceLock<BRegex> = OnceLock::new();
    let header = HEADER.get_or_init(|| BRegex::new(
        r"(?s-u)[\x00-\xff][\x80-\xff][\x00-\xff]{2}\x02\x00\x00\x00\x40\x00\x00([\x00-\xff]{4})[\x00-\xff]{4}"
    ).unwrap());
    let end = end.min(b.len());
    let headers: Vec<(usize, usize)> = header.captures_iter(b.get(start..end)?).filter_map(|c| {
        let m = c.get(0)?;
        let after = start + m.end();
        (c.get(1)?.as_bytes() == &b[after - 4..after]).then_some((start + m.start(), after))
    }).collect();
    if headers.is_empty() || headers.iter().any(|h| b[h.1 - 4..h.1] != b[headers[0].1 - 4..headers[0].1]) {
        return None;
    }
    let find = |mark: &[u8], from: usize, to: usize| b.get(from..to)?.windows(mark.len()).position(|w| w == mark).map(|i| from + i);
    let block: Vec<u8> = [-1.0f64, 1.0, 1.0, -1.0].iter().flat_map(|v| v.to_le_bytes()).collect();
    // Two explicit layouts are supported. Older records put the neutral wrapper first and
    // the plane block after it. A second layout stores the plane block before all drafted-face
    // wrappers. Requiring the encoded face count to match the wrappers prevents either form
    // from consuming unrelated references in this feature's byte range.
    let mut candidates = Vec::new();
    if let Some(q) = find(&block, start, headers[0].0) {
        if q + 155 <= headers[0].0 {
            candidates.push((q, 0));
        }
    }
    if headers.len() >= 2 {
        if let Some(q) = find(&block, headers[0].1, headers[1].0) {
            if q + 155 <= headers[1].0 {
                candidates.push((q, 1));
            }
        }
    }
    if candidates.len() != 1 {
        return None;
    }
    let (q, first_face) = candidates[0];
    let point = |at: usize| -> [f64; 3] { std::array::from_fn(|i| f64_at(b, at + 8 * i)) };
    let sane = |p: &[f64; 3]| p.iter().all(|v| v.is_finite() && v.abs() < 1000.0);
    let (origin, normal) = (point(q + 32), point(q + 56));
    let (reverse, count) = (u32_at(b, q + 138), u16_at(b, q + 153) as usize);
    // Only this form (3) has been seen; another kind of draft may use the block differently.
    if reverse > 1 || u32_at(b, q + 143) != 3 || u32_at(b, q + 149) != 1 || !(1..=255).contains(&count)
        || headers.len() != count + first_face || !sane(&origin) || !sane(&normal)
        || (normal.iter().map(|v| v * v).sum::<f64>() - 1.0).abs() > 1e-6 {
        return None;
    }
    let mut sources = Vec::new();
    for (i, h) in headers.iter().enumerate().skip(first_face) {
        // (a face named from a cylinder starts 120 bytes in, so its 24 bytes end past 140)
        let hi = headers.get(i + 1).map_or(end, |n| n.0).min(h.0 + 160);
        sources.push(face_ref_at(b, hi, h.1)?.1);
    }
    let mut lists: Vec<Vec<[f64; 3]>> = Vec::new();
    // the list's count follows 16 zero bytes, in some files 12 (all from SolidWorks 2012)
    for zeros in [16, 12] {
        let mut mark = vec![0u8; zeros];
        mark.extend((count as u32).to_le_bytes());
        let mut at = headers[headers.len() - 1].1;
        while let Some(i) = find(&mark, at, end) {
            at = i + 1;
            let p = i + mark.len();
            if p + 24 * count > end {
                break;
            }
            let points: Vec<[f64; 3]> = (0..count).map(|k| point(p + 24 * k)).collect();
            let distinct = points.iter().enumerate().all(|(k, a)| !points[..k].contains(a));
            if distinct && points.iter().all(|a| sane(a) && a.iter().any(|v| v.abs() > 1e-7)) {
                lists.push(points);
            }
        }
        if !lists.is_empty() {
            break;
        }
    }
    if lists.len() != 1 {
        return None;
    }
    let sign = if reverse == 1 { -1.0 } else { 1.0 };
    Some(DraftRecord {
        points: lists.remove(0).iter().map(|a| a.map(|v| v * 1000.0 + 0.0)).collect(),
        origin: origin.map(|v| v * 1000.0 + 0.0),
        pull: normal.map(|v| sign * v + 0.0),
        sources,
    })
}

/// A planar draft may name one neutral end and side faces of an earlier
/// extrude. Each face wrapper starts with its selected face, followed by
/// adjacent-face references. The rebuilt prefix checks the candidate faces.
fn planar_draft_selection(b: &[u8], start: usize, end: usize, feats: &[Feature]) -> Option<(u32, usize, u32)> {
    static HEADER: OnceLock<BRegex> = OnceLock::new();
    let header = HEADER.get_or_init(|| BRegex::new(
        r"(?s-u)[\x00-\xff][\x80-\xff][\x00-\xff]{2}\x02\x00\x00\x00\x40\x00\x00([\x00-\xff]{4})[\x00-\xff]{4}"
    ).unwrap());
    let end = end.min(b.len());
    let headers: Vec<_> = header.captures_iter(b.get(start..end)?).filter_map(|c| {
        let m = c.get(0)?;
        let owner = c.get(1)?.as_bytes();
        (owner == &b[start + m.end() - 4..start + m.end()]).then_some((start + m.start(), start + m.end(), u32_at(owner, 0)))
    }).collect();
    if !(2..=33).contains(&headers.len()) || headers.iter().any(|h| h.2 != headers[0].2) { return None; }
    let mut selected = Vec::new();
    for (i, &(at, after, _)) in headers.iter().enumerate() {
        let hi = headers.get(i + 1).map_or(end, |h| h.0).min(at + 140);
        let mut pos = after;
        let mut found = None;
        while let Some((_tag, fid, v, nxt, off)) = face_ref_at(b, hi, pos) {
            if v < 0x8000 && feats.iter().any(|f| f.fid == fid && f.offset < start && matches!(f.kind.as_str(), "boss" | "cut")) {
                found = Some((fid, v, v <= 1 && (nxt < 16 || nxt == 100_000)));
                break;
            }
            pos = off + 24;
        }
        selected.push(found?);
    }
    let ends: Vec<_> = selected.iter().filter(|r| r.2).collect();
    if ends.len() != 1 { return None; }
    let sides: Vec<_> = selected.iter().filter(|r| !r.2).collect();
    let unique: HashSet<_> = sides.iter().map(|r| r.1).collect();
    if sides.is_empty() || unique.len() != sides.len() || sides.iter().any(|r| r.0 != sides[0].0) { return None; }
    Some((sides[0].0, sides.len(), ends[0].0))
}

/// A SolidWorks draft with a component-face neutral reference and a `moDraftSurfIdRep_c`
/// selection. The neutral feature id is held by the nested `moCompFace_c`; the drafted faces
/// are the referenced side ids in the draft-surface representation. Repeated references to the
/// same face are bookkeeping, so count distinct face ids from the latest earlier solid feature.
fn draft_surface_selection(
    b: &[u8],
    start: usize,
    end: usize,
    recs: &[Record],
    tags: &Tags,
    feats: &[Feature],
) -> Option<(u32, usize, u32)> {
    let planes: Vec<_> = recs.iter().filter(|r| r.offset >= start && r.offset < end && r.cls == "moPlaneRef_w").collect();
    let surfaces: Vec<_> = recs.iter().filter(|r| r.offset >= start && r.offset < end && r.cls == "moDraftSurfIdRep_c").collect();
    if planes.len() != 1 || surfaces.len() != 1 { return None; }

    let p = data_start(b, planes[0]);
    let component_face = u16_at(b, p + 2) as u32;
    if tags.get(&component_face).map(String::as_str) != Some("moCompFace_c")
        || b.get(p + 4..p + 6) != Some(&[2, 0])
        || b.get(p + 6..p + 11) != Some(&[0, 0, 0x40, 0, 0])
    {
        return None;
    }
    let neutral = u32_at(b, p + 11);
    if neutral == 0 || neutral != u32_at(b, p + 15)
        || !feats.iter().any(|f| f.fid == neutral && f.offset < start && matches!(f.kind.as_str(), "boss" | "cut"))
    {
        return None;
    }

    let mut source_ids = HashSet::new();
    let mut at = surfaces[0].offset;
    while let Some((_tag, fid, face, _tail, offset)) = face_ref_at(b, end, at) {
        at = offset + 24;
        if face > 1 && face < 0x8000
            && feats.iter().any(|f| f.fid == fid && f.offset < start && matches!(f.kind.as_str(), "boss" | "cut"))
        {
            source_ids.insert((fid, face));
        }
    }
    let source = source_ids.iter().map(|(fid, _)| *fid)
        .filter_map(|fid| feats.iter().find(|f| f.fid == fid && f.offset < start).map(|f| (f.offset, fid)))
        .max_by_key(|(offset, fid)| (*offset, *fid))?.1;
    let count = source_ids.iter().filter(|(fid, _)| *fid == source).map(|(_, face)| *face).collect::<HashSet<_>>().len();
    (count > 0).then_some((source, count, neutral))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum MoveMode {
    Offset,
    Translate(usize),
}

/// A line-directed translation has a direction record before the selected faces.
/// Return the line payload's position so it can be excluded from the selection.
fn move_mode(b: &[u8], start: usize, end: usize, tags: &Tags) -> Option<MoveMode> {
    static HEADER: OnceLock<BRegex> = OnceLock::new();
    let header = HEADER.get_or_init(|| BRegex::new(
        r"(?s-u)[\x00-\xff][\x80-\xff][\x00-\xff]{2}\x02\x00\x00\x00\x40\x00\x00([\x00-\xff]{4})[\x00-\xff]{4}"
    ).unwrap());
    let end = end.min(b.len());
    let end = header.captures_iter(b.get(start..end)?).find_map(|c| {
        let m = c.get(0)?;
        let owner = c.get(1)?.as_bytes();
        (owner == &b[start + m.end() - 4..start + m.end()]).then_some(start + m.start())
    }).unwrap_or(end);
    let locate = |name: &str, lo: usize, hi: usize| -> Option<(usize, usize)> {
        if let Some(at) = find_in(b, name.as_bytes(), lo, hi) { return Some((at, name.len())); }
        for (&tag, cls) in tags {
            if cls == name && tag <= u16::MAX as u32 {
                if let Some(at) = find_in(b, &(tag as u16).to_le_bytes(), lo, hi) { return Some((at, 2)); }
            }
        }
        None
    };
    let Some((at, len)) = locate("moDirectionSpec_c", start, end) else { return Some(MoveMode::Offset); };
    let after = at + len;
    locate("moLineRef_w", after, end.min(after + 64)).map(|(at, len)| MoveMode::Translate(at + len))
}

/// The first face reference in each Move Face wrapper names the selected face.
/// Subsequent references describe its neighbours.
fn move_face_selection(b: &[u8], start: usize, end: usize, feats: &[Feature], mode: MoveMode) -> Option<Vec<(u32, u32, bool)>> {
    static HEADER: OnceLock<BRegex> = OnceLock::new();
    let header = HEADER.get_or_init(|| BRegex::new(
        r"(?s-u)[\x00-\xff][\x80-\xff][\x00-\xff]{2}\x02\x00\x00\x00\x40\x00\x00([\x00-\xff]{4})[\x00-\xff]{4}"
    ).unwrap());
    let end = end.min(b.len());
    let headers: Vec<_> = header.captures_iter(b.get(start..end)?).filter_map(|c| {
        let m = c.get(0)?;
        // A line reference can contain the same wrapper as a selected face.
        if mode == MoveMode::Translate(start + m.start()) { return None; }
        let owner = c.get(1)?.as_bytes();
        (owner == &b[start + m.end() - 4..start + m.end()])
            .then_some((start + m.start(), start + m.end(), u32_at(owner, 0)))
    }).collect();
    if !(1..=16).contains(&headers.len()) || headers.iter().any(|h| h.2 != headers[0].2) { return None; }
    let mut selected = Vec::new();
    for (i, &(at, after, _)) in headers.iter().enumerate() {
        let hi = headers.get(i + 1).map_or(end, |h| h.0).min(at + 140);
        let (_, fid, value, tail, _) = face_ref_at(b, hi, after)?;
        if value >= 0x8000 || !feats.iter().any(|f| f.fid == fid && f.offset < start && matches!(f.kind.as_str(), "boss" | "cut")) {
            return None;
        }
        let item = (fid, value, value <= 1 && (tail < 16 || tail == 100_000));
        if selected.contains(&item) { return None; }
        selected.push(item);
    }
    Some(selected)
}

const RESULT: [&str; 3] = ["moCompEdge_c", "edgeRadiusObject_c", "moCompFace_c"];

/// A variable fillet writes its own face number followed by the two faces at
/// each selected edge. The radius-to-end association is still unresolved.
fn variable_edge_refs(b: &[u8], recs: &[Record], start: usize, end: usize, own: u32,
                      fids: &HashSet<u32>, count: usize) -> Vec<(u32, Edge)> {
    if count == 0 || count > 4096 { return Vec::new() }
    let mut groups: Vec<(u32, Vec<RawRef>)> = Vec::new();
    let mut current: Option<(u32, Vec<RawRef>)> = None;
    let mut at = start;
    while let Some(r) = face_ref_at(b, end, at) {
        at = r.4 + 24;
        let (_, fd, v, _, _) = r;
        if !fids.contains(&fd) || v >= 0x8000 { continue }
        if fd == own {
            if let Some(g) = current.take() {
                if g.1.len() != 2 { return Vec::new() }
                groups.push(g);
            }
            if v == 0 || v as usize > count { return Vec::new() }
            current = Some((v, Vec::new()));
        } else if let Some((_, refs)) = &mut current {
            refs.push(r);
            if groups.len() == count - 1 && refs.len() == 2 {
                groups.push(current.take().unwrap());
                break;
            }
            if refs.len() > 2 { return Vec::new() }
        }
    }
    let ids: HashSet<u32> = groups.iter().map(|g| g.0).collect();
    if groups.len() != count || ids.len() != count || !(1..=count as u32).all(|n| ids.contains(&n)) {
        return Vec::new();
    }
    let refs: Vec<RawRef> = groups.iter().flat_map(|g| g.1.iter().copied()).collect();
    let tags = class_tags(recs);
    let mut named = end_face_tags(&refs, &tags);
    if named.is_empty() {
        let all: HashSet<u16> = refs.iter().map(|r| r.0).collect();
        let big: HashSet<u16> = refs.iter().filter(|r| r.2 > 1).map(|r| r.0).collect();
        let small: HashSet<u16> = all.difference(&big).copied().collect();
        named = if small.len() == 1 { small } else {
            refs.iter().filter(|r| r.2 <= 1 && r.3 < 16).map(|r| r.0).collect()
        };
    }
    let regional = region_end_tags(refs.iter(), Some(&tags));
    let face = |r: RawRef| FaceRef { side: !(named.contains(&r.0) || regional.contains(&r.0) && r.2 <= 1), fid: r.1, v: r.2 };
    groups.into_iter().map(|(id, refs)| (id, (face(refs[0]), face(refs[1])))).collect()
}

/// Pair complete named controls with their selected face in record order.
/// The stored centres require orientation against the rebuilt sharp edge.
fn variable_edge_controls(ids: &[u32], radii: &[(String, f64)], points: &[(String, [f64; 3])])
    -> Vec<(u32, Vec<(String, f64, [f64; 3])>)> {
    if ids.is_empty() || ids.iter().collect::<HashSet<_>>().len() != ids.len()
        || radii.len() != 2 * ids.len() || points.len() != radii.len() { return Vec::new(); }
    for (i, ((name, radius), (point_name, point))) in radii.iter().zip(points).enumerate() {
        let expected = if i == 0 { "D0".to_string() } else { format!("D0{i}") };
        if *name != expected || point_name != name || !radius.is_finite() || *radius <= 0.0
            || !point.iter().all(|v| v.is_finite()) { return Vec::new(); }
    }
    let mut out = Vec::new();
    for (i, &id) in ids.iter().enumerate() {
        let a = 2 * i;
        if points[a].1 == points[a + 1].1 { return Vec::new(); }
        let controls = (a..=a + 1).map(|j| (radii[j].0.clone(), radii[j].1, points[j].1)).collect();
        out.push((id, controls));
    }
    out
}

/// Retain the repeated model-space centre beside each named radius.
fn variable_radius_points(b: &[u8], start: usize, end: usize, radii: &[(String, f64)]) -> Vec<(String, [f64; 3])> {
    let end = end.min(b.len());
    let mut out = Vec::new();
    for (name, radius) in radii {
        if name.is_empty() || name.encode_utf16().count() > 255 { return Vec::new() }
        let mut tag = vec![0xff, 0xfe, 0xff, name.encode_utf16().count() as u8];
        for c in name.encode_utf16() { tag.extend(c.to_le_bytes()); }
        let mut at = start.min(end);
        let mut points = Vec::new();
        while let Some(i) = find_in(b, &tag, at, end) {
            let p = i + tag.len();
            if p + 101 <= end && b[p + 8..p + 12] == [0xff; 4]
                && b[p + 16..p + 22] == [0xff, 0xfe, 0xff, 0, 0, 0]
            {
                let value = f64_at(b, p + 22);
                let a = [f64_at(b, p + 53), f64_at(b, p + 61), f64_at(b, p + 69)];
                let c = [f64_at(b, p + 77), f64_at(b, p + 85), f64_at(b, p + 93)];
                if value.is_finite() && (value * 1000.0 - radius).abs() <= 1e-8 * radius.abs().max(1.0)
                    && a == c && a.iter().all(|v| v.is_finite() && v.abs() < 100.0)
                { points.push(a); }
            }
            at = i + 1;
        }
        if points.len() != 1 { return Vec::new() }
        out.push((name.clone(), points[0]));
    }
    out
}

/// The edges a fillet rounds: groups of four face references (the two faces that meet there,
/// then the two at its ends). See the Python for how many and how they are told apart. With
/// `grouped`, else from the groups each edge is written in (`edge_groups`).
#[allow(clippy::too_many_arguments)]
fn edge_refs(b: &[u8], recs: &[Record], k: Option<usize>, end: usize, fids: &HashSet<u32>, own: u32, s0: usize, grouped: bool, explicit: bool) -> Vec<[FaceRef; 4]> {
    edge_refs_tagged(b, recs, k, end, fids, own, s0, grouped, explicit, true, false).0
}

/// `edge_refs`, with the references as read where the stream doesn't name the end-face class, for
/// `resolve_end_faces` to tell the end faces apart by what the whole file says of each class tag.
/// `own_faces_first`: look past a list of the fillet's own faces (`selected_edges`); a chamfer has
/// not been seen to list its faces that way.
#[allow(clippy::too_many_arguments)]
fn edge_refs_tagged(b: &[u8], recs: &[Record], k: Option<usize>, end: usize, fids: &HashSet<u32>, own: u32, s0: usize, grouped: bool, explicit: bool, own_faces_first: bool, full_round: bool) -> (Vec<[FaceRef; 4]>, Vec<RawRef>) {
    let (mut raw, mut every): (Vec<RawRef>, Vec<RawRef>) = Default::default();
    let mut i = s0;
    while let Some(m) = face_ref_at(b, end, i) {
        let (tag, fd, v, nxt, at) = m;
        if !fids.contains(&fd) {
            i = at + 1;
            continue;
        }
        every.push(m);
        if fd != own {
            raw.push((tag, fd, v, nxt, at));
        }
        i = at + 20;
    }
    // its own faces: read at every occurrence of its id
    let first = raw.first().map_or(end, |r| r.4);
    let key = own.to_le_bytes();
    let mut own_faces: Vec<u32> = Vec::new();
    let mut j = s0;
    while let Some(at) = find_in(b, &key, j, first) {
        if at + 12 > b.len() {
            break;
        }
        if at >= 4 && b[at - 3] & 0x80 != 0 {
            own_faces.push(u32_at(b, at + 8));
        }
        j = at + 1;
    }
    if let Some(p) = own_faces.iter().position(|&v| v == 1) {
        own_faces.drain(..p);
    }
    let mut n_faces = 0;
    for (n, &v) in own_faces.iter().enumerate() {
        if v != n as u32 + 1 {
            break;
        }
        n_faces = n + 1;
    }
    let refs: Vec<RawRef> = if n_faces > 0 && raw.len() >= 4 * n_faces {
        raw[..4 * n_faces].to_vec()
    } else if let Some(k) = k {
        let (mut stop, mut started) = (end, false);
        for x in &recs[k + 1..] {
            if x.offset >= end {
                break;
            }
            let ref_rec = x.cls.ends_with("IdRep_c") || x.cls == "moFR_c" || x.cls == "moEdgeRef_c";
            if RESULT.contains(&x.cls.as_str()) || (started && !ref_rec) {
                stop = x.offset;
                break;
            }
            started = started || ref_rec;
        }
        raw.iter().filter(|r| r.4 < stop).copied().collect()
    } else {
        vec![]
    };
    let tags = class_tags(recs);
    let refs = match k {
        Some(k) if refs.is_empty() || refs.len() % 4 != 0 => five_ref_edges(recs, k, end, &raw, &tags).unwrap_or(refs),
        _ => refs,
    };
    // (from every reference up to its result: a reference record of another kind can end the
    // run read above before its edges)
    let mut refs = if refs.len() % 4 != 0 {
        let upto = k.and_then(|k| recs[k + 1..].iter().take_while(|x| x.offset < end).find(|x| RESULT.contains(&x.cls.as_str())).map(|x| x.offset)).unwrap_or(end);
        let all: Vec<RawRef> = raw.iter().filter(|r| r.4 < upto).cloned().collect();
        trailing_edges(&all).unwrap_or(refs)
    } else {
        refs
    };
    if grouped && (refs.is_empty() || refs.len() % 4 != 0) {
        // else the groups each edge is written in
        refs = edge_groups(b, &raw, s0, end);
    }
    let mut selected = if grouped && own_faces_first { selected_edges(b, &every, &refs) } else { vec![] };
    if refs.len() % 4 == 0 && selected.len() < refs.len() {
        // (never fewer edges than the reading it replaces: a list that breaks off early isn't the
        // whole selection)
        selected.clear();
    }
    if grouped && explicit {
        let groups = edge_groups(b, &raw, s0, end);
        if !groups.is_empty() { refs = groups; }
    }
    if !selected.is_empty() {
        refs = selected;
    }
    if full_round {
        refs = full_round_refs(b, &every);
    }
    if refs.is_empty() || refs.len() % 4 != 0 {
        return (vec![], vec![]);
    }
    // which class tag is the end face: by name where this stream defines the class, else the tag
    // whose references are all 0 or 1
    let tags = class_tags(recs);
    let mut named = end_face_tags(&refs, &tags);
    let unnamed = named.is_empty();
    if unnamed {
        let all: HashSet<u16> = refs.iter().map(|r| r.0).collect();
        let big: HashSet<u16> = refs.iter().filter(|r| r.2 > 1).map(|r| r.0).collect();
        let small: HashSet<u16> = all.difference(&big).copied().collect();
        named = if small.len() == 1 { small } else { refs.iter().filter(|r| r.2 <= 1 && r.3 < 16).map(|r| r.0).collect() };
    }
    let regional = region_end_tags(refs.iter(), Some(&tags));
    let faces: Vec<FaceRef> = refs.iter()
        .map(|r| FaceRef { side: !(named.contains(&r.0) || regional.contains(&r.0) && r.2 <= 1), fid: r.1, v: r.2 }).collect();
    let groups = faces.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();
    (groups, if unnamed { refs } else { vec![] })
}

const GROUP_HEAD: [u8; 8] = [4, 0, 0, 0, 0, 2, 0, 0];

/// How far before its first reference a list of faces starts: `<n> 00 00 00 00 <02 or 03> 00 00`,
/// n 4 for an edge, more for a face with its borders.
const LIST_HEAD_AT: usize = 30;

/// The selected edges, where the references read as the selection (`refs`) are in truth the
/// borders of the fillet's own faces, which it can list first; the edges follow, each a list of
/// exactly four, up to the first one repeated or the next list of a face (see the Python).
fn selected_edges(b: &[u8], every: &[RawRef], refs: &[RawRef]) -> Vec<RawRef> {
    let mut lists: Vec<(Option<bool>, Vec<RawRef>)> = Vec::new(); // (is an edge, its references)
    for r in every {
        if lists.last().is_none_or(|(_, g)| r.4 - g[g.len() - 1].4 > 40) {
            let head = r.4.checked_sub(LIST_HEAD_AT).map(|at| &b[at..at + 8]);
            let edge = head.filter(|h| h[0] >= 4 && h[1..5] == [0; 4] && matches!(h[5], 2 | 3) && h[6..] == [0; 2]).map(|h| h[0] == 4);
            lists.push((edge, vec![]));
        }
        if let Some((_, g)) = lists.last_mut() {
            g.push(*r);
        }
    }
    let around: HashSet<usize> = lists.iter().filter(|(edge, _)| *edge == Some(false)).flat_map(|(_, g)| g.iter().map(|r| r.4)).collect();
    if !refs.iter().any(|r| around.contains(&r.4)) {
        return vec![];
    }
    let (mut out, mut seen): (Vec<RawRef>, HashSet<Vec<(u16, u32, u32)>>) = Default::default();
    for (edge, g) in &lists {
        let Some(edge) = *edge else { continue };
        if !edge && out.is_empty() {
            continue;
        }
        let key: Vec<_> = g.iter().map(|r| (r.0, r.1, r.2)).collect();
        if !edge || seen.contains(&key) {
            break;
        }
        // (a number no sketch entity has: a face named another way, not read)
        if g.len() != 4 || g.iter().any(|r| r.2 >= 0x8000) {
            return vec![];
        }
        seen.insert(key);
        out.extend(g.iter().copied());
    }
    out
}

/// The two edges a full round takes away, each as four references like any fillet's edge. Such a
/// fillet has no size: it lists three faces, one side, the other side and the face between them
/// that it replaces, each headed by how many words of it follow (`06 00 00 00 00 03 00 00`) and
/// then the faces around it in order. Empty where there are not exactly three such lists, or the
/// third does not border both others.
fn full_round_refs(b: &[u8], every: &[RawRef]) -> Vec<RawRef> {
    let mut lists: Vec<&[RawRef]> = Vec::new();
    for (n, r) in every.iter().enumerate() {
        let Some(h) = r.4.checked_sub(LIST_HEAD_AT).map(|at| &b[at..at + 8]) else { continue };
        if h[0] < 4 || h[1..] != [0, 0, 0, 0, 3, 0, 0] {
            continue;
        }
        let Some(g) = every.get(n..n + h[0] as usize - 1).filter(|g| g.len() >= 5 && g.windows(2).all(|w| w[1].4 - w[0].4 <= 72)) else { return vec![] };
        lists.push(g);
    }
    let [one, two, last] = lists[..] else { return vec![] };
    let face = |r: &RawRef| (r.0, r.1, r.2);
    let (middle, around) = (last[0], &last[1..]);
    let mut out = Vec::new();
    for side in [one[0], two[0]] {
        let at: Vec<usize> = (0..around.len()).filter(|&n| face(&around[n]) == face(&side)).collect();
        let [at] = at[..] else { return vec![] };
        out.extend([middle, side, around[(at + around.len() - 1) % around.len()], around[(at + 1) % around.len()]]);
    }
    if face(&one[0]) == face(&two[0]) { vec![] } else { out }
}

/// A fillet's or chamfer's edges where its own faces aren't numbered 1…N in order: each edge a
/// group headed `04 00 00 00 00 02 00 00`, a u32 and 16 bytes, then its four face references.
/// The first starts within 40 bytes after the 8-byte header, the rest at varying intervals (up to
/// 72 bytes). A header-shaped run inside a reference is skipped (see the Python).
fn edge_groups(b: &[u8], raw: &[RawRef], s0: usize, end: usize) -> Vec<RawRef> {
    let mut out: Vec<RawRef> = Vec::new();
    let mut j = find_in(b, &GROUP_HEAD, s0, end);
    while let Some(at) = j {
        let inside: Vec<RawRef> = raw.iter().filter(|r| r.4 > at).take(4).copied().collect();
        if inside.first().is_none_or(|r| !(9..=48).contains(&(r.4 - at))) {
            j = find_in(b, &GROUP_HEAD, at + 1, end);
            continue;
        }
        if inside.len() < 4 || inside.windows(2).any(|w| w[1].4 - w[0].4 > 72) {
            return vec![];
        }
        let key: Vec<(u16, u32, u32, u32)> = inside.iter().map(|r| (r.0, r.1, r.2, r.3)).collect();
        let repeated = out.chunks(4).any(|c| c.iter().map(|r| (r.0, r.1, r.2, r.3)).collect::<Vec<_>>() == key);
        if !repeated {
            out.extend(inside.iter().copied());
        }
        j = find_in(b, &GROUP_HEAD, inside[3].4 + 20, end);
    }
    out
}

/// A newer edge-flange layout writes one face reference four times, with its local edge indices
/// in the final word. The four-reference groups are repeated in the record; `edge_groups` keeps
/// one copy. Retain this layout only when every reference names the same face and every trailing
/// index is distinct and small enough to be a local edge number.
fn single_face_edge_groups(b: &[u8], start: usize, end: usize, fids: &HashSet<u32>, own: u32) -> Vec<(FaceRef, Vec<u32>)> {
    let mut raw = Vec::new();
    let mut at = start;
    while let Some(r) = face_ref_at(b, end, at) {
        at = r.4 + 24;
        if fids.contains(&r.1) && r.1 != own { raw.push(r); }
    }
    let groups = edge_groups(b, &raw, start, end);
    let mut out: Vec<(FaceRef, Vec<u32>)> = Vec::new();
    for group in groups.chunks_exact(4) {
        let first = group[0];
        let same_face = group.iter().all(|r| r.0 == first.0 && r.1 == first.1 && r.2 == first.2);
        let mut sorted: Vec<u32> = group.iter().map(|r| r.3).collect();
        sorted.sort_unstable();
        if !same_face || !sorted.iter().all(|&i| (1..=4096).contains(&i)) || sorted.windows(2).any(|w| w[0] == w[1]) {
            continue;
        }
        let face = FaceRef { side: first.2 > 1 || first.3 >= 16, fid: first.1, v: first.2 };
        let indices: Vec<u32> = group.iter().map(|r| r.3).collect();
        if !out.iter().any(|(f, ids)| *f == face && *ids == indices) {
            out.push((face, indices));
        }
    }
    out
}

/// A hem's selected open edge: one side face followed by its two distinct end faces.
fn hem_edge_refs(b: &[u8], start: usize, end: usize, fids: &HashSet<u32>, own: u32) -> Option<(FaceRef, [FaceRef; 2])> {
    let mut raw = Vec::new();
    let mut at = start;
    while let Some(r) = face_ref_at(b, end, at) {
        at = r.4 + 24;
        if fids.contains(&r.1) && r.1 != own { raw.push(r); }
    }
    let [face, a, c] = raw.as_slice() else { return None };
    if face.1 != a.1 || face.1 != c.1 || face.2 == a.2 || face.2 == c.2 || a.2 == c.2
        || face.0 == a.0 || face.0 == c.0 || a.0 != c.0 || raw.iter().any(|r| r.3 >= 16)
    { return None; }
    Some((
        FaceRef { side: false, fid: face.1, v: face.2 },
        [FaceRef { side: false, fid: a.1, v: a.2 }, FaceRef { side: false, fid: c.1, v: c.2 }],
    ))
}

/// The edges at the end of a fillet's references that don't come in fours (groups naming its own
/// faces first, seen where the reference classes aren't defined in the stream): the last groups
/// of four that read as an edge, two faces then two end faces (the tag whose references are all
/// 0 or 1, the only one).
fn trailing_edges(refs: &[RawRef]) -> Option<Vec<RawRef>> {
    let tags: HashSet<u16> = refs.iter().map(|r| r.0).collect();
    let small: Vec<u16> = tags.iter().filter(|t| refs.iter().filter(|r| r.0 == **t).all(|r| r.2 <= 1)).copied().collect();
    let [end_tag] = small[..] else { return None };
    let is_end = |r: &RawRef| r.0 == end_tag;
    let mut i = refs.len();
    while i >= 4 {
        let g = &refs[i - 4..i];
        if !(!is_end(&g[0]) && !is_end(&g[1]) && is_end(&g[2]) && is_end(&g[3]) && g[2].1 == g[3].1 && g[2].2 != g[3].2) {
            break;
        }
        i -= 4;
    }
    // (a face named by a number no sketch entity has: not an edge read right)
    (i < refs.len() && refs[i..].iter().all(|r| r.2 < 4096)).then(|| refs[i..].to_vec())
}

/// Edges written five references each, one `moFaceRef_c` record before each: a face, the end
/// face at one end (`moEndFaceSurfIdRep_c`), the other face, the end face at the other end, and
/// a fifth (another face beside it, seen where a cut's face is named by three faces meeting,
/// `moFromSktEnt3IntSurfIdRep_c`). As the four of `edge_refs`: the two faces, then the two ends.
fn five_ref_edges(recs: &[Record], k: usize, end: usize, raw: &[RawRef], tags: &Tags) -> Option<Vec<RawRef>> {
    let mut marks: Vec<usize> = Vec::new();
    let mut stop = end;
    for x in &recs[k + 1..] {
        if x.offset >= end {
            break;
        }
        if RESULT.contains(&x.cls.as_str()) {
            stop = x.offset;
            break;
        }
        if x.cls == "moFaceRef_c" {
            marks.push(x.offset);
        }
    }
    if marks.is_empty() {
        return None;
    }
    let is_end = |r: &RawRef| tags.get(&(r.0 as u32)).is_some_and(|c| c == "moEndFaceSurfIdRep_c");
    let mut out = Vec::new();
    for (i, &m) in marks.iter().enumerate() {
        let hi = marks.get(i + 1).copied().unwrap_or(stop);
        let g: Vec<&RawRef> = raw.iter().filter(|r| m < r.4 && r.4 < hi).collect();
        let ends_ok = g.len() == 5 && is_end(g[1]) && is_end(g[3]) && !is_end(g[0]) && !is_end(g[2]) && g[1].1 == g[3].1 && g[1].2 != g[3].2;
        if !ends_ok {
            return None;
        }
        out.extend([*g[0], *g[2], *g[1], *g[3]]);
    }
    Some(out)
}

/// A draft's faces, in the order it names them (its neutral face first): each a group of face
/// references, the face named by the first (the sketch entity that swept it), its neighbours after.
fn draft_faces(b: &[u8], recs: &[Record], tags: &Tags, k: Option<usize>, end: usize, fids: &HashSet<u32>, own: u32) -> Vec<FaceRef> {
    const REFS: [&str; 4] = ["moFaceRef_c", "moFromSktEntSurfIdRep_c", "moEndFaceSurfIdRep_c", "moFR_c"];
    let Some(k) = k else { return vec![] };
    let mut out = Vec::new();
    for j in k + 1..recs.len() {
        let x = &recs[j];
        if x.offset >= end {
            break;
        }
        if x.cls != "moFaceRef_c" || REFS.contains(&recs[j - 1].cls.as_str()) {
            continue;
        }
        let Some((tag, fd, v, _nxt, _at)) = face_ref_at(b, end, x.offset) else { continue };
        if !fids.contains(&fd) || fd == own {
            continue;
        }
        let side = tags.get(&(tag as u32)).is_none_or(|c| c != "moEndFaceSurfIdRep_c");
        out.push(FaceRef { side, fid: fd, v });
    }
    out
}

/// An extrude's depth: the value of its first length parameter, or else of its first distance
/// dimension (`ParallelPlaneDistanceDim_c`).
/// The copies a pattern leaves out ("instances to skip"), as their steps along its first and second
/// direction (-1 where a circular pattern has none): records of a class `mo…PatternItemId_c` in the
/// pattern's own records, each two 32-bit steps and nine zero bytes, the next one's tag after it.
fn skipped_copies(b: &[u8], recs: &[Record], from: usize, end: usize) -> Vec<[i64; 2]> {
    let end = end.min(b.len());
    let mut out: Vec<[i64; 2]> = Vec::new();
    let mut done = from;
    for r in recs.iter().filter(|r| r.offset >= from && r.offset < end && r.cls.ends_with("PatternItemId_c")) {
        if r.offset < done {
            continue;
        }
        // (the record that brings in the class has its name after the tag: ff ff, schema, length)
        let mut p = if r.new_class { r.offset + 6 + u16_at(b, r.offset + 4) as usize } else { r.offset + 2 };
        let mut tag: Option<u16> = None;
        while p + 19 <= end {
            let (i, j) = (u32_at(b, p) as i32 as i64, u32_at(b, p + 4) as i32 as i64);
            if !(0..1000).contains(&i) || !(-1..1000).contains(&j) || b[p + 8..p + 17].iter().any(|&x| x != 0) {
                break;
            }
            if !out.contains(&[i, j]) {
                out.push([i, j]);
            }
            p += 17;
            let t = u16_at(b, p);
            if t & 0x8000 == 0 || tag.is_some_and(|x| x != t) {
                break;
            }
            tag = Some(t);
            p += 2;
        }
        done = p;
    }
    out
}

fn depth(b: &[u8], recs: &[Record], k: usize, end: usize) -> Option<f64> {
    let inside: Vec<&Record> = recs[k + 1..].iter().filter(|r| r.offset < end).collect();
    for cls in ["moLengthParameter_c", "ParallelPlaneDistanceDim_c"] {
        if let Some(r) = inside.iter().find(|r| r.cls == cls) {
            if let Some(v) = param_value(b, data_start(b, r)) {
                if 1e-7 < v.abs() && v.abs() < 100.0 {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// The exact value in a named extrusion length parameter, converted from metres to mm.
fn length_parameter_mm(b: &[u8], recs: &[Record], feature: usize, end: usize, name: &str) -> Option<f64> {
    recs.iter()
        .filter(|r| r.offset > feature && r.offset < end && r.cls == "moLengthParameter_c")
        .find(|r| planes::name(b, r).as_deref() == Some(name))
        .and_then(|r| param_value(b, data_start(b, r)))
        .map(|m| m * 1000.0)
}

/// KeyWords lists a D1 and a D2 of one value for the extrusion: two directions as deep.
fn equal_sides(kw: &str, nm: &str) -> bool {
    let Some(dims) = kw_element(kw, nm).map(|i| kw_dims(&i)) else { return false };
    let value = |tag: &str| dims.iter().find(|d| d.0 == tag).map(|d| d.1.as_str());
    value("D1").is_some_and(|d| value("D2") == Some(d) && shown_number(d).is_some_and(|(v, _)| v > 0.0))
}

/// The sides of a two-direction extrude, read from its length parameters: each record of
/// feature-depth size keeps its depth twice - unsigned where `param_value` reads it, and signed
/// in the band of bytes after it. Two distinct names whose signed echoes oppose are the both-ways signal:
/// the file stores one direction per record, with that direction's depth. Value equality is not
/// the rule - this part's two depths merely coincide (a thin extrude's D5 wall can equal its D1
/// depth, and a sketch's own dimensions carry signed copies in the same band) - and the small
/// integer sitting at the band's start is the record's own number, not a side marker. Returns
/// [(name, sign, mm)]; empty when the feature is one-directional or the echoes do not oppose.
/// Mirrors sw2sc/features.py::_depth_sides.
fn depth_sides(b: &[u8], recs: &[Record], k: usize, end: usize) -> Vec<(String, i32, f64)> {
    let mut sides: IndexMap<String, (i32, f64)> = IndexMap::new();
    for j in k + 1..recs.len() {
        let r = &recs[j];
        if r.offset >= end {
            break;
        }
        if r.cls != "moLengthParameter_c" {
            continue;
        }
        let s = data_start(b, r);
        let mut nxt = j + 1;
        while nxt < recs.len() && recs[nxt].offset <= s {
            nxt += 1;
        }
        let blob_end = recs.get(nxt).map(|rj| rj.offset).unwrap_or(b.len()).min(b.len());
        if blob_end.saturating_sub(s) < 500 {
            continue; // a sketch's dimension records are far smaller than a depth's
        }
        let (Some(nm), Some(v)) = (planes::name(b, r), param_value(b, s)) else {
            continue;
        };
        if !(1e-7 < v.abs() && v.abs() < 100.0) {
            continue;
        }
        let mut sign = 0i32;
        let hi = (s + 112).min(blob_end.saturating_sub(8));
        let mut i = s + 64;
        while i < hi && i + 8 <= b.len() {
            let d = f64::from_le_bytes(b[i..i + 8].try_into().unwrap());
            if d != 0.0 && (d.abs() - v.abs()).abs() <= 1e-9 * v.abs() {
                sign = if d > 0.0 { 1 } else { -1 };
                break;
            }
            i += 1;
        }
        if sign != 0 {
            sides.entry(nm).or_insert_with(|| (sign, v.abs() * 1000.0));
        }
    }
    if sides.len() < 2 {
        return vec![];
    }
    let mut signs: Vec<i32> = sides.values().map(|(sg, _)| *sg).collect();
    signs.sort_unstable();
    signs.dedup();
    if signs.len() != 2 {
        return vec![]; // both directions must be present
    }
    sides.into_iter().map(|(nm, (sg, mm))| (nm, sg, mm)).collect()
}

/// An extrude's `moEndSpec_c` type: the u32 sixteen bytes into the object. The fixed object
/// prefix and small enum reject drifted records that only carry the estimated class tag.
fn raw_end_specs(b: &[u8], start: usize, end: usize) -> Vec<(u16, u32)> {
    let end = end.min(b.len());
    let mut out = Vec::new();
    if start >= end || end - start < 34 { return out }
    for p in start + 2..=end - 32 {
        if b[p..p+4] != [0, 0, 1, 0] || b[p+4..p+16] != [0; 12]
            || b[p+24..p+28] != [0; 4] || b[p+28..p+32] != [1, 0, 0, 1] { continue }
        let tag = u16_at(b, p-2);
        let (value, previous) = (u32_at(b, p+16), u32_at(b, p+20));
        if tag & 0x8000 != 0 && tag != 0xffff && matches!(value, 1 | 2) && previous == value - 1 {
            out.push((tag, value));
        }
    }
    out
}

/// A chamfer's size beside its distance D1: (its angle D2, None, "D3") or (None, its second
/// distance, that one's dimension: D3, or D2). 45 degrees where it has neither.
/// What [`Feature::chamfer_dim2`] says of a chamfer given as a distance and a recorded angle.
pub(crate) const ANGLE_RECORDED: &str = "angle";

fn chamfer_second(b: &[u8], recs: &[Record], start: usize, end: usize) -> (Option<f64>, Option<f64>, &'static str) {
    let find = |dim: u8| find_in(b, &[0xff, 0xfe, 0xff, 0x02, b'D', 0, dim, 0], start, end);
    let at = find(b'2');
    let second = at.and_then(|j| param_value(b, j));
    let owner = at.and_then(|j| recs.iter().filter(|x| x.offset <= j).next_back());
    if let Some(a) = second.filter(|a| owner.is_some_and(|o| o.cls == "moAngleParameter_c") || (0.1 < *a && *a < std::f64::consts::PI)) {
        return (Some(py_round(a.to_degrees(), 6)), None, ANGLE_RECORDED);
    }
    for (distance, dim) in [(second, "D2"), (find(b'3').and_then(|j| param_value(b, j)), "D3")] {
        if let Some(d) = distance.filter(|d| 1e-7 < *d && *d < 10.0) {
            return (None, Some(d * 1000.0), dim);
        }
    }
    (Some(45.0), None, "D3")
}

#[cfg(test)]
mod raw_end_spec_tests {
    use super::*;

    #[test]
    fn requires_complete_tagged_layout_and_matching_previous_value() {
        let mut b = vec![0x12, 0x80, 0, 0, 1, 0];
        b.extend([0; 12]);
        b.extend(2u32.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend([0, 0, 0, 0, 1, 0, 0, 1]);
        assert_eq!(raw_end_specs(&b, 0, b.len()), vec![(0x8012, 2)]);
        assert!(raw_end_specs(&b, 0, b.len()-1).is_empty());
        b[22] = 0;
        assert!(raw_end_specs(&b, 0, b.len()).is_empty());
    }

    #[test]
    fn named_length_parameter_is_read_in_millimetres() {
        let mut b = vec![0];
        let raw_metres = 0.00037f64;
        let offset = b.len();
        b.extend([0xff, 0xff, 1, 0, 0, 0]);
        b.extend([0x12, 0x80, 0xff, 0xfe, 0xff, 3, b'D', 0, b'1', 0, b'9', 0]);
        b.extend([0; 8]);
        b.extend([0xff; 4]);
        b.extend([0; 6]);
        b.extend(raw_metres.to_le_bytes());
        let recs = [Record { offset, number: 1, cls: "moLengthParameter_c".into(), new_class: true }];
        let value = length_parameter_mm(&b, &recs, 0, b.len(), "D19").unwrap();
        assert!((value - raw_metres * 1000.0).abs() < 1e-12);
        assert!(length_parameter_mm(&b, &recs, 0, b.len(), "D1").is_none());
    }
}

fn end_type(b: &[u8], recs: &[Record], k: usize, end: usize) -> Option<u32> {
    for r in &recs[k + 1..] {
        if r.offset >= end {
            break;
        }
        if r.cls != "moEndSpec_c" {
            continue;
        }
        let s = data_start(b, r);
        if s + 20 > end || b[s..s + 2] != [0, 0] || !matches!(&b[s + 2..s + 4], [0, 0] | [1, 0]) {
            continue;
        }
        let value = u32_at(b, s + 16);
        if value < 16 {
            return Some(value);
        }
    }
    // A shifted class number can hide a reused end-spec object. Require the
    // fixed layout and tag in a second, separately named extrusion as well.
    let extrude = |c: &str| matches!(c, BOSS | CUT | "moCut_c" | "moBoss_c");
    if !extrude(&recs[k].cls) { return None }
    let mine = raw_end_specs(b, recs[k].offset, end);
    if mine.len() != 1 { return None }
    let (tag, value) = mine[0];
    for (j, r) in recs.iter().enumerate() {
        if j == k || !extrude(&r.cls) || planes::name(b, r).is_none() { continue }
        let stop = recs[j+1..].iter().find(|q| is_feature_class(&q.cls) && planes::name(b, q).is_some())
            .map_or(b.len(), |q| q.offset);
        let other = raw_end_specs(b, r.offset, stop);
        if other.len() == 1 && other[0].0 == tag { return Some(value) }
    }
    None
}

/// Read the feature id in a split's profile wrapper, within its own record range.
/// Other wrapper layouts remain unresolved until their references are confirmed.
/// The first valid face in a split's face wrapper names the selected face.
/// Further references in the wrapper describe adjacent faces.
fn split_face_ref(b: &[u8], recs: &[Record], k: usize, end: usize, feats: &[Feature]) -> (bool, Option<FaceRef>) {
    let mut present = false;
    let mut refs: Vec<(bool, u32, u32)> = Vec::new();
    for r in &recs[k + 1..] {
        if r.offset >= end { break; }
        if r.cls != "moSingleFaceRef_w" { continue; }
        present = true;
        let p = data_start(b, r);
        let hi = end.min(p + 256);
        let mut at = p;
        let mut found = None;
        while let Some((_tag, fid, v, nxt, pos)) = face_ref_at(b, hi, at) {
            at = pos + 24;
            if fid == 0 || v >= 65536 { continue; }
            if feats.iter().filter(|f| f.fid == fid && !matches!(f.kind.as_str(), "sketch" | "tbd" | "absorbed")).count() != 1 {
                return (true, None);
            }
            found = Some((!((v == 0 || v == 1) && (nxt < 16 || nxt == 100000)), fid, v));
            break;
        }
        let Some(face) = found else { return (true, None) };
        refs.push(face);
    }
    if !present || refs.iter().any(|f| *f != refs[0]) { return (present, None); }
    let (side, fid, v) = refs[0];
    (true, Some(FaceRef { side, fid, v }))
}

fn split_whole_profile(recs: &[Record], k: usize, end: usize) -> bool {
    let records: Vec<_> = recs[k + 1..].iter().take_while(|r| r.offset < end)
        .filter(|r| !r.cls.starts_with("pre")).collect();
    let profiles: Vec<_> = records.iter().enumerate().filter_map(|(i, r)| (r.cls == "moCompProfile_c").then_some(i)).collect();
    if profiles.len() != 1 || profiles[0] == 0 || records[profiles[0]-1].cls != "moGeneralCurveRef_w"
        || records.iter().filter(|r| r.cls == "moGeneralCurveRef_w").count() != 1 { return false; }
    !records.iter().any(|r| (r.cls.ends_with("Ref_w") || r.cls.ends_with("Ref_c")) && r.cls != "moGeneralCurveRef_w")
}

fn split_profile(b: &[u8], recs: &[Record], k: usize, end: usize, feats: &[Feature]) -> (bool, Option<String>) {
    let mut present = false;
    let mut refs = Vec::new();
    for r in &recs[k + 1..] {
        if r.offset >= end { break; }
        if r.cls != "moCompProfile_c" { continue; }
        present = true;
        let p = data_start(b, r);
        if p + 4 > end || end > b.len() { return (true, None); }
        if b[p + 1] & 0x80 == 0 || b[p + 2..p + 4] != [2, 0] { return (true, None); }
        if p + 89 > end { return (true, None); }
        // Older files have no marker: the sketch ID follows 16 bytes of 0xFF and 16 zeros.
        let older = b[p + 45..p + 61].iter().all(|&v| v == 0xff) && b[p + 61..p + 77].iter().all(|&v| v == 0);
        let fid = match u32_at(b, p + 81) {
            18000 => u32_at(b, p + 85),
            _ if older => u32_at(b, p + 77),
            _ => return (true, None),
        };
        if fid == 0 { return (true, None); }
        refs.push(fid);
    }
    if !present { return (false, None); }
    if refs.iter().any(|id| *id != refs[0]) { return (true, None); }
    let matches: Vec<_> = feats.iter().filter(|f| f.kind == "sketch" && f.fid == refs[0]
        && f.sketch.as_ref().is_some_and(|s| !split_curve_ids(s).is_empty())).collect();
    (true, (matches.len() == 1).then(|| matches[0].name.clone()))
}

fn straight_pattern_path(b: &[u8], start: usize, end: usize, feats: &[Feature]) -> Option<String> {
    referenced_sketch(b, start, end, feats, |sk| !sk.used && straight_pattern_line(sk).is_some())
}

/// The sketch of lines and arcs a curve pattern's record refers to, where its path isn't one
/// straight line.
fn curved_pattern_path(b: &[u8], start: usize, end: usize, feats: &[Feature]) -> Option<String> {
    referenced_sketch(b, start, end, feats, |sk| !sk.arcs.is_empty() && sk.circles.is_empty())
}

/// The one sketch among those `fits` that the record refers to as a curve.
fn referenced_sketch(b: &[u8], start: usize, end: usize, feats: &[Feature], fits: impl Fn(&Sketch) -> bool) -> Option<String> {
    let mut found = Vec::new();
    for f in feats {
        let Some(sk) = &f.sketch else { continue };
        if f.kind != "sketch" || f.fid == 0 || !fits(sk) {
            continue;
        }
        // The curve-profile reference has a class tag, version 2, 39 zero
        // bytes and the sketch ID. An ID elsewhere need not be the path.
        if b[start..end].windows(49).any(|w| {
            let tag = u16::from_le_bytes([w[0], w[1]]);
            tag & 0x8000 != 0 && tag != 0xffff && w[2..6] == [2, 0, 0, 0]
                && w[6..45].iter().all(|&v| v == 0) && w[45..49] == f.fid.to_le_bytes()
        }) {
            found.push(f.name.clone());
        }
    }
    (found.len() == 1).then(|| found.remove(0))
}

/// Completes sketch-driven feature patterns after the shared feature-list alignment has resolved
/// their seeds. Both the point sketch and the one-point seed profile must be uniquely identified.
fn resolve_sketch_patterns(feats: &mut [Feature]) {
    let indices: Vec<usize> = feats.iter().enumerate()
        .filter(|(_, f)| f.cls == "moSketchPattern_c" && f.kind == "pattern")
        .map(|(i, _)| i).collect();
    for i in indices {
        if feats[i].pattern.get("skip").and_then(Value::as_array).is_some_and(|skip| !skip.is_empty()) {
            feats[i].kind = "tbd".into();
            feats[i].reason = "sketch pattern's skipped instances are not read".into();
            continue;
        }
        let sketch_name = feats[i].pattern.get("grid_sketch").and_then(Value::as_str).map(str::to_string);
        let sources = feats[i].sources.clone();
        let grid = (|| {
            let sketch_name = sketch_name?;
            if sources.len() != 1 {
                return None;
            }
            let seed_feature = feats.iter().find(|f| f.name == sources[0] && f.kind != "tbd")?;
            let seed_sketch_name = seed_feature.profile.as_deref()?;
            let seed_sketch = feats.iter().find(|f| f.kind == "sketch" && f.name == seed_sketch_name)?.sketch.as_ref()?;
            let seed_points: Vec<(f64, f64)> = seed_sketch.points.values().copied().collect();
            let seed = super::patterns::sole_point(&seed_points)?;
            let point_sketch = feats.iter().find(|f| f.kind == "sketch" && f.name == sketch_name)?.sketch.as_ref()?;
            let points: Vec<(f64, f64)> = point_sketch.points.values().copied().collect();
            let grid = super::patterns::sketch_grid(&points, seed)?;
            Some((sketch_name, grid))
        })();
        if let Some((sketch_name, grid)) = grid {
            let f = &mut feats[i];
            f.pattern.insert("grid_sketch".into(), json!(sketch_name));
            f.pattern.insert("dir1_local".into(), json!(grid.dir1));
            f.pattern.insert("count1".into(), json!(grid.count1));
            f.pattern.insert("spacing1".into(), json!(grid.spacing1_mm));
            f.pattern.insert("dir2_local".into(), json!(grid.dir2));
            f.pattern.insert("count2".into(), json!(grid.count2));
            f.pattern.insert("spacing2".into(), json!(grid.spacing2_mm));
        } else {
            feats[i].kind = "tbd".into();
            feats[i].reason = "sketch pattern's source, reference sketch or complete point grid not read".into();
        }
    }
}

fn first_face(b: &[u8], from: usize, end: usize, fids: &HashSet<u32>, own: u32) -> Option<FaceRef> {
    let hi = end.min(from + 2000);
    let mut i = from;
    while let Some((_t, fd, v, nxt, at)) = face_ref_at(b, hi, i) {
        // (Python's finditer: the next match starts after this one ends)
        i = at + 24;
        if fids.contains(&fd) && fd != own {
            return Some(FaceRef { side: !(v <= 1 && (nxt < 16 || nxt == 100_000)), fid: fd, v });
        }
    }
    None
}

fn add_got(sk: &mut Sketch, got: Option<Got>, how: &str, first: bool) {
    match got {
        Some(Got::One(f)) => sk.add_plane(&f, how, first),
        Some(Got::Many(v)) => sk.add_planes(&v, how, first),
        None => {}
    }
}

/// A sheet metal rule's values as the document's sheet settings take them, where all three are
/// read (thickness and bend radius not 0).
fn rule_data(f: &Feature) -> Option<SheetRuleData> {
    match (f.thin_mm, f.radius_mm, f.k_factor) {
        (Some(t), Some(r), Some(k)) if t != 0.0 && r != 0.0 => Some(SheetRuleData { thickness: t, bend_radius: r, k_factor: k }),
        _ => None,
    }
}

fn num_or_null(x: Option<f64>) -> Value {
    x.map_or(Value::Null, |v| json!(v))
}

fn is_fillet_class(cls: &str, saved_type: Option<&str>) -> bool {
    cls == FILLET || (matches!(cls, "edgeRadiusObject_c" | "suObArray") && saved_type == Some("Fillet"))
}

/// Each feature name KeyWords lists, with its type as the document names it (`Fillet1` -> `Fillet`).
fn kw_feature_types(kw: &str) -> HashMap<String, String> {
    Regex::new(r#"<Feature id="\d+" Name="([^"]*)" Type="([^"]*)""#).unwrap().captures_iter(kw).map(|c| (unescape(&c[1]), unescape(&c[2]))).collect()
}

fn no_curves(sk: &Sketch) -> bool {
    sk.lines.is_empty() && sk.arcs.is_empty() && sk.circles.is_empty() && sk.ellipses.is_empty() && sk.conics.is_empty() && sk.splines.is_empty()
}

/// Where each `sgSketch` of a configuration's stream starts. Only the first names its class; the
/// records list doesn't number this stream far enough to know the later ones by their tag, so
/// they're found by their head: the class's tag, a `u32` count, six zero bytes and the first
/// entity's `01 00 00 00 FF FF 07 00` (`1F` in newer files).
fn config_sketch_starts(c: &[u8], recs: &[archive::Record]) -> Vec<usize> {
    let mut at: Vec<usize> = recs.iter().filter(|x| x.cls == "sgSketch").map(|x| x.offset).collect();
    let Some(&first) = at.first() else { return at };
    static HEAD: OnceLock<regex::bytes::Regex> = OnceLock::new();
    let re = HEAD.get_or_init(|| regex::bytes::Regex::new(r"(?s-u)[\x00-\xff][\x80-\xfe]..\x00\x00\x00{6}\x01\x00\x00\x00\xff\xff[\x07\x1f]\x00").unwrap());
    // (their tag is the one the class's own number gives)
    let tag = recs.iter().find(|x| x.offset == first).map(|x| (0x8000 | x.number as u16).to_le_bytes());
    at.extend(re.find_iter(c).map(|m| m.start()).filter(|&o| o > first && tag.is_some_and(|t| c[o..o + 2] == t)));
    at.sort();
    at.dedup();
    at
}

/// A sketch whose curves the feature stream doesn't hold (its record has a chain of points at
/// most): a not-yet-used `sgSketch` in the configuration stream, read up to the next one, whose
/// dimensions agree with KeyWords. Some old configuration records retain extra dimensions, so a
/// unique closest superset of KeyWords' names is allowed after the exact and renamed-name checks.
/// Its name, place and chain stay the feature stream's; its dimensions are the ones written with
/// its curves.
fn config_sketch(c: &[u8], tags: &Tags, at: &[usize], sk: &Sketch, kw_dims: Option<&HashSet<String>>, used: &mut HashSet<usize>, old: bool) -> Option<Sketch> {
    let kw_dims = kw_dims.filter(|d| !d.is_empty())?;
    let read = |i: usize, s: usize| {
        let e = at.get(i + 1).copied().unwrap_or(c.len());
        let mut alt = Sketch::new(&sk.name, sk.offset);
        alt.diameter_names = sk.diameter_names.clone();
        alt.shown = sk.shown.clone();
        alt.shown_unit = sk.shown_unit;
        read_sketch(c, tags, &mut alt, s, e, None, old);
        if std::env::var("SW2SC_TRACE").is_ok() {
            let names = |x: &Sketch| x.dims.iter().map(|d| d.name.clone()).collect::<Vec<_>>();
            eprintln!("config sketch at {s}..{e} for {}: {} points, {} lines, {} arcs, {} circles; dims {:?}; its own {:?}", sk.name, alt.points.len(), alt.lines.len(), alt.arcs.len(), alt.circles.len(), names(&alt), names(sk));
        }
        alt
    };
    let take = |mut alt: Sketch, s: usize, used: &mut HashSet<usize>| {
        used.insert(s);
        alt.end = sk.end;
        alt.chain = sk.chain.clone();
        Some(alt)
    };
    for (i, &s) in at.iter().enumerate().filter(|(_, s)| !used.contains(s)) {
        let alt = read(i, s);
        if no_curves(&alt) || alt.dims.is_empty() || !alt.dims.iter().all(|d| kw_dims.contains(&d.name)) {
            continue;
        }
        return take(alt, s, used);
    }
    // A dimension renamed in SolidWorks (`Depth`) isn't decoded by its new name, and one read under
    // a `D` name may be another's. The one sketch of the stream that writes every name KeyWords
    // lists for this one, a new name among them, is it.
    let renamed = |n: &String| n.strip_prefix('D').is_none_or(|d| d.is_empty() || !d.bytes().all(|x| x.is_ascii_digit()));
    if at.len() >= 2 && kw_dims.iter().any(renamed) {
        let writes = |i: usize, s: usize| {
            let e = at.get(i + 1).copied().unwrap_or(c.len());
            kw_dims.iter().all(|n| {
                let mut key = vec![0xff, 0xfe, 0xff, n.encode_utf16().count() as u8];
                key.extend(n.encode_utf16().flat_map(u16::to_le_bytes));
                find_in(c, &key, s, e).is_some()
            })
        };
        let hits: Vec<(usize, usize)> = at.iter().copied().enumerate().filter(|&(i, s)| !used.contains(&s) && writes(i, s)).collect();
        if let [(i, s)] = hits[..] {
            let alt = read(i, s);
            if !no_curves(&alt) {
                return take(alt, s, used);
            }
        }
    }
    // Old configuration streams may retain a few dimensions no longer listed for the sketch.
    // Use that source only when it contains every current name and has a unique minimum number
    // of extras; a broad or tied superset is too ambiguous to assign.
    let candidates = at.iter().copied().enumerate()
        .filter(|(_, s)| !used.contains(s))
        .map(|(i, s)| (s, read(i, s)))
        .collect();
    let (s, alt) = unique_best_config_sketch(candidates, kw_dims)?;
    take(alt, s, used)
}

fn unique_best_config_sketch(candidates: Vec<(usize, Sketch)>, kw_dims: &HashSet<String>) -> Option<(usize, Sketch)> {
    let mut best: Option<(usize, usize, Sketch)> = None;
    let mut tied = false;
    for (start, candidate) in candidates {
        if no_curves(&candidate) || candidate.dims.is_empty() {
            continue;
        }
        let names: HashSet<String> = candidate.dims.iter().map(|d| d.name.clone()).collect();
        if !kw_dims.iter().all(|name| names.contains(name)) {
            continue;
        }
        let extra = names.difference(kw_dims).count();
        match best {
            None => { best = Some((extra, start, candidate)); tied = false; }
            Some((score, _, _)) if extra < score => { best = Some((extra, start, candidate)); tied = false; }
            Some((score, _, _)) if extra == score => tied = true,
            _ => {}
        }
    }
    if tied { return None; }
    best.map(|(_, start, candidate)| (start, candidate))
}

#[cfg(test)]
mod config_sketch_superset_tests {
    use super::*;

    fn candidate(names: &[&str]) -> Sketch {
        let mut sk = Sketch::new("candidate", 0);
        sk.points.extend([(1, (0.0, 0.0)), (2, (0.01, 0.0))]);
        sk.lines.push((1, 2));
        sk.dims = names.iter().map(|name| Dim { name: (*name).into(), cls: String::new(), value: 0.0, handles: vec![] }).collect();
        sk
    }

    #[test]
    fn chooses_the_unique_closest_dimension_superset() {
        let kw: HashSet<String> = (1..=8).map(|n| format!("D{n}")).collect();
        let narrow = candidate(&["D1", "D2", "D3", "D4", "D5", "D6", "D7", "D8", "D9"]);
        let broad = candidate(&["D1", "D2", "D3", "D4", "D5", "D6", "D7", "D8", "D9", "D10"]);
        let (start, _) = unique_best_config_sketch(vec![(100, broad), (200, narrow)], &kw).unwrap();
        assert_eq!(start, 200);
    }

    #[test]
    fn rejects_missing_or_tied_dimension_supersets() {
        let kw: HashSet<String> = ["D1", "D2", "D3"].into_iter().map(str::to_owned).collect();
        let missing = candidate(&["D1", "D2", "D4"]);
        assert!(unique_best_config_sketch(vec![(100, missing)], &kw).is_none());
        let first = candidate(&["D1", "D2", "D3", "D4"]);
        let second = candidate(&["D1", "D2", "D3", "D5"]);
        assert!(unique_best_config_sketch(vec![(100, first), (200, second)], &kw).is_none());
    }
}

/// An unnamed partition can represent only a single, unmodified import.
fn standalone_import_index(feats: &[Feature]) -> Option<usize> {
    if feats.iter().any(|f| !matches!(f.kind.as_str(), "import" | "sketch" | "plane" | "absorbed")) {
        return None;
    }
    let mut imports = feats.iter().enumerate().filter(|(_, f)| f.kind == "import");
    let (i, f) = imports.next()?;
    (imports.next().is_none() && f.import_body.is_none()).then_some(i)

}

/// The outer option distinguishes an absent helix from incomplete dimensions.
fn helix_dimensions(b: &[u8], start: usize, end: usize, kw: &str) -> Option<Option<(f64, f64)>> {
    if find_in(b, b"moHelix_c", 0, b.len()).is_none() { return None; }
    let mut hits = Vec::new();
    for (_, name, typ) in kw_features(kw) {
        if typ.as_deref() != Some("Helix/Spiral") { continue; }
        let encoded: Vec<u16> = name.encode_utf16().collect();
        if encoded.is_empty() || encoded.len() > 255 { continue; }
        let mut key = vec![0xff, 0xfe, 0xff, encoded.len() as u8];
        for c in encoded { key.extend_from_slice(&c.to_le_bytes()); }
        let mut from = start;
        while let Some(p) = find_in(b, &key, from, end) {
            if p >= start + 2 && b[p-1] & 0x80 != 0 { hits.push(p + key.len()); }
            from = p + key.len();
        }
    }
    if hits.is_empty() { return None; }
    if hits.len() != 1 { return Some(None); }
    let mut vals = Vec::new();
    for digit in [b'3', b'4', b'5'] {
        let key = [0xff, 0xfe, 0xff, 2, b'D', 0, digit, 0];
        let Some(pos) = find_in(b, &key, hits[0], end) else { return Some(None); };
        if find_in(b, &key, pos + key.len(), end).is_some() { return Some(None); }
        let Some(v) = b.get(..end).and_then(|bounded| param_value(bounded, pos))
            .filter(|v| v.is_finite() && *v > 0.0) else { return Some(None); };
        vals.push(v);
    }
    let (height, pitch, turns) = (vals[0], vals[1], vals[2]);
    if turns > 1000.0 || (height - pitch * turns).abs() > 1e-10_f64.max(height * 1e-8) {
        return Some(None);
    }
    Some(Some((pitch * 1000.0, turns)))
}

/// A sweep with a circular profile: its own record lists one dimension, the diameter
/// (name, value as shown).
fn circular_profile(kw: &str, name: &str) -> Option<(String, String)> {
    let inner = kw_feature(kw, name)?;
    let one = Regex::new(r#"^\s*<Dimension Name="([^"]+)">([^<]*)</Dimension>\s*$"#).unwrap();
    let c = one.captures(&inner)?;
    let value = unescape(&c[2]);
    Some((c[1].to_string(), value.strip_prefix("<MOD-DIAM>")?.to_string()))
}

fn helix_circle(sk: &Sketch) -> bool {
    sk.circles.len() == 1 && !sk.construction_circles.contains(&0)
        && sk.points.contains_key(&sk.circles[0].0) && sk.circles[0].1.is_finite() && sk.circles[0].1 > 0.0
        && (0..sk.lines.len()).all(|i| sk.construction.contains(&i))
        && sk.arcs.is_empty() && sk.splines.is_empty() && sk.ellipses.is_empty()
        && sk.conics.is_empty() && sk.spatial_lines.is_empty()
}

/// The part's features in order, or None when the stream can't be numbered.
pub fn read(sw: &SwFile) -> Option<Vec<Feature>> {
    let stream = feature_stream(sw)?;
    let mut out = read_stream(sw, &stream)?;
    // some files keep features in the configuration's own stream, whose numbering the feature
    // stream carries on: read where KeyWords lists a solid feature the feature stream hasn't
    if let Some(config) = stream.strip_suffix("-ResolvedFeatures") {
        let kw = sw.xml("swXmlContents/KeyWords").unwrap_or_default();
        let have: HashSet<&str> = out.iter().map(|f| f.name.as_str()).collect();
        let missing = kw_features(&kw).into_iter().any(|(element, name, kind)| {
            let kind = kind.unwrap_or(element);
            !have.contains(name.as_str()) && ["Revolve", "Cut-Revolve", "Fillet", "Chamfer", "Extrusion", "Cut"].contains(&kind.as_str())
        });
        if missing {
            if let Some(held) = read_stream(sw, config) {
                add_config_features(&mut out, held, &kw);
            }
        }
    }
    let off = toolbox_suppressed(sw, &stream);
    for f in out.iter_mut().filter(|f| off.contains(&f.name)) {
        f.kind = "absorbed".into();
        f.reason = "suppressed in this configuration (the Toolbox part's settings)".into();
    }
    let off = sw.streams.get(&stream).map_or_else(HashSet::new, |b| record_suppressed(b));
    for f in out.iter_mut().filter(|f| off.contains(&(f.fid, f.name.clone()))) {
        f.kind = "absorbed".into();
        f.reason = "suppressed in this configuration".into();
    }
    Some(out)
}

/// The features a configuration's records mark as suppressed, by id and name: after a feature's
/// name come a `u32`, a class tag ending `C0`, the id, and at 30 bytes from the name a byte that
/// is 1 (with seven 0s) where the feature is switched off.
fn record_suppressed(b: &[u8]) -> HashSet<(u32, String)> {
    let mut off = HashSet::new();
    let mut i = 0;
    while let Some(at) = find_in(b, &[0xff, 0xfe, 0xff], i, b.len()) {
        i = at + 3;
        let Some(&len) = b.get(at + 3) else { break };
        let end = at + 4 + 2 * len as usize;
        let Some(rest) = b.get(end..end + 38) else { continue };
        if len > 0 && rest[7] == 0xc0 && rest[30] == 1 && rest[31..38] == [0; 7] {
            let id = u32::from_le_bytes([rest[8], rest[9], rest[10], rest[11]]);
            off.insert((id, super::planes::utf16(&b[at + 4..end])));
        }
    }
    off
}

/// Where a sweep's profile, on the first plane read for it, lies along its path at the end it
/// is drawn at, it would sweep no volume: a plane read for it that crosses the path there goes
/// first.
fn sweep_profiles_across(out: &mut [Feature]) {
    let pairs: Vec<(String, String)> = out.iter()
        .filter(|f| matches!(f.kind.as_str(), "sweep" | "sweepcut") && f.helix.is_none() && f.circle_mm.is_none())
        .filter_map(|f| Some((f.profile.clone()?, f.path.clone()?)))
        .collect();
    for (profile, path) in pairs {
        let Some(ends) = out.iter().find(|f| f.name == path).and_then(|f| f.sketch.as_ref()).map(path_ends) else { continue };
        let Some(sk) = out.iter_mut().find(|f| f.name == profile).and_then(|f| f.sketch.as_mut()) else { continue };
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        // (an end on the plane, and how squarely the path crosses the plane there)
        let across = |&((axes, origin), _): &(Frame, String)| {
            ends.iter()
                .filter(|(p, _)| dot([0, 1, 2].map(|k| p[k] - origin[k]), axes[2]).abs() < 1e-6)
                .map(|(_, t)| dot(*t, axes[2]).abs())
                .reduce(f64::max)
        };
        if sk.planes.first().and_then(across).is_some_and(|c| c < 1e-6) {
            if let Some(n) = sk.planes.iter().position(|p| across(p).is_some_and(|c| c > 0.999)) {
                sk.planes[..=n].rotate_right(1);
            }
        }
    }
}

/// The two ends of an open path's chain of lines and arcs, each with the path's direction there,
/// in model space. Empty for a path that isn't one.
fn path_ends(sk: &Sketch) -> Vec<([f64; 3], [f64; 3])> {
    let Some(&(([x, y, _], origin), _)) = sk.planes.first() else { return Vec::new() };
    let mut ends: Vec<(u32, (f64, f64))> = Vec::new();
    for (n, &(a, c)) in sk.lines.iter().enumerate() {
        let (Some(p), Some(q)) = (sk.points.get(&a), sk.points.get(&c)) else { continue };
        if !sk.construction.contains(&n) {
            ends.extend([(a, (q.0 - p.0, q.1 - p.1)), (c, (q.0 - p.0, q.1 - p.1))]);
        }
    }
    for (n, &(a, c, centre)) in sk.arcs.iter().enumerate() {
        if sk.arc_construction.contains(&n) || sk.construction_arcs.contains(&n) {
            continue;
        }
        let Some(o) = sk.points.get(&centre) else { continue };
        for i in [a, c] {
            if let Some(p) = sk.points.get(&i) {
                ends.push((i, (o.1 - p.1, p.0 - o.0)));
            }
        }
    }
    ends.iter()
        .filter(|(i, _)| ends.iter().filter(|e| e.0 == *i).count() == 1)
        .filter_map(|&(i, (u, v))| {
            let (p, long) = (sk.points.get(&i)?, u.hypot(v));
            (long > 0.0).then(|| {
                let at = [0, 1, 2].map(|k| origin[k] + p.0 * x[k] + p.1 * y[k]);
                (at, [0, 1, 2].map(|k| (u * x[k] + v * y[k]) / long))
            })
        })
        .collect()
}

/// A regular polygon about the origin of a face (a socket's hexagon) takes its turn from the
/// face's own x axis, which can be a quarter turn from the ones read: those frames too, tried last
/// (the rebuild's shape check picks).
fn turn_loose_polygons(out: &mut [Feature]) {
    for sk in out.iter_mut().filter(|f| f.kind == "sketch").filter_map(|f| f.sketch.as_mut()) {
        let n = sk.points.len();
        if n < 3 || sk.lines.len() != n || !sk.circles.is_empty() || !sk.arcs.is_empty() {
            continue;
        }
        let radius = sk.points.values().next().map_or(0.0, |p| p.0.hypot(p.1));
        let tol = 1e-6 * radius;
        let regular = radius > 0.0
            && sk.points.values().all(|p| (p.0.hypot(p.1) - radius).abs() <= tol)
            && sk.points.values().map(|p| p.0).sum::<f64>().abs() <= tol
            && sk.points.values().map(|p| p.1).sum::<f64>().abs() <= tol;
        if !regular {
            continue;
        }
        let neg = |v: V3| [-v[0], -v[1], -v[2]];
        let turned: Vec<(Frame, String)> = sk
            .planes
            .iter()
            .filter(|(_, how)| how.starts_with("face it is on"))
            .flat_map(|((r, o), how)| {
                let how = format!("{how}, turned a quarter");
                [(([r[1], neg(r[0]), r[2]], *o), how.clone()), (([neg(r[1]), r[0], r[2]], *o), how)]
            })
            .collect();
        for (p, how) in turned {
            sk.add_plane(&p, &how, false);
        }
    }
}

/// The features a Toolbox part's settings suppress in the configuration read: a screw shown
/// `Simplified` keeps its schematic thread and that thread's pattern, switched off. `Contents/CMgr`
/// lists for each configuration the dimensions and features its settings control, each name, an
/// empty string, a `f64` value and a `u32`, before the configuration's name; a feature's entry
/// (kind 2, the `u32` before its name) is off where the last is 1.
fn toolbox_suppressed(sw: &SwFile, stream: &str) -> HashSet<String> {
    let mut off = HashSet::new();
    let Some(b) = sw.streams.get("Contents/CMgr") else { return off };
    if find_in(b, b"moToolboxPartSpec_c", 0, b.len()).is_none() {
        return off;
    }
    let number = stream.strip_prefix("Contents/Config-").and_then(|s| s.strip_suffix("-ResolvedFeatures"));
    let kw = sw.xml("swXmlContents/KeyWords").unwrap_or_default();
    static CONFIG: OnceLock<Regex> = OnceLock::new();
    let re = CONFIG.get_or_init(|| Regex::new(r#"<Configuration id="(\d+)" Name="([^"]*)""#).unwrap());
    let configs: Vec<(String, Vec<u8>)> = re.captures_iter(&kw).map(|c| (c[1].to_string(), stored_string(&unescape(&c[2])))).collect();
    static ENTRY: OnceLock<BRegex> = OnceLock::new();
    let entry = ENTRY.get_or_init(|| BRegex::new(r"(?s-u)\x02\x00\x00\x00\xff\xfe\xff(.)").unwrap());
    for m in entry.captures_iter(b) {
        let at = m.get(0).map_or(0, |x| x.end());
        let n = 2 * m[1][0] as usize;
        let after = [0xff, 0xfe, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
        if b.get(at + n..at + n + after.len()) != Some(&after[..]) {
            continue;
        }
        // whose list it is: the next configuration named after it
        let owner = configs.iter().filter_map(|(id, key)| find_in(b, key, at, b.len()).map(|o| (o, id))).min();
        if owner.is_some_and(|(_, id)| number == Some(id.as_str())) {
            off.insert(super::planes::utf16(&b[at..at + n]));
        }
    }
    off
}

/// A string as the streams write it: `FF FE FF`, its length, its UTF-16.
fn stored_string(s: &str) -> Vec<u8> {
    let mut key = vec![0xff, 0xfe, 0xff, u8::try_from(s.encode_utf16().count()).unwrap_or(0)];
    key.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
    key
}

/// The single sketch line a revolve names in its component sketch entity handle. The owning
/// sketch feature id is stored in that handle's base record; the following `sgLineHandle` stores
/// the line id. Only accept a unique reference to a sketch this stream actually decoded.
fn revolve_axis_ref_from(
    b: &[u8], recs: &[Record], start: usize, end: usize, sketch_fids: &[u32], entity_class: &str,
) -> Option<(u32, u16)> {
    let mut found = Vec::new();
    for (i, entity) in recs.iter().enumerate().filter(|(_, r)| r.offset >= start && r.offset < end && r.cls == entity_class) {
        let Some(line) = recs.iter().skip(i + 1)
            .take_while(|r| r.offset < end && r.cls != entity_class && r.cls != "moAngleParameter_c")
            .find(|r| r.cls == "sgLineHandle") else { continue };
        let lo = data_start(b, entity).min(b.len());
        let hi = line.offset.min(b.len());
        let Some(bytes) = b.get(lo..hi) else { continue };
        let refs: Vec<u32> = sketch_fids.iter().copied().filter(|fid| {
            let needle = fid.to_le_bytes();
            bytes.windows(needle.len()).any(|w| w == needle)
        }).collect();
        if refs.len() != 1 { continue; }
        let at = data_start(b, line);
        let Some(raw) = b.get(at..at + 2) else { continue };
        found.push((refs[0], u16::from_le_bytes([raw[0], raw[1]])));
    }
    if found.len() == 1 { found.first().copied() } else { None }
}

fn revolve_axis_ref(b: &[u8], recs: &[Record], start: usize, end: usize, sketch_fids: &[u32]) -> Option<(u32, u16)> {
    revolve_axis_ref_from(b, recs, start, end, sketch_fids, "moCompSketchEntHandle_c")
}

fn surface_revolve_axis_ref(b: &[u8], recs: &[Record], start: usize, end: usize, sketch_fids: &[u32]) -> Option<(u32, u16)> {
    // Surface-Revolve saves its sketch line as a sketch external reference rather than the
    // component-sketch handle used by solid revolutions. Its owning sketch FID and line handle
    // otherwise have the same explicit references.
    revolve_axis_ref_from(b, recs, start, end, sketch_fids, "moSketchExtRef_w")
}

fn surface_revolve_body_id(b: &[u8], recs: &[Record], start: usize, end: usize) -> Option<u32> {
    let ids: Vec<u32> = recs.iter()
        .filter(|r| r.offset >= start && r.offset < end && r.cls == "moRevolvRefSurfIdKeeper_c")
        .filter_map(|r| {
            let at = data_start(b, r).checked_add(18)?;
            (at + 4 <= b.len()).then(|| u32_at(b, at))
        })
        .filter(|id| *id != 0)
        .collect();
    (ids.len() == 1).then(|| ids[0])
}

fn thicken_surface_body_id(b: &[u8], recs: &[Record], start: usize, end: usize) -> Option<u32> {
    let ids: Vec<u32> = recs.iter()
        .filter(|r| r.offset >= start && r.offset < end && r.cls == "moCompSurfaceBody_c")
        .filter_map(|r| {
            let at = data_start(b, r).checked_add(9)?;
            (at + 8 <= b.len()).then(|| (u32_at(b, at), u32_at(b, at + 4)))
        })
        .filter_map(|(first, second)| (first != 0 && first == second).then_some(first))
        .collect();
    (ids.len() == 1).then(|| ids[0])
}

fn surface_source(features: &[Feature], body_id: u32) -> Option<String> {
    let owners: Vec<&str> = features.iter()
        .filter(|f| f.kind == "surface_revolve" && f.surface_body_id == Some(body_id))
        .map(|f| f.name.as_str())
        .collect();
    (owners.len() == 1).then(|| owners[0].to_owned())
}

/// References serialized inside one typed record, kept inside that record's byte boundary.
fn typed_record_refs(b: &[u8], recs: &[Record], at: usize) -> Vec<RawRef> {
    let Some(record) = recs.get(at) else { return Vec::new() };
    let start = record.offset;
    let end = recs.get(at + 1).map_or(b.len(), |next| next.offset).min(b.len());
    refs_in_range(b, start, end)
}

/// References in a caller-proven object span, for wrappers whose child records interrupt the data.
fn refs_in_range(b: &[u8], start: usize, end: usize) -> Vec<RawRef> {
    let end = end.min(b.len());
    let mut found = Vec::new();
    let mut pos = start;
    while let Some(reference) = face_ref_at(b, end, pos) {
        if reference.4 >= start && reference.4 < end { found.push(reference); }
        pos = reference.4.saturating_add(1);
    }
    found
}

/// Resolve a curve's unique start and end point records from the decoded sketch geometry.
fn numbered_curve_ends(sketch: &Sketch, name: &str) -> Option<(u32, u32)> {
    let mut chars = name.chars();
    let kind = chars.next()?;
    let index = chars.as_str().parse::<usize>().ok()?.checked_sub(1)?;
    let (first, last) = match kind {
        'l' => *sketch.lines.get(index)?,
        'a' => {
            let (first, last, _) = *sketch.arcs.get(index)?;
            (first, last)
        }
        's' => {
            let points = sketch.splines.get(index)?;
            (*points.first()?, *points.last()?)
        }
        _ => return None,
    };
    (first != last).then_some((first, last))
}

/// The two stored boundary selectors must touch opposite ends of the selected profile curve.
fn surface_offset_edges_bound_face(sketch: &Sketch, face: &str, edges: &[String]) -> bool {
    if edges.len() != 2 { return false; }
    let Some((face_first, face_last)) = numbered_curve_ends(sketch, face) else { return false; };
    let mut shared = Vec::with_capacity(2);
    for edge in edges {
        let Some((edge_first, edge_last)) = numbered_curve_ends(sketch, edge) else { return false; };
        let common: Vec<u32> = [edge_first, edge_last].into_iter()
            .filter(|point| *point == face_first || *point == face_last)
            .collect();
        if common.len() != 1 { return false; }
        shared.push(common[0]);
    }
    shared[0] != shared[1]
}

/// Resolve an offset's one face selector and two boundary-edge selectors against the referenced
/// revolve's explicitly numbered profile curves. The typed records separate face and edge refs.
fn surface_offset_curves(
    b: &[u8], recs: &[Record], start: usize, end: usize, source: &Feature, features: &[Feature],
) -> Option<(String, Vec<String>)> {
    if !["revolve", "surface_revolve"].contains(&source.kind.as_str()) || source.fid == 0 { return None; }
    let record_indices = |class: &str| -> Vec<usize> {
        recs.iter().enumerate().filter(|(_, r)| start <= r.offset && r.offset < end && r.cls == class).map(|(i, _)| i).collect()
    };
    let face_records = record_indices("moDerivedSurfIdRep_c");
    let edge_records = record_indices("moDerivedEdgeIdRep_c");
    if face_records.len() != 1 || edge_records.len() != 1 { return None; }
    let faces = typed_record_refs(b, recs, face_records[0]);
    let edges = typed_record_refs(b, recs, edge_records[0]);
    if faces.len() != 1 || edges.len() != 2 || faces[0].1 != source.fid || faces[0].2 == 0
        || edges.iter().any(|r| r.1 != source.fid || r.2 == 0) || edges[0].2 == edges[1].2 { return None; }
    let profile = source.profile.as_deref()?;
    let sketches: Vec<&Sketch> = features.iter().filter(|f| f.kind == "sketch" && f.name == profile)
        .filter_map(|f| f.sketch.as_ref()).collect();
    if sketches.len() != 1 { return None; }
    let sketch = sketches[0];
    let face_curve = sketch.numbered.get(&faces[0].2)?;
    let edge_curves: Vec<String> = edges.iter().map(|r| sketch.numbered.get(&r.2).cloned()).collect::<Option<Vec<_>>>()?;
    if face_curve.is_empty() || edge_curves.iter().any(String::is_empty) || edge_curves.iter().any(|c| c == face_curve)
        || edge_curves[0] == edge_curves[1] || !surface_offset_edges_bound_face(sketch, face_curve, &edge_curves) { return None; }
    Some((face_curve.clone(), edge_curves))
}

/// One exact length parameter, cross-checked against the uniquely named D1 in KeyWords.
fn surface_offset_distance_mm(b: &[u8], recs: &[Record], start: usize, end: usize, shown: &str) -> Option<f64> {
    let params: Vec<&Record> = recs.iter().filter(|r| start <= r.offset && r.offset < end && r.cls == "moLengthParameter_c").collect();
    if params.len() != 1 { return None; }
    let mm = param_value(b, data_start(b, params[0]))? * 1000.0;
    (mm.is_finite() && shown_as(Some(shown), mm)).then_some(mm)
}

/// Resolve a surface extension's face and two boundary selectors through the offset surface it
/// names. The data record stores three body-reference / from-end-spec pairs: the first selector
/// must be the offset face, and the next two must be the exact boundary curves the offset made.
fn surface_extend_curves(
    b: &[u8], recs: &[Record], start: usize, end: usize, surface: &Feature, features: &[Feature],
) -> Option<Vec<String>> {
    if surface.kind != "surface_offset" || surface.cls != "moOffsetRefSurface_c"
        || surface.surface_edge_curves.len() != 2 || surface.surface_source.is_none() { return None; }
    let data_records: Vec<usize> = recs.iter().enumerate()
        .filter(|(_, r)| start <= r.offset && r.offset < end && r.cls == "moExtendRefSurfaceData_c")
        .map(|(i, _)| i).collect();
    if data_records.len() != 1 { return None; }
    let data = recs[data_records[0]].offset;
    let data_end = recs.iter().filter(|r| data < r.offset && r.offset < end
        && (r.cls.ends_with("Dim_c") || r.cls.ends_with("Parameter_c")))
        .map(|r| r.offset).min().unwrap_or(end);
    let refs = refs_in_range(b, data, data_end);
    if refs.len() != 6 { return None; }
    let pairs: Vec<(&RawRef, &RawRef)> = refs.chunks_exact(2).map(|pair| (&pair[0], &pair[1])).collect();
    let (body_id, body_object) = (pairs[0].0.1, pairs[0].0.2);
    if body_id != surface.fid || body_object == 0
        || pairs.iter().any(|(body, spec)| body.1 != body_id || body.2 != body_object
            || spec.1 == 0 || spec.2 == 0) { return None; }
    let base_id = pairs[0].1.1;
    let base: Vec<&Feature> = features.iter().filter(|f| f.fid == base_id && f.name == surface.surface_source.as_deref().unwrap_or("")
        && f.kind == "revolve" && f.cls == "moRevolution_c").collect();
    if base.len() != 1 { return None; }
    let profile = base[0].profile.as_deref()?;
    let sketches: Vec<&Sketch> = features.iter().filter(|f| f.kind == "sketch" && f.name == profile)
        .filter_map(|f| f.sketch.as_ref()).collect();
    if sketches.len() != 1 { return None; }
    let sketch = sketches[0];
    let selectors: Vec<u32> = pairs.iter().map(|(_, spec)| {
        (spec.1 == base_id).then_some(spec.2)
    }).collect::<Option<Vec<_>>>()?;
    let curves: Vec<String> = selectors.iter().map(|selector| sketch.numbered.get(selector).cloned())
        .collect::<Option<Vec<_>>>()?;
    if curves.len() != 3 || curves[0] != surface.surface_face_curve.as_deref()? || curves[1] == curves[2]
        || !surface.surface_edge_curves.contains(&curves[1]) || !surface.surface_edge_curves.contains(&curves[2])
        || surface.surface_edge_curves.iter().any(|curve| !curves[1..].contains(curve)) { return None; }
    Some(curves[1..].to_vec())
}

/// Put the solid features only the configuration's stream holds (`held`, with the sketches they
/// use) into `out` where KeyWords' ids place them: before the first feature made after them.
fn add_config_features(out: &mut Vec<Feature>, mut held: Vec<Feature>, kw: &str) {
    let listed: HashSet<String> = kw_features(kw).into_iter().map(|x| x.1).collect();
    let have: HashSet<String> = out.iter().map(|f| f.name.clone()).collect();
    // a revolve or extrude is written before the sketch inside it, which the reader of a feature
    // stream doesn't expect
    let mut i = 0;
    while i + 1 < held.len() {
        let kind = match held[i].cls.as_str() {
            "moRevolution_c" => "revolve",
            "moRevCut_c" => "revcut",
            "moExtrusion_c" => "boss",
            "moCut_c" => "cut",
            _ => "",
        };
        if !kind.is_empty() && held[i].kind == "tbd" && held[i].reason == NO_SKETCH && held[i + 1].kind == "sketch" {
            held.swap(i, i + 1);
            let name = held[i].name.clone();
            if let Some(sk) = held[i].sketch.as_mut() {
                sk.used = true;
            }
            let f = &mut held[i + 1];
            f.kind = kind.into();
            f.reason = String::new();
            f.profile = Some(name);
            i += 1;
        }
        i += 1;
    }
    let solid = |f: &Feature| ["boss", "cut", "revolve", "revcut", "fillet", "chamfer"].contains(&f.kind.as_str()) && listed.contains(&f.name) && !have.contains(&f.name);
    let mut sketch: Option<Feature> = None;
    for f in held {
        if f.kind == "sketch" {
            sketch = Some(f);
            continue;
        }
        let own = sketch.take().filter(|s| f.profile.as_deref() == Some(s.name.as_str()) && !have.contains(&s.name));
        if !solid(&f) {
            continue;
        }
        let at = out.iter().position(|x| x.fid > f.fid).unwrap_or(out.len());
        out.splice(at..at, own.into_iter().chain([f]));
    }
}

const NO_SKETCH: &str = "the sketch it uses wasn't found";

/// The features one stream's records hold, in order.
fn pf_handles(b: &[u8], start: usize, end: usize) -> Vec<(u32, u16)> {
    let Some(span) = b.get(start..end) else { return Vec::new() };
    if span.len() < 16 { return Vec::new(); }
    let mut out = Vec::new();
    for i in 0..=span.len() - 16 {
        if &span[i..i + 4] != b"PF\0\0" { continue; }
        let fid = u32::from_le_bytes(span[i + 4..i + 8].try_into().unwrap());
        let handle = u16::from_le_bytes(span[i + 14..i + 16].try_into().unwrap());
        if fid != 0 { out.push((fid, handle)); }
    }
    out
}

fn member_reference(b: &[u8], records: &[Record], start: usize, end: usize, cls: &str) -> Result<(u32, u16), String> {
    let wrappers: Vec<usize> = records.iter().enumerate()
        .filter(|(_, r)| r.offset >= start && r.offset < end && r.cls == cls)
        .map(|(i, _)| i).collect();
    let &[i] = wrappers.as_slice() else { return Err(format!("{cls}: found {} wrapper records", wrappers.len())) };
    let at = records[i].offset;
    let limit = records.iter().skip(i + 1).take_while(|r| r.offset < end)
        .find(|r| r.cls == "moPointRef_w" || r.cls == "moLineRef_w")
        .map_or(end, |r| r.offset);
    let refs = pf_handles(b, at, limit);
    let &[reference] = refs.as_slice() else { return Err(format!("{cls}: found {} non-null PF references", refs.len())) };
    Ok(reference)
}

fn angle_member_data(inner: &str, b: &[u8], start: usize, end: usize, unit: &mut Option<f64>) -> Option<FrameMemberData> {
    let mut shown = HashMap::new();
    for (name, value) in kw_dims_any(inner) {
        if shown.insert(name, value).is_some() { return None; }
    }
    let mut source = IndexMap::new();
    for name in ["a", "b", "t", "r1", "r2"] {
        let mm = kw_length(shown.get(name).map(String::as_str), b, start, end, unit)?;
        if !mm.is_finite() || mm <= 0.0 { return None; }
        source.insert(name.to_string(), mm);
    }
    let (a, b, t, r1, r2) = (source["a"], source["b"], source["t"], source["r1"], source["r2"]);
    if a <= t || b <= t || r1 < t || r2 > t { return None; }
    let mut dimensions = IndexMap::new();
    dimensions.insert("width".into(), ("a".into(), a));
    dimensions.insert("height".into(), ("b".into(), b));
    dimensions.insert("thickness".into(), ("t".into(), t));
    dimensions.insert("root_radius".into(), ("r1".into(), r1));
    dimensions.insert("toe_radius".into(), ("r2".into(), r2));
    Some(FrameMemberData { profile_kind: "angle".into(), dimensions, ..Default::default() })
}

fn rectangular_tube_member_data(inner: &str, b: &[u8], start: usize, end: usize, unit: &mut Option<f64>) -> Option<FrameMemberData> {
    let mut shown = HashMap::new();
    for (name, value) in kw_dims_any(inner) {
        if shown.insert(name, value).is_some() { return None; }
    }
    let mut source = IndexMap::new();
    for name in ["d", "b", "t", "r-inner", "r-outer"] {
        let mm = kw_length(shown.get(name).map(String::as_str), b, start, end, unit)?;
        if !mm.is_finite() || mm <= 0.0 { return None; }
        source.insert(name.to_string(), mm);
    }
    let (height, width, wall, inner, outer) = (source["d"], source["b"], source["t"], source["r-inner"], source["r-outer"]);
    if width <= 2.0 * outer || height <= 2.0 * outer || inner <= 0.0 || outer < inner
        || !near(outer - inner, wall, 0.02) { return None; }
    let mut dimensions = IndexMap::new();
    dimensions.insert("width".into(), ("b".into(), width));
    dimensions.insert("height".into(), ("d".into(), height));
    dimensions.insert("wall".into(), ("t".into(), wall));
    dimensions.insert("inner_radius".into(), ("r-inner".into(), inner));
    dimensions.insert("outer_radius".into(), ("r-outer".into(), outer));
    Some(FrameMemberData { profile_kind: "rect_tube".into(), dimensions, ..Default::default() })
}

fn member_profile_data(inner: &str, b: &[u8], start: usize, end: usize, unit: &mut Option<f64>) -> Option<FrameMemberData> {
    angle_member_data(inner, b, start, end, unit)
        .or_else(|| rectangular_tube_member_data(inner, b, start, end, unit))
}

fn read_frame_member(
    b: &[u8], records: &[Record], start: usize, end: usize, reference_end: usize, name: &str,
    kw: &str, saved_types: &HashMap<String, String>, previous: &[Feature],
    unit: &mut Option<f64>,
) -> Result<(String, FrameMemberData), String> {
    if saved_types.get(name).map(String::as_str) != Some("Structural Member") { return Err("KeyWords does not identify a Structural Member".into()); }
    let point = member_reference(b, records, start, reference_end, "moPointRef_w").map_err(|e| format!("point reference: {e}"))?;
    let line = member_reference(b, records, start, reference_end, "moLineRef_w").map_err(|e| format!("line reference: {e}"))?;
    if point.0 != line.0 { return Err("point and line references name different sketches".into()); }
    let path = previous.iter().find(|f| f.kind == "sketch" && f.fid == line.0).ok_or("referenced path sketch is not read")?;
    let sketch = path.sketch.as_ref().ok_or("referenced path sketch has no geometry")?;
    let curve = sketch.curve_of.get(&("line".to_string(), line.1)).ok_or("referenced path line is not mapped to a drawn line")?;
    if !curve.starts_with('l') { return Err("referenced path is not a straight line".into()); }
    let inner = kw_feature_own(kw, name).ok_or("member profile dimensions are absent")?;
    let mut member = member_profile_data(&inner, b, start, end, unit).ok_or("profile parameters do not match a supported angle or rectangular-tube signature")?;
    member.line = curve.clone();
    member.point_handle = point.1;
    // a member's anchor, corner treatment and up direction are not read from the file yet: writing
    // it would mean assuming them
    let _ = (path, member);
    Err("member anchor, corner and up alignment are not decoded from its SolidWorks records".into())
}

fn near(a: f64, b: f64, tolerance: f64) -> bool { (a - b).abs() <= tolerance }

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit3(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = dot3(v, v).sqrt();
    (n.is_finite() && n > 1e-12).then(|| v.map(|x| x / n))
}

fn point_on_frame(frame: Frame, point: (f64, f64)) -> [f64; 3] {
    [0, 1, 2].map(|k| 1000.0 * (frame.1[k] + point.0 * frame.0[0][k] + point.1 * frame.0[1][k]))
}

fn angle_section_matches(sk: &Sketch, member: &FrameMemberData) -> bool {
    if !sk.spatial_lines.is_empty() || sk.points.is_empty() || sk.arcs.len() != 3
        || sk.lines.len().saturating_sub(sk.construction.len()) != 6 { return false; }
    let Some((_, width)) = member.dimensions.get("width") else { return false };
    let Some((_, height)) = member.dimensions.get("height") else { return false };
    let Some((_, thickness)) = member.dimensions.get("thickness") else { return false };
    let Some((_, root)) = member.dimensions.get("root_radius") else { return false };
    let Some((_, toe)) = member.dimensions.get("toe_radius") else { return false };
    let (width, height, thickness, root, toe) = (*width, *height, *thickness, *root, *toe);
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for &(x, y) in sk.points.values() { xs.push(x * 1000.0); ys.push(y * 1000.0); }
    let (min_x, max_x) = (xs.iter().copied().fold(f64::INFINITY, f64::min), xs.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    let (min_y, max_y) = (ys.iter().copied().fold(f64::INFINITY, f64::min), ys.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    if !near(min_x, 0.0, 0.02) || !near(min_y, 0.0, 0.02) || !near(max_x - min_x, width, 0.02) || !near(max_y - min_y, height, 0.02) { return false; }
    let mut radii = Vec::new();
    let mut centres = Vec::new();
    for &(a, b, c) in &sk.arcs {
        let (Some(&(ax, ay)), Some(&(bx, by)), Some(&(cx, cy))) = (sk.points.get(&a), sk.points.get(&b), sk.points.get(&c)) else { return false };
        let (ax, ay, bx, by, cx, cy) = (ax * 1000.0, ay * 1000.0, bx * 1000.0, by * 1000.0, cx * 1000.0, cy * 1000.0);
        radii.push((ax - cx).hypot(ay - cy));
        if !near((bx - cx).hypot(by - cy), *radii.last().unwrap(), 0.02) { return false; }
        centres.push([cx, cy]);
    }
    radii.sort_by(f64::total_cmp);
    let mut expected = [toe, toe, root];
    expected.sort_by(f64::total_cmp);
    if !radii.iter().zip(expected).all(|(a, b)| near(*a, b, 0.02)) { return false; }
    let root_at = [thickness + root, thickness + root];
    let has_root = centres.iter().any(|c| (c[0] - root_at[0]).hypot(c[1] - root_at[1]) <= 0.02);
    let toe_a = centres.iter().any(|c| near(c[0], width - toe, 0.03) && near(c[1], 0.0, 0.03));
    let toe_b = centres.iter().any(|c| near(c[0], 0.0, 0.03) && near(c[1], height - toe, 0.03));
    has_root && toe_a && toe_b
}

fn angle_orientation(path: &Sketch, line: &str, path_choice: usize, section: Frame, member: &FrameMemberData) -> Option<FrameMemberOrientation> {
    let index = line.strip_prefix('l')?.parse::<usize>().ok()?.checked_sub(1)?;
    let &(p, q) = path.lines.get(index)?;
    let (p, q) = (*path.points.get(&p)?, *path.points.get(&q)?);
    let &(path_frame, _) = path.planes.get(path_choice)?;
    let a = point_on_frame(path_frame, p);
    let b = point_on_frame(path_frame, q);
    let t = unit3([b[0] - a[0], b[1] - a[1], b[2] - a[2]])?;
    let normal = unit3(cross3(section.0[0], section.0[1]))?;
    if dot3(normal, t).abs() < 0.9999 { return None; }
    let origin = section.1.map(|x| x * 1000.0);
    if (0..3).any(|k| (origin[k] - a[k]).abs() > 0.02) { return None; }
    let up = [0.0, 0.0, 1.0];
    let projected = [0, 1, 2].map(|k| up[k] - dot3(up, t) * t[k]);
    let (x0, y0) = if let Some(y) = unit3(projected) {
        let x = unit3(cross3(y, t))?;
        (x, y)
    } else {
        let reference = if t[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        (reference, unit3(cross3(t, reference))?)
    };
    let mut matches = Vec::new();
    for degrees in [-180.0f64, -90.0, 0.0, 90.0] {
        let radians = degrees.to_radians();
        let (c, s) = (radians.cos(), radians.sin());
        let base_x = [0, 1, 2].map(|k| c * x0[k] + s * y0[k]);
        let y = [0, 1, 2].map(|k| c * y0[k] - s * x0[k]);
        for mirror in [false, true] {
            let x = if mirror { base_x.map(|v| -v) } else { base_x };
            if dot3(x, section.0[0]) > 0.9999 && dot3(y, section.0[1]) > 0.9999 {
                matches.push(FrameMemberOrientation { angle_deg: degrees, swap_dimensions: false, mirror });
            }
            if dot3(x, section.0[1]) > 0.9999 && dot3(y, section.0[0]) > 0.9999 {
                matches.push(FrameMemberOrientation { angle_deg: degrees, swap_dimensions: true, mirror });
            }
        }
    }
    matches.sort_by(|a, b| a.angle_deg.total_cmp(&b.angle_deg)
        .then(a.swap_dimensions.cmp(&b.swap_dimensions)).then(a.mirror.cmp(&b.mirror)));
    matches.dedup();
    if matches.len() == 1 { return matches.first().copied(); }
    let square = member.dimensions.get("width").zip(member.dimensions.get("height"))
        .is_some_and(|((_, width), (_, height))| near(*width, *height, 1e-9));
    if square {
        let direct: Vec<_> = matches.iter().filter(|candidate| !candidate.swap_dimensions).copied().collect();
        if direct.len() == 1 { return direct.first().copied(); }
    }
    None
}

fn resolve_frame_members(features: &mut [Feature]) {
    let candidates: Vec<(usize, String, IndexMap<usize, FrameMemberOrientation>)> = features.iter().enumerate().filter_map(|(i, f)| {
        let member = f.frame_member.as_ref()?;
        let path = features.iter().find(|p| p.kind == "sketch" && Some(&p.name) == f.path.as_ref())?.sketch.as_ref()?;
        let mut hits = Vec::new();
        for section in features.iter().filter(|s| s.kind == "sketch" && s.name != path.name) {
            let Some(sk) = section.sketch.as_ref().filter(|s| angle_section_matches(s, member)) else { continue };
            let Some(&(section_plane, _)) = sk.planes.first() else { continue };
            let mut orientations = IndexMap::new();
            for path_choice in 0..path.planes.len() {
                if let Some(orientation) = angle_orientation(path, &member.line, path_choice, section_plane, member) {
                    orientations.insert(path_choice, orientation);
                }
            }
            if !orientations.is_empty() {
                hits.push((section.name.clone(), orientations));
            }
        }
        hits.sort_by(|a, b| a.0.cmp(&b.0));
        if hits.len() == 1 {
            Some((i, hits[0].0.clone(), hits.remove(0).1))
        } else {
            None
        }
    }).collect();
    let resolved: HashSet<usize> = candidates.iter().map(|x| x.0).collect();
    for (i, f) in features.iter_mut().enumerate().filter(|(_, f)| f.kind == "framemember") {
        if !resolved.contains(&i) {
            f.kind = "tbd".into();
            f.reason = "structural member: section profile and orientation are not uniquely established".into();
        }
    }
    for (i, section, orientations) in candidates {
        let f = &mut features[i];
        let member = f.frame_member.as_mut().unwrap();
        if let Some((_, orientation)) = orientations.first() {
            member.angle_deg = orientation.angle_deg;
            member.mirror = orientation.mirror;
        }
        member.section_sketch = section;
        member.orientations = orientations;
    }
}

fn weldment_container(name: &str, offset: usize, cls: &str) -> Option<Feature> {
    (cls == "moWeldmentFeature_c").then(|| {
        let mut f = Feature::new("absorbed", name, offset, cls);
        f.reason = "weldment container: member features create the solid bodies".into();
        f
    })
}

fn read_stream(sw: &SwFile, stream: &str) -> Option<Vec<Feature>> {
    let b: &[u8] = sw.streams.get(stream)?;
    if b.is_empty() {
        return None;
    }
    let mut start = archive::start_number(b);
    let old_file = start.is_none();
    let mut outside: Option<HashSet<i64>> = None;
    if start.is_none() && stream.ends_with("-ResolvedFeatures") {
        // files saved before 2015 carry on Contents/Config-0's numbering
        if let Some(main) = sw.streams.get(&stream.replace("-ResolvedFeatures", "")) {
            outside = Some(archive::class_numbers(&archive::records(main, Some(0), None, false)).values().copied().collect());
        }
        start = Some(archive::old_start_number(b, outside.as_ref())?);
    }
    let kw = sw.xml("swXmlContents/KeyWords").unwrap_or_default();
    let walled = walled_extrudes(&kw);
    let recs = archive::records_typed(b, start, outside.as_ref(), true, Some(&kw_feature_types(&kw)));
    // Structural-member point/line wrappers are ordinary archive classes. Their PF payloads
    // aren't feature names, so use the raw class sequence for these references rather than the
    // typed feature-name resynchronisation above.
    let raw_recs = archive::records(b, None, outside.as_ref(), true);
    let kw_saved_types: HashMap<String, String> = kw_features(&kw).into_iter().filter_map(|(_e, name, kind)| kind.map(|k| (name, k))).collect();
    // each sketch's current dimensions by name, from KeyWords (a stale record isn't listed)
    let sk_re = Regex::new(r#"(?s)<Sketch id="\d+" Name="([^"]*)"[^>/]*>(.*?)</Sketch>"#).unwrap();
    let mut kw_sk_dims: HashMap<String, HashSet<String>> = HashMap::new();
    let mut kw_sk_shown: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for c in sk_re.captures_iter(&kw) {
        let name = unescape(&c[1]);
        let shown: Vec<(String, String)> = kw_dims(&c[2]).into_iter().map(|(n, v)| (n, unescape(&v))).collect();
        // (by any name: a dimension renamed in SolidWorks is listed under its own name)
        kw_sk_dims.insert(name.clone(), kw_dims_any(&c[2]).into_iter().map(|(n, _)| n).collect());
        kw_sk_shown.insert(name, shown);
    }
    let kw_sketches: HashSet<String> = Regex::new(r#"<Sketch id="\d+" Name="([^"]*)""#).unwrap().captures_iter(&kw).map(|c| unescape(&c[1])).collect();
    let mut tags: Tags = class_tags(&recs);
    // Explicit face references use Config-0's class numbers even when the feature stream uses
    // the newer numbering block. Keep stream-local names when both sections define a tag.
    if let Some(config) = sw.streams.get(&stream.replace("-ResolvedFeatures", "")) {
        for (name, id) in archive::class_numbers(&archive::records(config, Some(0), None, false)) {
            tags.entry(0x8000 | id as u32).or_insert(name);
        }
    }
    let (mut by_id, by_off) = plane_frames(b, &recs);
    let mut named: Vec<Named> = Vec::new();
    let mut origin_seen = false;
    // a record named as a dimension (`D2`) that KeyWords doesn't list as a feature is a
    // dimension's object under a drifted tag, not a feature
    let kw_listed: HashSet<String> = kw_features(&kw).into_iter().map(|x| x.1).collect(); // extrudes and holes too
    let kw_feature_names: HashSet<String> = Regex::new(r#"<Feature id="\d+" Name="([^"]*)""#).unwrap().captures_iter(&kw).map(|c| unescape(&c[1])).collect();
    let dim_name = Regex::new(r"^D\d+$").unwrap();
    for (k, r) in recs.iter().enumerate() {
        if r.cls == "moOriginProfileFeature_c" {
            origin_seen = true;
        }
        if !is_feature_class(&r.cls) || (r.cls == "moRefPlane_c" && !origin_seen) {
            continue;
        }
        if let Some(nm) = planes::listed_name(b, r, &kw_listed) {
            if dim_name.is_match(&nm) && !kw_feature_names.contains(&nm) && !kw.is_empty() {
                continue;
            }
            named.push((Some(k), r.clone(), nm));
        }
    }
    let named = holes_numbered_as_threads(recover(b, named, &kw), &kw);
    // the sketches the configuration's own stream (Config-0) holds: SolidWorks keeps some
    // sketches' curves there and an empty sketch in the feature stream
    let c0 = sw.streams.get(&stream.replace("-ResolvedFeatures", "")).map(|c| {
        let rc = archive::records(c, None, None, true);
        let at = config_sketch_starts(c, &rc);
        (c.as_slice(), class_tags(&rc), at)
    });
    let mut c0_used: HashSet<usize> = HashSet::new();
    exclude_sketch_plane_ids(&mut by_id, b, &named);

    // seeded from the whole file where its numbering drifted before the first sketch
    let mut learned: Tags = super::sketch::handle_tags_file(b, &tags, &recs);
    // the unit KeyWords shows lengths in (as mm), once a value has shown it
    let mut unit: Option<f64> = None;
    // what the 3D sketches' handle tags name, learned sketch by sketch
    let mut roles_3d = super::spatial::Learned::default();
    let mut local: Option<std::collections::HashMap<String, Vec<u8>>> = None;
    let mut out: Vec<Feature> = Vec::new();
    // the sketch block records read into their profile
    let mut in_profile: HashSet<usize> = HashSet::new();
    let mut edge_tags: Vec<EdgeTags> = Vec::new();
    let mut last_sketch: Option<usize> = None; // index into out
    let fids: HashSet<u32> = named.iter().map(|x| fid(b, &x.1)).collect();
    let rec_offsets: Vec<usize> = recs.iter().map(|x| x.offset).collect();
    // the rounds of an old file, which names a face by number once it has been written
    let spans: Vec<(usize, usize)> = named.iter().enumerate()
        .filter(|(_, (_, r, nm))| r.cls == CHAMFER || r.cls != "VarFillet_c" && is_fillet_class(&r.cls, kw_saved_types.get(nm).map(String::as_str)))
        .map(|(n, (_, r, _))| (r.offset, named.get(n + 1).map_or(b.len(), |x| x.1.offset)))
        .collect();
    let old_edges = super::written_faces::edges(b, &spans, &fids, &tags, || archive::records(b, start, outside.as_ref(), false));
    let shown: Vec<(usize, usize, &[(String, String)])> = named.iter().enumerate().filter(|(_, x)| x.1.cls == SKETCH)
        .map(|(n, (_, r, nm))| (r.offset, sketch_end(&named, n, b.len()), kw_sk_shown.get(nm).map_or(&[][..], |v| v)))
        .collect();
    let shown_unit = shown_unit(b, &shown, &UNITS);
    for n in 0..named.len() {
        let (k0, ref r, ref nm) = named[n];
        // A bitmap is embedded in its sketch's records. It can precede the
        // sketch's actual sgSketch and curve handles in the stream.
        let end = if r.cls == SKETCH {
            sketch_end(&named, n, b.len())
        } else if n + 1 < named.len() { named[n + 1].1.offset } else { b.len() };
        let mut k = k0;
        if k.is_none() && r.cls != FILLET && r.cls != CHAMFER {
            // found by name: the records nearby stand in for it
            k = Some(rec_offsets.partition_point(|&o| o <= r.offset).saturating_sub(1));
        }
        let cls = r.cls.as_str();
        // a 3D sketch whose class tag isn't recognised, found by name (KeyWords lists it as any
        // other sketch): its own point records say which it is
        let is_3d = cls == "mo3DProfileFeature_c" || (cls == SKETCH && k0.is_none() && super::spatial::is_spatial(b, r.offset, end));
        let mut sk3 = if is_3d { super::spatial::read_spatial_sketch(b, r.offset, end, &tags, &mut roles_3d) } else { Default::default() };
        if kw_sketches.contains(nm) {
            let keep = kw_sk_dims.get(nm);
            sk3.dims.retain(|d| keep.is_some_and(|k| k.contains(&d.0)));
            sk3.unread.retain(|d| keep.is_some_and(|k| k.contains(d)));
        }
        let last_name = last_sketch.map(|i| out[i].name.clone());
        let mut f: Feature;
        if cls.is_empty() {
            f = Feature::new("tbd", nm, r.offset, cls);
            f.reason = "extrusion kind not read".into();
        } else if cls == SKETCH && !is_3d {
            let k = k.unwrap();
            let mut sk = Sketch::new(nm, r.offset);
            sk.end = end;
            sk.diameter_names = kw_sk_shown.get(nm).cloned().unwrap_or_default().iter().filter(|(_, text)| text.to_uppercase().contains("MOD-DIAM")).map(|(name, _)| name.clone()).collect();
            sk.shown = kw_sk_shown.get(nm).cloned().unwrap_or_default().into_iter().collect();
            sk.shown_unit = shown_unit;
            read_sketch(b, &tags, &mut sk, r.offset, end, Some(&mut learned), old_file);
            if let Some((c, ctags, at)) = c0.as_ref().filter(|_| no_curves(&sk)) {
                if let Some(alt) = config_sketch(c, ctags, at, &sk, kw_sk_dims.get(nm), &mut c0_used, old_file) {
                    sk = alt;
                }
            }
            let blocks: Vec<(usize, bool)> = named[n + 1..].iter()
                .take_while(|x| matches!(x.1.cls.as_str(), "moSketchBlockInst_c" | "moSketchBlockDef_c"))
                .map(|x| (x.1.offset, x.1.cls == "moSketchBlockDef_c"))
                .collect();
            if !blocks.is_empty() {
                let stop = named.get(n + 1 + blocks.len()).map_or(b.len(), |x| x.1.offset);
                if super::blocks::merge(b, &tags, &mut sk, &blocks, stop, old_file) {
                    in_profile.extend(blocks.iter().map(|x| x.0));
                }
            }
            if kw_sketches.contains(nm) {
                let keep = kw_sk_dims.get(nm).cloned().unwrap_or_default();
                sk.dims.retain(|d| keep.contains(&d.name));
            }
            recover_radius_dimensions(b, &tags, &mut sk, &kw, &kw_sk_shown.get(nm).cloned().unwrap_or_default());
            let (pl, how) = sketch_plane(b, &recs, k, &by_id, &by_off);
            // the sketch right after a Hole Wizard hole is its placement sketch
            let placement = out.last().is_some_and(|x| x.cls == HOLE);
            if pl.is_some() {
                add_got(&mut sk, pl, &how, false);
                // the reference before it may be the last sketch's, written after that one's
                // own records; then this sketch's may follow it the same way: tried too
                if n > 0 && named[n - 1].1.cls == SKETCH {
                    let (pl2, how2) = plane_inside(b, &recs, r.offset, end, &by_id, &by_off, placement);
                    add_got(&mut sk, pl2, &format!("plane reference after it: {how2}"), false);
                }
            } else {
                let prev = if n > 0 { named[n - 1].1.offset } else { 0 };
                let refs = plane_refs(b, &recs, prev, r.offset);
                if let Some(&(o, nc)) = refs.last() {
                    let (pl, how) = plane_from_ref(b, &recs, o, nc, &by_id, &by_off);
                    if pl.is_some() {
                        add_got(&mut sk, pl, &format!("plane reference before it: {how}"), false);
                        // some files write a sketch's plane reference after it, among its own
                        // records (the one before is then another's): tried too
                        let (pl2, how2) = plane_inside(b, &recs, r.offset, end, &by_id, &by_off, placement);
                        add_got(&mut sk, pl2, &format!("plane reference after it: {how2}"), false);
                    }
                }
            }
            if sk.planes.is_empty() {
                let (pl, how) = plane_inside(b, &recs, r.offset, end, &by_id, &by_off, placement);
                add_got(&mut sk, pl, &how, false);
            }
            // a sketch with references outside the part (drawn in an assembly, in context):
            // SolidWorks may write its plane's reference again after them, before the part's next
            // feature, with the plane's rotation, whose axes then read as its columns (as its rows
            // too, tried after)
            let mut m = n + 1;
            while m < named.len() && named[m].1.cls.starts_with("moExt") {
                m += 1;
            }
            if m > n + 1 {
                let hi = if m < named.len() { named[m].1.offset } else { b.len() };
                for (o, nc) in plane_refs(b, &recs, end, hi) {
                    let Some((_pid, after)) = planes::plane_record(b, o, nc) else { continue };
                    if let Some(t) = planes::triads(b, after, after + 200).next() {
                        let (a, org) = planes::frame_at(b, t);
                        let cols = [0, 1, 2].map(|i| [a[0][i], a[1][i], a[2][i]]);
                        sk.add_plane(&(cols, org), "plane reference after its outside references (its axes as columns)", false);
                        sk.add_plane(&(a, org), "plane reference after its outside references", false);
                    }
                }
            }
            if unit.is_none() {
                unit = sketch_unit(&kw, &sk);
            }
            f = Feature::new("sketch", nm, r.offset, cls);
            f.sketch = Some(sk);
            // the flat pattern's own sketches (bend lines, bounding box) follow its records
            if out.iter().rev().find(|x| x.cls != SKETCH).is_some_and(|x| SHEET_FLAT.contains(&x.cls.as_str())) {
                f.kind = "absorbed".into();
                f.reason = "the flat pattern's sketch: no solid".into();
            }
        } else if cls == SHEET_RULE {
            // sheet metal's settings: KeyWords lists its thickness under a name of its own (the
            // document's language), the bend radius as `R6`, the K-factor as a plain fraction
            f = Feature::new("sheetrule", nm, r.offset, cls);
            let dims = kw_feature_own(&kw, nm).map(|i| kw_all_dims(&i)).unwrap_or_default();
            let numbered = Regex::new(r"^D\d+$").unwrap();
            for (k, v) in &dims {
                let v = unescape(v);
                let t = v.trim();
                if !numbered.is_match(k) {
                    if f.thin_mm.is_none() {
                        f.thin_mm = kw_length(Some(t), b, r.offset, end, &mut unit).filter(|&x| x > 0.0);
                    }
                } else if let Some(rest) = t.strip_prefix('R') {
                    f.radius_mm = kw_length(Some(rest), b, r.offset, end, &mut unit).filter(|&x| x >= 0.0);
                } else if let Some(x) = first_number(t, false).filter(|x| (0.0..=1.0).contains(x) && !t.contains('°')) {
                    f.k_factor = Some(x);
                }
            }
            if f.thin_mm.is_none() || f.radius_mm.is_none() {
                f.kind = "tbd".into();
                f.reason = "sheet metal's thickness or bend radius not read".into();
            }
            f.rule = rule_data(&f);
        } else if cls == SHEET_BASE {
            // a base flange: its sketch the one before it; an open contour runs KeyWords' D1 (one
            // way) or D2 (both ways) deep, a closed outline is a plate of the sheet's thickness
            f = Feature::new("sheetbase", nm, r.offset, cls);
            f.profile = last_name;
            let dims: HashMap<String, String> = kw_feature_own(&kw, nm).map(|i| kw_dims(&i).into_iter().collect()).unwrap_or_default();
            for k in ["D1", "D2"] {
                if f.depth_mm.is_none() {
                    f.depth_mm = kw_length(dims.get(k).map(|s| s.as_str()), b, r.offset, end, &mut unit).filter(|&x| x > 0.0);
                }
            }
            if out.iter().any(|x| x.kind == "sheetbase" || x.kind == "sheetconvert") {
                // on a sheet already there (a solid made sheet metal too): a tab, its outline
                // joined to the panel it lies on
                f.kind = "sheettab".into();
            } else if out.iter().any(|x| x.kind == "boss" || x.kind == "import") {
                f.kind = "tbd".into();
                f.reason = "a base flange on a body that isn't sheet metal: not converted yet".into();
            }
        } else if cls == SHEET_EDGE {
            // an edge flange: KeyWords gives its angle (`90°`) and its height; the edge it stands
            // on is named as a fillet's edges are, and found the same way in the rebuild
            f = Feature::new("sheetedge", nm, r.offset, cls);
            let dims = kw_feature_own(&kw, nm).map(|i| kw_all_dims(&i)).unwrap_or_default();
            // its height is `D7` where KeyWords lists one (`D6` and `D8`, an offset and a gap, may
            // come before it; `D1` is its own radius, `R3`)
            let named_height = dims.iter().any(|(k, _)| k == "D7");
            for (k, v) in &dims {
                let v = unescape(v);
                let t = v.trim();
                if t.contains('°') {
                    if f.angle_deg == 360.0 {
                        f.angle_deg = first_number(t, true).unwrap_or(360.0);
                    }
                } else if let Some(rest) = t.strip_prefix('R') {
                    f.radius_mm = kw_length(Some(rest), b, r.offset, end, &mut unit).filter(|&x| x > 0.0);
                } else if named_height && k == "D6" {
                    // the offset: how far past where its position puts it the flange stands
                    // (out from the edge); tried with and without, as the option may be off
                    if let Some(o) = kw_length(Some(t), b, r.offset, end, &mut unit).filter(|&x| x > 0.0) {
                        f.hole.insert("offset_mm".into(), serde_json::json!(o));
                    }
                } else if named_height && k == "D8" {
                    // the gap its flanges leave where they meet at a corner of the sheet
                    if let Some(g) = kw_length(Some(t), b, r.offset, end, &mut unit).filter(|&x| x > 0.0) {
                        f.hole.insert("gap_mm".into(), serde_json::json!(g));
                    }
                } else if named_height && k != "D7" {
                    continue;
                } else if f.depth_mm.is_none() {
                    f.depth_mm = kw_length(Some(t), b, r.offset, end, &mut unit).filter(|&x| x > 0.0);
                }
            }
            // its edge is named where its bend and profile sketch are written, after it: the
            // sheet face the flange stands on (a thin feature's offset face) and the face at the
            // edge (the open contour's closing face, or the flange's end)
            // (up to the next feature of its own, or a sketch that one uses: its records name faces
            // of the sheet too)
            let rest = &named[n + 1..];
            let mut stop = b.len();
            for (j, x) in rest.iter().enumerate() {
                let own = SHEET_ABSORBED.contains(&x.1.cls.as_str());
                if x.1.cls == SKETCH {
                    let next = rest[j + 1..].iter().find(|y| y.1.cls != SKETCH);
                    if next.is_some_and(|y| !SHEET_ABSORBED.contains(&y.1.cls.as_str())) && j > 0 {
                        stop = x.1.offset;
                        break;
                    }
                } else if !own {
                    stop = x.1.offset;
                    break;
                }
            }
            let tags_here = class_tags(&recs);
            // a plate (a base flange from a closed outline): its end faces are the sheet's faces and
            // its sides, made from its sketch's curves, the edges; an open contour's the other way
            // (a tab, a plate of its own on the sheet, likewise)
            let plate = |fd: u32| {
                out.iter().find(|x| x.fid == fd && (x.kind == "sheetbase" || x.kind == "sheettab")).and_then(|x| x.profile.clone()).and_then(|p| {
                    out.iter().find(|x| x.name == p).and_then(|x| x.sketch.as_ref()).map(|sk| !crate::design::profile_loops(sk).is_empty())
                }) == Some(true)
            };
            let single_face_groups = single_face_edge_groups(b, r.offset, stop, &fids, fid(b, r));
            // the references come in groups of four, an edge as a fillet's: the sheet face, the
            // face at the edge, then the two faces at its ends; the flange's own edges are the
            // groups written more than once (the others are edges it was checked against)
            let mut pairs: Vec<(FaceRef, FaceRef)> = Vec::new();
            let mut what: Option<&str> = None;
            let mut face: Option<FaceRef> = None;
            // on a plate the group may also name the side first, then the sheet face (seen on
            // flanges on a tab): the order is the first group's
            let mut side_first: Option<bool> = None;
            let mut last_side: Option<FaceRef> = None;
            let mut i = r.offset;
            while let Some(m) = face_ref_at(b, stop, i) {
                i = m.4 + 1;
                if !fids.contains(&m.1) || m.1 == fid(b, r) {
                    last_side = None;
                    continue;
                }
                let refd = FaceRef { side: true, fid: m.1, v: m.2 };
                let tag = tags_here.get(&(m.0 as u32)).map(|s| s.as_str());
                if plate(m.1) && matches!(tag, Some("moEndFaceSurfIdRep_c") | Some("moFromSktEntSurfIdRep_c")) && side_first.is_none() {
                    side_first = Some(tag == Some("moFromSktEntSurfIdRep_c"));
                }
                if side_first == Some(true) && plate(m.1) {
                    match tag {
                        Some("moFromSktEntSurfIdRep_c") => last_side = Some(refd),
                        Some("moEndFaceSurfIdRep_c") => {
                            if let Some(s) = last_side.take().filter(|s| s.fid == m.1) {
                                if what.is_none_or(|x| x == "side") {
                                    what = Some("side");
                                    pairs.push((refd, s));
                                }
                            }
                        }
                        _ => last_side = None,
                    }
                    continue;
                }
                let at = match tag {
                    Some("moThinOffsetSurfIdRep_c") => {
                        face = Some(refd);
                        continue;
                    }
                    Some("moEndFaceSurfIdRep_c") if plate(m.1) => {
                        face = Some(refd);
                        continue;
                    }
                    Some("moThinClosingSurfIdRep_c") => Some((FaceRef { side: false, ..refd }, "closing")),
                    Some("moEndFaceSurfIdRep_c") => Some((FaceRef { side: false, ..refd }, "end")),
                    Some("moFromSktEntSurfIdRep_c") if plate(m.1) => Some((refd, "side")),
                    _ => None,
                };
                if let (Some(a), Some((e, w))) = (face.take(), at) {
                    if a.fid == e.fid && what.is_none_or(|x| x == w) {
                        what = Some(w);
                        pairs.push((a, e));
                    }
                }
            }
            let mut once: Vec<(FaceRef, FaceRef)> = Vec::new();
            for p in &pairs {
                if !once.contains(p) {
                    once.push(*p);
                }
            }
            let repeated: Vec<(FaceRef, FaceRef)> = once.iter().filter(|p| pairs.iter().filter(|q| q == p).count() > 1).copied().collect();
            if let [(source, indices)] = single_face_groups.as_slice() {
                // In this layout one source face is repeated four times and each reference's
                // trailing word is its local edge id. The following profile settles which of
                // those boundary edges the flange uses.
                f.hole.insert("edge_ref_face".into(), json!([source.fid, source.v]));
                f.hole.insert("edge_ref_indices".into(), json!(indices));
                f.hole.insert("edge_at".into(), json!("side"));
                f.edges = indices.iter().map(|&edge| (*source, FaceRef { side: true, fid: source.fid, v: edge })).collect();
            } else if let (Some(w), false) = (what, once.is_empty()) {
                f.edges = if repeated.is_empty() { once } else { repeated };
                f.hole.insert("edge_at".into(), json!(w));
            } else {
                // the reference classes aren't defined in this stream: the sheet it stands on is
                // the flange (base, edge or tab) its references name most, any of its outer edges
                // (or a solid made sheet metal: any edge of its outline, found in the rebuild)
                let sheets: HashSet<u32> =
                    out.iter().filter(|x| x.kind == "sheetbase" || x.kind == "sheetedge" || x.kind == "sheettab" || x.kind == "sheetconvert").map(|x| x.fid).collect();
                let mut count: HashMap<u32, usize> = HashMap::new();
                let mut i = r.offset;
                while let Some(m) = face_ref_at(b, stop, i) {
                    i = m.4 + 1;
                    if sheets.contains(&m.1) {
                        *count.entry(m.1).or_insert(0) += 1;
                    }
                }
                if let Some((&fd, _)) = count.iter().max_by_key(|(fd, n)| (**n, std::cmp::Reverse(**fd))) {
                    f.edges = vec![(FaceRef { side: true, fid: fd, v: 0 }, FaceRef { side: false, fid: fd, v: 0 })];
                    f.hole.insert("edge_at".into(), json!("any"));
                }
            }
            if f.depth_mm.is_none() && 0.0 < f.angle_deg && f.angle_deg <= 180.0 && !f.edges.is_empty() {
                // no height shown (or 0): made up to a vertex or a face; the rebuild finds the
                // height that meets the part's box
                f.hole.insert("height".into(), json!("measured"));
            } else if f.depth_mm.is_none() || !(0.0 < f.angle_deg && f.angle_deg <= 180.0) || f.edges.is_empty() {
                f.kind = "tbd".into();
                f.reason = "edge flange's height, angle or edge not read".into();
            }
        } else if cls == "moHem_c" {
            f = Feature::new("tbd", nm, r.offset, cls);
            let dims = kw_feature_own(&kw, nm).map(|i| kw_all_dims(&i)).unwrap_or_default();
            let shown = |key: &str| dims.iter().find(|(k, _)| k == key).map(|(_, v)| unescape(v).trim().to_string());
            let d7 = shown("D7");
            let d8 = shown("D8");
            f.depth_mm = kw_length_record(d7.as_deref(), b, r.offset, end, &mut unit).filter(|&x| x > 0.0);
            let gap = kw_length_record(d8.as_deref(), b, r.offset, end, &mut unit).filter(|&x| x >= 0.0);
            if let Some(value) = &d7 { f.hole.insert("D7_shown".into(), json!(value)); }
            if let Some(value) = &d8 { f.hole.insert("D8_shown".into(), json!(value)); }
            // A zero dimension is present in the display record, but it does
            // not establish a usable geometric gap for the saved hem.
            if let Some(value) = gap.filter(|&value| value > 0.0) { f.hole.insert("gap_mm".into(), json!(value)); }
            // Hem's selected edge references follow its owned sketches and bend records rather
            // than its first feature interval, so scan through those records to the next builder.
            let rest = &named[n + 1..];
            let mut hem_end = end;
            for (j, x) in rest.iter().enumerate() {
                let own = SHEET_ABSORBED.contains(&x.1.cls.as_str());
                if x.1.cls == SKETCH {
                    let next = rest[j + 1..].iter().find(|y| y.1.cls != SKETCH);
                    if next.is_some_and(|y| !SHEET_ABSORBED.contains(&y.1.cls.as_str())) && j > 0 {
                        hem_end = x.1.offset;
                        break;
                    }
                } else if !own {
                    hem_end = x.1.offset;
                    break;
                }
            }
            if let Some((face, ends)) = hem_edge_refs(b, r.offset, hem_end, &fids, fid(b, r)) {
                f.hole.insert("selection_edge".into(), json!({
                    "face": {"fid": face.fid, "local": face.v},
                    "ends": ends.iter().map(|e| json!({"fid": e.fid, "local": e.v})).collect::<Vec<_>>()
                }));
            }
            f.reason = if gap == Some(0.0) {
                "hem's zero gap is rejected by SolidCraft's sheet.hem command".into()
            } else if f.depth_mm.is_none() || gap.is_none() || !f.hole.contains_key("selection_edge") {
                "hem length, gap or selected edge is not fully proven from its records".into()
            } else {
                "hem conversion is not implemented".into()
            };
        } else if cls == "moSM3dBend_c" {
            // sketched bend: folds the sheet along the line of the sketch before it, by the angle
            // KeyWords gives (`90°`); the side that stays, the way it folds and where the line
            // sits in the bend aren't read (tried in the rebuild)
            f = Feature::new("sheetfold", nm, r.offset, cls);
            f.profile = last_name;
            let dims = kw_feature_own(&kw, nm).map(|i| kw_all_dims(&i)).unwrap_or_default();
            for (_k, v) in &dims {
                let v = unescape(v);
                let t = v.trim();
                if t.contains('°') && f.angle_deg == 360.0 {
                    f.angle_deg = first_number(t, true).unwrap_or(360.0);
                } else if let Some(rest) = t.strip_prefix('R') {
                    // its own bend radius (`R6`), where it doesn't take the sheet's
                    f.radius_mm = kw_length(Some(rest), b, r.offset, end, &mut unit).filter(|&x| x >= 0.0);
                }
            }
            let line = f.profile.as_ref().and_then(|p| out.iter().rev().find(|x| x.name == *p)).and_then(|x| x.sketch.as_ref()).is_some_and(|s| (0..s.lines.len()).any(|n| !s.construction.contains(&n)));
            if !(0.0 < f.angle_deg && f.angle_deg < 180.0) || !line {
                f.kind = "tbd".into();
                f.reason = "sketched bend's angle or line not read".into();
            }
        } else if cls == "moUnFold_c" || cls == "moFold_c" {
            // unfold, then (cuts across the flat), fold again: SolidCraft unfolds every bend and
            // folds them all back
            f = Feature::new(if cls == "moUnFold_c" { "sheetunfold" } else { "sheetrefold" }, nm, r.offset, cls);
        } else if cls == SHEET_CORNER {
            // break corner: KeyWords gives its radius (`R5`, a round) or its distance (a chamfer);
            // the corners are mostly all those of a face, found in the rebuild among the edges
            // through the sheet's thickness
            f = Feature::new("sheetcorner", nm, r.offset, cls);
            let dims = kw_feature_own(&kw, nm).map(|i| kw_dims(&i)).unwrap_or_default();
            if let Some((_k, v)) = dims.first() {
                let v = unescape(v);
                let t = v.trim();
                if let Some(rest) = t.strip_prefix('R') {
                    f.radius_mm = kw_length(Some(rest), b, r.offset, end, &mut unit).filter(|&x| x > 0.0);
                } else {
                    f.radius_mm = kw_length(Some(t), b, r.offset, end, &mut unit).filter(|&x| x > 0.0);
                    f.chamfer_deg = Some(45.0);
                }
            }
            if f.radius_mm.is_none() {
                f.kind = "tbd".into();
                f.reason = "break corner's size not read".into();
            }
        } else if cls == "moCornerFeat_c" {
            // closed corner: the flanges it closes toward each other are found in the rebuild,
            // among the bends that meet at a corner; its gap and kind aren't read (tried)
            f = Feature::new("sheetclose", nm, r.offset, cls);
        } else if SHEET_ABSORBED.contains(&cls) {
            f = Feature::new("absorbed", nm, r.offset, cls);
            f.reason = format!("{cls}: made by the flange before it, or the flat pattern; no solid of its own");
            if cls == "moOneBend_c" {
                // a bend of a solid made sheet metal (the bends follow it): its edge, read as a
                // fillet's (the two faces, then the faces at its ends), the conversion's
                let at = out.iter().rposition(|x| x.cls != "moOneBend_c");
                if let Some(c) = at.filter(|&a| out[a].kind == "sheetconvert" && !out[a].bends_unread) {
                    // (not from the groups a fillet's edges may be written in: one not read
                    // leaves the bends to be found from the faces)
                    let groups = edge_refs(b, &recs, k, end, &fids, fid(b, r), r.offset, false, false);
                    if let [g] = groups[..] {
                        out[c].edges.push((g[0], g[1]));
                        out[c].edge_ends.push((g[2], g[3]));
                    } else {
                        // (one not read: none taken, the bends are found from the faces)
                        out[c].edges.clear();
                        out[c].edge_ends.clear();
                        out[c].bends_unread = true;
                    }
                }
            }
            if cls == "moSheetMetal_c" && !out.iter().any(|x| x.cls == "moSheetMetal_c") {
                // the sheet metal body's own settings, where they override the part's: KeyWords
                // lists its thickness as a plain length, its bend radius as `R6` (an element
                // closed at once has none: kw_feature would read on into the next one's)
                let dims = kw_feature_own(&kw, nm).map(|i| kw_all_dims(&i)).unwrap_or_default();
                let mut thick = None;
                let mut radius = None;
                for (_k, v) in &dims {
                    let v = unescape(v);
                    let t = v.trim();
                    if let Some(rest) = t.strip_prefix('R') {
                        radius = kw_length(Some(rest), b, r.offset, end, &mut unit).filter(|&x| x >= 0.0);
                    } else if !t.contains('°') && thick.is_none() {
                        thick = kw_length(Some(t), b, r.offset, end, &mut unit).filter(|&x| x > 0.0);
                    }
                }
                if !out.iter().any(|x| x.kind == "sheetrule") && thick.is_some() && radius.is_some() {
                    // a part without a sheet metal template (older files): the body's settings
                    // are the only ones, so they are the part's rule
                    f.kind = "sheetrule".into();
                    f.reason = String::new();
                    f.thin_mm = thick;
                    f.radius_mm = radius;
                } else if let Some(rule) = out.iter_mut().find(|x| x.kind == "sheetrule") {
                    if thick.is_some() {
                        // which of the two the body has isn't sure (parts disagree): the other
                        // stays as the alternative the search and the recognition also try
                        if rule.thin_mm.is_some_and(|t| thick.is_some_and(|x| (x - t).abs() > 1e-9)) {
                            rule.alt_thin_mm = rule.thin_mm;
                        }
                        rule.thin_mm = thick;
                    }
                    if radius.is_some() {
                        rule.radius_mm = radius;
                    }
                    rule.rule = rule_data(rule);
                }
            }
        } else if cls == "moBossThin_c" || cls == "moCutThin_c" || cls == "moExtruThin_c" {
            // a thin extrude: KeyWords' D1 its depth, D5 its wall's thickness
            f = Feature::new(if cls == "moCutThin_c" { "cut" } else { "boss" }, nm, r.offset, cls);
            f.profile = last_name;
            let dims: HashMap<String, String> = kw_element(&kw, nm).map(|i| kw_dims(&i).into_iter().collect()).unwrap_or_default();
            f.depth_mm = kw_length(dims.get("D1").map(|s| s.as_str()), b, r.offset, end, &mut unit);
            f.thin_mm = kw_length(dims.get("D5").map(|s| s.as_str()), b, r.offset, end, &mut unit);
            // D2: its second direction's depth (back from the sketch, the other way), where it has one
            if let Some(d2) = kw_length(dims.get("D2").map(|s| s.as_str()), b, r.offset, end, &mut unit).filter(|&x| x > 0.0) {
                f.hole.insert("depth2_mm".into(), serde_json::json!(d2));
            }
            f.draft_deg_sides = extrude_drafts(|k| dims.get(k).cloned(), b, r.offset, end);
            // no depth listed at all: it ends at a face of the body (the rebuild finds which)
            if f.depth_mm.is_none() && !dims.is_empty() && !dims.contains_key("D1") {
                f.end_type = Some(end_type(b, &recs, k.unwrap(), end).map_or(4, |t| t as i32));
                if f.kind == "cut" && f.end_type == Some(1) {
                    f.through_all = true;
                }
            }
            let ends_elsewhere = f.through_all || matches!(f.end_type, Some(2..=5));
            if f.depth_mm.is_none_or(|v| v == 0.0) && !ends_elsewhere || f.thin_mm.is_none_or(|v| v == 0.0) {
                f.kind = "tbd".into();
                f.reason = "thin extrude's depth or thickness not read".into();
            }
        } else if cls == BOSS || cls == CUT || cls == "moCut_c" || cls == "moBoss_c" {
            // moBoss_c and moExtrusion_c both encode boss extrusions.
            let is_boss = cls == BOSS || cls == "moBoss_c";
            f = Feature::new(if is_boss { "boss" } else { "cut" }, nm, r.offset, cls);
            f.profile = last_name;
            f.end_type = end_type(b, &recs, k.unwrap(), end).map(|t| t as i32);
            f.mid_plane = f.end_type == Some(6);
            // where the numbering drifts, a boss can read as a cut: a default name that says the
            // other kind is tried too
            // (or one in another language whose name says boss and not cut)
            // (and one found by its name alone that names neither: see `recover`)
            let found_by_name = r.number == -1 && !says_boss(nm) && !says_cut(nm);
            // unless its record says which it is
            if extrude_kind(b, r, walled.contains(nm.as_str())).is_some() {
            } else if f.kind == "cut" && (nm.starts_with("Boss") || nm.starts_with("Бобышка") || (says_boss(nm) && !says_cut(nm)) || found_by_name) {
                f.alt_kind = Some("boss".into());
            } else if f.kind == "boss" && (nm.starts_with("Cut") || nm.starts_with("Вырез") || nm.starts_with("Enl")) {
                f.alt_kind = Some("cut".into());
            }
            let mut dep = depth(b, &recs, k.unwrap(), end);
            if dep.is_none() {
                // no distance in its records: KeyWords' D1 for it (a blind depth; through all has none)
                // (some files name a cut's element `Cut`; not one whose end says through all)
                let tag = if matches!(f.end_type, None | Some(0)) { "(?:Extrusion|Cut)" } else { "Extrusion" };
                let re = Regex::new(&format!(r#"(?s)<{tag} [^>]*Name="{}"[^>/]*>(.*?)</{tag}>"#, regex::escape(&escape(nm)))).unwrap();
                let d1 = re.captures(&kw).and_then(|c| kw_dims(&c[1]).into_iter().find(|d| d.0 == "D1")).map(|d| d.1);
                // (a feature using a sketch drawn before has its values past the next sketch: where
                // the record holds none that rounds to the one shown, look up to the next feature)
                let own = d1.as_deref().and_then(shown_number).filter(|&(v, _)| v != 0.0);
                let stop = match own {
                    Some((v, dec)) if kw_found(v, dec, b, r.offset, end, &mut unit.clone()).is_none() =>
                        named[n + 1..].iter().find(|x| x.1.cls != SKETCH).map_or(b.len(), |x| x.1.offset),
                    _ => end,
                };
                dep = d1.and_then(|t| kw_length(Some(&t), b, r.offset, stop, &mut unit)).filter(|&mm| mm != 0.0).map(|mm| mm / 1000.0);
            }
            if dep.is_none() && f.end_type == Some(0) {
                // a blind depth whose one dimension was renamed (`Key_eng`); not a self-closed
                // element, whose "inside" would be the next one's
                let own = Regex::new(&format!(r#"(?s)<(?:Extrusion|Cut) [^>]*Name="{}"(?:[^>]*[^>/])?>(.*?)</(?:Extrusion|Cut)>"#, regex::escape(&escape(nm)))).unwrap();
                let dims = own.captures(&kw).map(|c| kw_dims_any(&c[1])).unwrap_or_default();
                if let [(name, v)] = &dims[..] {
                    let renamed = name.strip_prefix('D').is_none_or(|n| n.is_empty() || !n.bytes().all(|c| c.is_ascii_digit()));
                    let v = unescape(v);
                    if renamed && v.parse::<f64>().is_ok() {
                        dep = kw_length(Some(&v), b, r.offset, end, &mut unit).filter(|&mm| mm > 0.0).map(|mm| mm / 1000.0);
                    }
                }
            } else if dep.is_some() && f.kind == "cut" && f.alt_kind.is_none() {
                // a cut KeyWords lists with no dimension at all (`<Extrusion … />`) goes through all:
                // its records keep a length parameter all the same (10 mm, the default)
                let bare = Regex::new(&format!(r#"<Extrusion [^>]*Name="{}"[^>]*/>"#, regex::escape(&escape(nm)))).unwrap();
                if bare.is_match(&kw) {
                    dep = None;
                }
            }
            // "From: Offset"'s distance, where the records say the feature has one (`extrudeends`)
            let offset = kw_element(&kw, nm).and_then(|i| kw_dims(&i).into_iter().find(|d| d.0 == "D19")).map(|d| d.1);
            f.start_offset_mm = kw_length(offset.as_deref(), b, r.offset, end, &mut unit).filter(|&mm| mm > 0.0)
                .or_else(|| offset.as_deref().and_then(shown_number).filter(|&(v, _)| v == 0.0)
                    .and_then(|_| length_parameter_mm(b, &recs, r.offset, end, "D19"))
                    .filter(|&mm| mm > 0.0));
            match dep {
                None => f.through_all = true,
                Some(d) => f.depth_mm = Some(d * 1000.0),
            }
            if f.end_type == Some(2) {
                // Up to next is bounded by the first intersected face.
                f.through_all = false;
                f.depth_mm = None;
            } else if f.end_type == Some(9) {
                f.through_all = true;
                f.mid_plane = true;
                f.depth_mm = None;
            } else if matches!(f.end_type, None | Some(0)) && f.depth_mm.is_some_and(|d| d != 0.0) && !f.through_all {
                // Blind end specs can also have a second blind depth. Require D1 and D2
                // when an end spec is present to distinguish other feature parameters.
                let mut sides = depth_sides(b, &recs, k.unwrap(), end);
                if f.end_type == Some(0) && !(sides.len() == 2 && sides.iter().any(|s| s.0 == "D1") && sides.iter().any(|s| s.0 == "D2")) {
                    sides.clear();
                }
                if !sides.is_empty() {
                    f.both_ways = true;
                    f.depth_sides_mm = sides;
                } else if let Some(d) = f.depth_mm.filter(|_| equal_sides(&kw, nm)) {
                    // the records don't say which side each is, but equal sides need no saying
                    f.both_ways = true;
                    f.depth_sides_mm = vec![("D1".into(), 1, d), ("D2".into(), -1, d)];
                }
            }
            // a thin extrude kept under the plain class (older files): KeyWords gives its wall as D5
            let re = Regex::new(&format!(r#"(?s)<Extrusion ([^>]*Name="{}"[^>/]*)>(.*?)</Extrusion>"#, regex::escape(&escape(nm)))).unwrap();
            // (not in sheet metal: a cut there carries that record too, linked to the sheet's
            // thickness, and is a plain cut through it)
            let sheet = out.iter().any(|g| matches!(g.kind.as_str(), "sheetrule" | "sheetbase" | "sheetconvert"));
            let thin_record = !sheet
                && recs[k.unwrap() + 1..].iter().take_while(|x| x.offset < end).any(|x| x.cls == "moThinOffsetSurfIdRep_c");
            if let Some(c) = re.captures(&kw) {
                let dims = kw_dims(&c[2]);
                f.draft_deg_sides = extrude_drafts(|k| dims.iter().find(|d| d.0 == k).map(|d| d.1.clone()), b, r.offset, end);
                if let Some(d5) = dims.into_iter().find(|d| d.0 == "D5") {
                    if nm.contains("Thin") || c[1].contains("Thin") || thin_record {
                        f.thin_mm = kw_length(Some(&d5.1), b, r.offset, end, &mut unit);
                    }
                }
            }
            // (a cut through a thin wall carries the wall's record too: one KeyWords lists with
            // no dimension at all is not thin itself)
            let bare = Regex::new(&format!(r#"<Extrusion [^>]*Name="{}"[^>]*/>"#, regex::escape(&escape(nm)))).unwrap().is_match(&kw);
            // (a plain extrude on a thin one's faces refers to its wall too: KeyWords gives it
            // a depth and nothing else)
            let borrowed = out.iter().any(|g| g.thin_mm.is_some())
                && re.captures(&kw).is_some_and(|c| matches!(&kw_dims(&c[2])[..], [(d, _)] if d == "D1"));
            if thin_record && !bare && !borrowed && f.thin_mm.is_none_or(|v| v == 0.0) {
                f.kind = "tbd".into();
                f.reason = "thin extrude's thickness not read".into();
            }
        } else if cls == REVOLVE || cls == REVCUT {
            f = Feature::new(if cls == REVOLVE { "revolve" } else { "revcut" }, nm, r.offset, cls);
            f.profile = last_name;
            let mut ang = None;
            for x in &recs[k.unwrap() + 1..] {
                if x.offset >= end {
                    break;
                }
                if x.cls == "moAngleParameter_c" {
                    ang = param_value(b, data_start(b, x));
                    break;
                }
            }
            f.angle_deg = match ang {
                Some(a) if a != 0.0 && 1e-6 < a.abs() && a.abs() <= 2.0 * std::f64::consts::PI + 1e-9 => a.to_degrees(),
                _ => 360.0,
            };
            // (the angle's record isn't found where the record count has drifted: KeyWords' D1,
            // exact from the feature's records)
            if ang.is_none() {
                let shown = kw_feature_own(&kw, nm).map(|v| kw_dims(&v)).unwrap_or_default();
                if let Some(a) = shown.iter().find(|(n, t)| n == "D1" && t.contains('°')).and_then(|(_, t)| kw_angle(t, b, r.offset, end)).filter(|a| 0.0 < *a && *a < 360.0) {
                    f.angle_deg = a;
                }
            }
        } else if cls == "moRevolvRefSurf_c" {
            f = Feature::new("surface_revolve", nm, r.offset, cls);
            f.profile = last_name.clone();
            let mut angles = Vec::new();
            for x in &recs[k.unwrap() + 1..] {
                if x.offset >= end { break; }
                if x.cls == "moAngleParameter_c" {
                    if let Some(a) = param_value(b, data_start(b, x))
                        .filter(|a| a.is_finite() && *a > 1e-6 && *a <= 2.0 * std::f64::consts::PI + 1e-9)
                    {
                        angles.push(a.to_degrees());
                    }
                }
            }
            if angles.len() == 1 {
                f.angle_deg = angles[0];
            }
            let sketch_fids: Vec<u32> = out.iter().filter(|g| g.kind == "sketch").map(|g| g.fid).collect();
            f.revolve_axis = surface_revolve_axis_ref(b, &recs, r.offset, end, &sketch_fids);
            f.surface_body_id = surface_revolve_body_id(b, &recs, r.offset, end);
            if f.profile.is_none() || f.revolve_axis.is_none() || angles.len() != 1 || f.surface_body_id.is_none() {
                f.kind = "tbd".into();
                f.reason = "surface revolve's sketch, axis, body reference or single angle not read".into();
            }
        } else if cls == "VarFillet_c" {
            // Keep the named radii and selected faces until their endpoint associations are read.
            f = Feature::new("tbd", nm, r.offset, cls);
            f.reason = "variable fillet edge and radius associations unresolved".into();
            // A self-closing feature must not borrow the following feature's dimensions.
            let mut dims = kw_feature_own(&kw, nm).map(|v| kw_dims(&v)).unwrap_or_default();
            dims.sort_by_key(|(name, _)| name.strip_prefix('D').and_then(|n| n.parse::<u32>().ok()).unwrap_or(u32::MAX));
            let mut radius_unit = unit;
            for (name, value) in dims {
                if !name.strip_prefix('D').is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())) {
                    continue;
                }
                if let Some(radius) = kw_length(Some(&value), b, r.offset, end, &mut radius_unit).filter(|v| v.is_finite() && *v > 0.0) {
                    f.variable_radii_mm.push((name, radius));
                }
            }
            if f.variable_radii_mm.is_empty() {
                f.reason = "variable fillet's radii not read".into();
            } else {
                f.variable_radius_points = variable_radius_points(b, r.offset, end, &f.variable_radii_mm);
                let n = f.variable_radii_mm.len();
                let names_ok = f.variable_radii_mm.iter().enumerate().all(|(i, (name, _))|
                    *name == if i == 0 { "D0".to_string() } else { format!("D0{i}") });
                if n % 2 == 0 && names_ok {
                    for (id, edge) in variable_edge_refs(b, &recs, r.offset, end, fid(b, r), &fids, n / 2) {
                        f.variable_edge_ids.push(id);
                        f.edges.push(edge);
                    }
                    f.variable_edge_controls = variable_edge_controls(
                        &f.variable_edge_ids, &f.variable_radii_mm, &f.variable_radius_points);
                }
            }
        } else if cls == CHAMFER || is_fillet_class(cls, kw_saved_types.get(nm).map(String::as_str)) {

            f = Feature::new(if cls == CHAMFER { "chamfer" } else { "fillet" }, nm, r.offset, cls);
            let mut rad = None;
            if let Some(k) = k {
                for x in &recs[k + 1..] {
                    if x.offset >= end {
                        break;
                    }
                    if x.cls == "moLengthParameter_c" {
                        rad = param_value(b, data_start(b, x));
                        break;
                    }
                }
            }
            let d1 = [0xff, 0xfe, 0xff, 0x02, b'D', 0, b'1', 0];
            if rad.is_none() {
                rad = find_in(b, &d1, r.offset, end).and_then(|j| param_value(b, j));
            }
            if rad.is_none() && cls == FILLET {
                // KeyWords' D1 (`R10`), where the records name no length parameter (seen on
                // fillets of sheet metal parts)
                let d = kw_feature_own(&kw, nm).and_then(|i| kw_dims(&i).into_iter().find(|d| d.0 == "D1")).map(|d| unescape(&d.1));
                rad = d.and_then(|t| kw_length(Some(t.trim().trim_start_matches('R')), b, r.offset, end, &mut unit)).map(|mm| mm / 1000.0);
            }
            if rad.is_none() && cls != CHAMFER {
                rad = super::written_faces::shown_radius(b, r.offset, end);
            }
            // a radius renamed in SolidWorks (`Radius`): the length parameter taken may be
            // another's, so where KeyWords shows the one radius otherwise, its own is used
            if cls != CHAMFER {
                let dims = kw_feature_own(&kw, nm).map(|i| kw_dims_any(&i)).unwrap_or_default();
                if let [(name, v)] = &dims[..] {
                    let v = unescape(v);
                    if let Some(shown) = v.trim().strip_prefix('R').filter(|_| name != "D1") {
                        if rad.is_some_and(|m| !shown_as(Some(shown), m * 1000.0)) {
                            rad = kw_length(Some(shown), b, r.offset, end, &mut unit).map(|mm| mm / 1000.0);
                        }
                    }
                }
            }
            let (groups, mut tagged) = edge_refs_tagged(b, &recs, k, end, &fids, fid(b, r), r.offset, true, false, f.kind == "fillet", false);
            f.edges = groups.iter().map(|g| (g[0], g[1])).collect();
            f.edge_ends = groups.iter().map(|g| (g[2], g[3])).collect();
            let (explicit, mut alt_tagged) = if find_in(b, &GROUP_HEAD, r.offset, end).is_some() {
                edge_refs_tagged(b, &recs, k, end, &fids, fid(b, r), r.offset, true, true, f.kind == "fillet", false)
            } else { Default::default() };
            if !explicit.is_empty() && explicit != groups {
                let edges = explicit.iter().map(|g| (g[0], g[1])).collect();
                let ends = explicit.iter().map(|g| (g[2], g[3])).collect();
                if groups.is_empty() { f.edges = edges; f.edge_ends = ends; tagged = alt_tagged.clone(); }
                else { f.edge_alternatives.push((edges, ends)); }
            }
            let unsized_in_kw = || kw_saved_types.contains_key(nm) && kw_feature_own(&kw, nm).is_none_or(|i| kw_dims(&i).is_empty());
            if rad.is_none() && cls == FILLET && unsized_in_kw() {
                // KeyWords lists it without a size: a full round
                let (groups, round_tagged) = edge_refs_tagged(b, &recs, k, end, &fids, fid(b, r), r.offset, true, false, true, true);
                if !groups.is_empty() {
                    f.full_round = true;
                    f.edge_alternatives.clear();
                    f.edges = groups.iter().map(|g| (g[0], g[1])).collect();
                    f.edge_ends = groups.iter().map(|g| (g[2], g[3])).collect();
                    (tagged, alt_tagged) = (round_tagged, vec![]);
                }
            }
            if let Some(old) = old_edges.get(&r.offset).filter(|_| !f.full_round) {
                f.edges = old.iter().map(|q| (q[0], q[1])).collect();
                f.edge_ends = old.iter().map(|q| (q[2], q[3])).collect();
                f.edge_alternatives.clear();
                (tagged, alt_tagged) = (vec![], vec![]);
            }
            edge_tags.push((r.offset, tagged, alt_tagged));
            if f.kind == "chamfer" {
                rad = find_in(b, &d1, r.offset, end).and_then(|j| param_value(b, j));
                if rad.is_none() {
                    let d = kw_feature_own(&kw, nm).and_then(|i| kw_dims(&i).into_iter().find(|d| d.0 == "D1")).map(|d| unescape(&d.1));
                    if let Some(t) = d.filter(|t| shown_number(t).is_some() && !t.contains('/')) {
                        rad = super::written_faces::shown_distance(b, r.offset, end, |mm| shown_as(Some(&t), mm));
                    }
                }
                (f.chamfer_deg, f.chamfer_mm2, f.chamfer_dim2) = chamfer_second(b, &recs, r.offset, end);
            }
            let sheet = out.iter().any(|x| x.kind == "sheetbase");
            // a record named as a dimension is (`D2`) that KeyWords doesn't list as a feature: a
            // dimension's own record read as a fillet, nothing to build
            let listed = Regex::new(&format!(r#"<(\w+) [^>]*Name="{}""#, regex::escape(&escape(nm))))
                .unwrap()
                .captures_iter(&kw)
                .any(|c| &c[1] != "Dimension");
            let dim_named = Regex::new(r"^D\d+$").unwrap().is_match(nm) && !listed;
            match rad {
                _ if dim_named && f.edges.is_empty() => {
                    f.kind = "absorbed".into();
                    f.reason = "a dimension's record, not a feature (KeyWords doesn't list it)".into();
                }
                _ if f.full_round => {}
                Some(v) if v != 0.0 && 1e-7 < v && v < 10.0 && !f.edges.is_empty() => {
                    f.radius_mm = Some(v * 1000.0);
                    // a fillet with a radius to each edge names each size as a dimension of its own
                    if f.kind == "fillet" {
                        let mut at = unit;
                        for (name, value) in kw_feature_own(&kw, nm).map(|x| kw_dims(&x)).unwrap_or_default() {
                            if name == "D1" || !name.strip_prefix('D').is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())) || !value.starts_with('R') {
                                continue;
                            }
                            if let Some(x) = kw_length(Some(&value), b, r.offset, end, &mut at).filter(|x| x.is_finite() && *x > 0.0) {
                                if (x - v * 1000.0).abs() > 1e-6 && f.variable_radii_mm.iter().all(|w| (w.1 - x).abs() > 1e-6) {
                                    f.variable_radii_mm.push((name, x));
                                }
                            }
                        }
                    }
                }
                // in sheet metal, a fillet whose edges aren't read rounds corners through the
                // sheet's thickness as a rule: tried as a break corner is
                Some(v) if sheet && f.kind == "fillet" && 1e-7 < v && v < 10.0 => {
                    f.kind = "sheetcorner".into();
                    f.radius_mm = Some(v * 1000.0);
                }
                _ => {
                    f.reason = format!("{}'s size or edges not read", f.kind);
                    f.kind = "tbd".into();
                }
            }
        } else if cls == HOLE {
            // its placement sketch and profile sketch follow it; its sizes are named parameters
            f = Feature::new("hole", nm, r.offset, cls);
            let stop = named[n + 1..].iter().find(|x| x.1.cls != SKETCH && x.1.cls != "mo3DProfileFeature_c").map_or(b.len(), |x| x.1.offset);
            f.hole = hole_params(b, r.offset, stop);
            // what the records don't name, KeyWords may show on the hole's own sketches (its
            // `DissectableChildren`): drill diameter, depth and tip angle by name
            for (key, text) in hole_kw_sizes(&kw, nm) {
                if f.hole.contains_key(key) {
                    continue;
                }
                let v = if key.ends_with("angle") { shown_number(&text).map(|x| x.0) } else { kw_length(Some(&text), b, r.offset, stop, &mut unit) };
                if let Some(v) = v.filter(|v| *v > 0.0) {
                    f.hole.insert(key.into(), json!(py_round(v, 9)));
                }
            }
            if !f.hole.contains_key("diameter") {
                if let Some(d) = hole_from_name(nm) {
                    f.hole.insert("diameter".into(), json!(d));
                }
            }
            if !f.hole.contains_key("diameter") {
                f.kind = "tbd".into();
                f.reason = "hole's size not read".into();
            }
            // the hole's own data says whether it is a slot, whatever it is named: its length is
            // in metres, end to end or from centre to centre; each slot as built after it says which
            if let Some((l, after)) = slot_length(&b[r.offset.min(b.len())..stop.min(b.len())]) {
                f.hole.insert("slot_length".into(), json!(py_round(l * 1000.0, 9)));
                f.hole.insert("slot_after".into(), json!(after.iter().map(|v| py_round(v * 1000.0, 9)).collect::<Vec<_>>()));
            }
        } else if cls == "moDraft_c" {
            // a draft: its angle (its angle parameter, or KeyWords' D1), the neutral face (the
            // first face it names) and the faces it tilts (those after it)
            f = Feature::new("draft", nm, r.offset, cls);
            let mut ang = None;
            if let Some(k) = k {
                for x in &recs[k + 1..] {
                    if x.offset >= end {
                        break;
                    }
                    if x.cls == "moAngleParameter_c" {
                        ang = param_value(b, data_start(b, x));
                        break;
                    }
                }
            }
            let mut deg = ang.filter(|a| 1e-6 < a.abs() && a.abs() < 1.6).map(f64::to_degrees);
            if deg.is_none() {
                let d = kw_feature_own(&kw, nm).and_then(|i| kw_dims(&i).into_iter().find(|d| d.0 == "D1")).map(|d| unescape(&d.1));
                deg = d.as_deref().and_then(|t| t.trim().trim_end_matches('°').parse::<f64>().ok());
                if deg.is_none() {
                    // (shown otherwise: the angle its records keep that rounds to it)
                    deg = d.as_deref().and_then(|t| kw_angle(t, b, r.offset, end));
                }
            }
            let mut faces = draft_faces(b, &recs, &tags, k, end, &fids, fid(b, r));
            let neutral = (!faces.is_empty()).then(|| faces.remove(0));
            faces.dedup();
            f.angle_deg = deg.map_or(0.0, |a| py_round(a, 9));
            f.draft_deg = deg.filter(|&a| a != 0.0);
            f.mirror_face = neutral;
            // (a later feature's sketch, kept just before it, brings face wrappers of its own)
            let own = recs.iter().find(|x| x.offset > r.offset && x.offset < end && x.cls == "moProfileFeature_c").map_or(end, |x| x.offset);
            f.draft_record = f.draft_deg.and_then(|_| recorded_draft(b, r.offset, own));
            let has_surface_reference = recs.iter().any(|x| x.offset > r.offset && x.offset < end && x.cls == "moPlaneRef_w")
                && recs.iter().any(|x| x.offset > r.offset && x.offset < end && x.cls == "moDraftSurfIdRep_c");
            if f.draft_record.is_some() {
                // the record gives the neutral plane, the pull and a point on each face
            } else if deg.is_none_or(|a| a == 0.0)
                || (!has_surface_reference && (neutral.is_none() || faces.is_empty())) {
                f.kind = "tbd".into();
                f.reason = "draft's angle or faces not read".into();
            } else if faces.len() > 1 {
                // (one face is what the rebuild tries)
                f.kind = "tbd".into();
                f.reason = "draft of several faces not converted yet".into();
            }
            f.draft_faces = faces;
        } else if cls == "moShell_c" {
            // a shell: KeyWords' D1 its thickness; the face it opens named like a mirror's
            f = Feature::new("shell", nm, r.offset, cls);
            let d1 = kw_feature(&kw, nm).and_then(|i| kw_dims(&i).into_iter().find(|d| d.0 == "D1")).map(|d| d.1);
            f.thin_mm = d1.and_then(|t| kw_length(Some(&t), b, r.offset, end, &mut unit));
            f.mirror_face = first_face(b, r.offset, end, &fids, fid(b, r));
            let missing_thickness = f.thin_mm.is_none_or(|v| v == 0.0);
            let missing_face = f.mirror_face.is_none();
            if missing_thickness || missing_face {
                f.kind = "tbd".into();
                f.reason = match (missing_thickness, missing_face) {
                    (true, true) => "shell's thickness and opening face not read".into(),
                    (true, false) => "shell's thickness not read".into(),
                    (false, true) => "shell's opening face not read".into(),
                    (false, false) => unreachable!(),
                };
            }
        } else if ["moCosmeticThread_c", "moRefAxis_c", "moRefPoint_c", "moSensor_c", "moHelix_c", "moRefCurve_c", "moSketchBitmap_c", "moExtObject_c", "moDatumTarget_c", "moCoordSys_c", "moFR_c", "moInkMarkupView_c", "moExtensionLineIndicator_c", "moNativeConfigurationTableFeature_c", "moDesignTableFeature_c"].contains(&cls) {
            f = Feature::new("absorbed", nm, r.offset, cls);
            f.reason = format!("{cls}: reference geometry or annotation, no solid; not converted yet");
        } else if let Some(container) = weldment_container(nm, r.offset, cls) {
            f = container;
        } else if cls == "moWeldMemberFeat_c" {
            f = Feature::new("tbd", nm, r.offset, cls);
            let reference_end = named.iter().skip(n + 1).find(|(_, next, _)| next.cls == SKETCH || next.cls == "mo3DProfileFeature_c")
                .map_or(end, |(_, next, _)| next.offset);
            match read_frame_member(b, &raw_recs, r.offset, end, reference_end, nm, &kw, &kw_saved_types, &out, &mut unit) {
                Ok((path, member)) => {
                    f.kind = "framemember".into();
                    f.path = Some(path);
                    f.frame_member = Some(member);
                    f.reason.clear();
                }
                Err(reason) => f.reason = format!("structural member: {reason}"),
            }
        } else if cls == "moExtFeature_c" || cls == "moExtFeatureList_c" {
            // the references a part edited in an assembly keeps to it (named after the assembly's
            // file): no solid of their own; the sketches and features using them are read as
            // they are written
            f = Feature::new("absorbed", nm, r.offset, cls);
            f.reason = format!("{cls}: references kept to the assembly the part was edited in, no solid");
        } else if cls == "moSolidToSheetMetal_c" {
            // a solid made sheet metal: a face of it fixed and the edges round it bends (the
            // rebuild finds them), the sheet's thickness and radius the part's settings
            f = Feature::new("sheetconvert", nm, r.offset, cls);
            // its rip sketches: the sketches just before it that nothing takes as its profile (a
            // sketch whose lines each another of them, with fewer, has too left out: the lines
            // once)
            let used: HashSet<String> = out.iter().filter_map(|x| x.profile.clone()).collect();
            let mut cands: Vec<&Feature> = Vec::new();
            for x in out.iter().rev() {
                if x.kind == "sketch" {
                    if !used.contains(&x.name) {
                        cands.push(x);
                    }
                } else if !(x.kind == "absorbed" || x.kind == "sheetrule") {
                    break;
                }
            }
            cands.reverse();
            let segs = |x: &Feature| -> Vec<[(i64, i64); 2]> {
                let Some(sk) = x.sketch.as_ref() else { return vec![] };
                let at = |k: &u32| sk.points.get(k).map(|p| ((p.0 * 1e6).round() as i64, (p.1 * 1e6).round() as i64));
                sk.lines.iter().filter_map(|l| {
                    let (a, b) = (at(&l.0)?, at(&l.1)?);
                    Some(if a <= b { [a, b] } else { [b, a] })
                }).collect()
            };
            for x in &cands {
                let mine = segs(x);
                let elsewhere = |s: &[(i64, i64); 2]| cands.iter().any(|y| y.name != x.name && segs(y).len() < mine.len() && segs(y).contains(s));
                if !mine.is_empty() && !mine.iter().all(elsewhere) {
                    f.rips.push(x.name.clone());
                }
            }
            if !out.iter().any(|x| x.kind == "sheetrule") {
                f.kind = "tbd".into();
                f.reason = "solid made sheet metal with no sheet metal settings read".into();
            }
        } else if cls == "moCombineBodies_c" {
            // Its operation and bodies are read (combines.rs), but not which body of the design
            // each is, so it isn't written: joining every boss instead can give another solid.
            f = Feature::new("tbd", nm, r.offset, cls);
            (f.combine, f.combine_bodies) = super::combines::read_combine(b, r.offset, end);
            f.reason = super::combines::reason(f.combine, &f.combine_bodies);
            if !f.combine_bodies.is_empty() {
                f.kind = "combine".into(); // (which of the design's bodies: tried in the rebuild)
                f.reason = String::new();
            }
        } else if cls == "moSweep_c" || cls == "moSweepCut_c" {
            // a sweep: a profile and a path, the two sketches before it (the profile the one
            // with a closed loop; the search tries them the other way round too)
            f = Feature::new(if cls == "moSweep_c" { "sweep" } else { "sweepcut" }, nm, r.offset, cls);
            let two: Vec<usize> = out.iter().enumerate().filter(|(_, x)| x.kind == "sketch").map(|(i, _)| i).collect();
            if let Some((dim, shown)) = circular_profile(&kw, nm) {
                let mm = kw_length(Some(&shown), b, r.offset, end, &mut unit);
                if let (Some(mm), Some(&path)) = (mm.filter(|d| *d > 0.0), two.last()) {
                    f.path = Some(out[path].name.clone());
                    f.circle_mm = Some(mm);
                    f.thread.insert("dim".into(), json!(dim));
                    out[path].sketch.as_mut().unwrap().used = true;
                    // the path's plane may be written after the sketch, among its own records
                    // (a rotation there is the plane it is drawn on)
                    for (o, nc) in plane_refs(b, &recs, out[path].offset, r.offset).into_iter().rev() {
                        let (pl, how) = plane_from_ref(b, &recs, o, nc, &by_id, &by_off);
                        let own = how == "rotation in the plane reference";
                        add_got(out[path].sketch.as_mut().unwrap(), pl, &format!("plane reference after the path sketch: {how}"), own);
                    }
                } else {
                    f.kind = "tbd".into();
                    f.reason = "circular sweep's diameter or path not read".into();
                }
            } else if two.len() >= 2 {
                let (a, c) = (two[two.len() - 2], two[two.len() - 1]);
                let closed = |i: usize| !crate::design::profile_loops(out[i].sketch.as_ref().unwrap()).is_empty();
                // a helix drawn after both sketches goes round the later one, a circle: that is
                // the path, and the sketch before it the profile
                let late = out[c].sketch.as_ref().is_some_and(helix_circle)
                    && helix_dimensions(b, out[c].offset, r.offset, &kw).is_some();
                let (prof, path) = if late || closed(a) && !closed(c) { (a, c) } else { (c, a) };
                f.profile = Some(out[prof].name.clone());
                f.path = Some(out[path].name.clone());
                if late || out[path].offset < out[prof].offset {
                    let upto = if late { r.offset } else { out[prof].offset };
                    if let Some(helix) = helix_dimensions(b, out[path].offset, upto, &kw) {
                        if helix.is_some() && helix_circle(out[path].sketch.as_ref().unwrap()) {
                            f.helix = helix;
                        } else {
                            f.kind = "tbd".into();
                            f.reason = "helix dimensions or circular path not read".into();
                        }
                    }
                }
                out[prof].sketch.as_mut().unwrap().used = true;
                out[path].sketch.as_mut().unwrap().used = true;
                // a profile can't lie along its path's plane, so one of the two planes read is
                // wrong: the path's may be written after the sketch, among its own records
                let normal = |i: usize| out[i].sketch.as_ref().unwrap().planes.first().map(|p| p.0 .0[2]);
                if f.helix.is_none() && normal(prof).zip(normal(path)).is_some_and(|(a, c)| (a[0] * c[0] + a[1] * c[1] + a[2] * c[2]).abs() > 0.999) {
                    for (o, nc) in plane_refs(b, &recs, out[path].offset, r.offset).into_iter().rev() {
                        let (pl, how) = plane_from_ref(b, &recs, o, nc, &by_id, &by_off);
                        add_got(out[path].sketch.as_mut().unwrap(), pl, &format!("plane reference after the path sketch: {how}"), false);
                    }
                }
            } else {
                f.kind = "tbd".into();
                f.reason = "sweep's profile and path not found".into();
            }
        } else if matches!(cls, "moBlend_c" | "moBlendCut_c" | "moNetBlend_c" | "moNetBlendCut_c") {
            // a loft: its profile sketches in order, and the sketches of its guide curves
            f = Feature::new(if cls.ends_with("Cut_c") { "loftcut" } else { "loft" }, nm, r.offset, cls);
            let ids: Vec<u32> = out.iter().filter(|x| x.kind == "sketch").map(|x| x.fid).collect();
            let (sections, guides) = super::lofts::read_loft(b, &recs, r.offset, end, &ids, cls.starts_with("moNet"));
            let mut names = |ids: &[u32]| -> Vec<String> {
                ids.iter().filter_map(|&id| {
                    let x = out.iter_mut().find(|x| x.kind == "sketch" && x.fid == id)?;
                    x.sketch.as_mut()?.used = true;
                    Some(x.name.clone())
                }).collect()
            };
            f.sections = names(&sections);
            f.guides = names(&guides);
            super::lofts::planes_on_guides(&mut out, &f.sections, &f.guides);
            // one profile a sketch and the other a face of the body
            if f.sections.len() < 2 && f.guides.is_empty() && !cls.starts_with("moNet") {
                // (with a face profile, a record may name its sketch as a boundary's does)
                let named = if f.sections.is_empty() { super::lofts::read_loft(b, &recs, r.offset, end, &ids, true).0 } else { vec![] };
                let tags = class_tags(&recs);
                let mut faces: Vec<FaceRef> = Vec::new();
                for (at, stop) in super::lofts::face_profiles(&recs, r.offset, end) {
                    let Some(m) = face_ref_at(b, stop, at) else { continue };
                    let face = FaceRef { side: tags.get(&(m.0 as u32)).is_none_or(|c| c != "moEndFaceSurfIdRep_c"), fid: m.1, v: m.2 };
                    if out.iter().any(|x| x.fid == face.fid) && !faces.contains(&face) {
                        faces.push(face);
                    }
                }
                if faces.len() == 1 && !faces[0].side && f.sections.len() + named.len() == 1 {
                    f.section_face = Some(faces[0]);
                    if let Some(x) = named.first().and_then(|&id| out.iter_mut().find(|x| x.kind == "sketch" && x.fid == id)) {
                        x.sketch.as_mut().unwrap().used = true;
                        f.sections.push(x.name.clone());
                    }
                }
                // a sketch and the edge of an extrusion's cap: its records name only faces beside
                // it, all of that one extrusion (which cap: tried in the rebuild)
                if f.section_face.is_none() && faces.is_empty() {
                    let only = if f.sections.is_empty() { super::lofts::named_sketch(b, r.offset, end, &ids) } else { None };
                    let (mut at, mut sources) = (r.offset, Vec::new());
                    while let Some(m) = face_ref_at(b, end, at) {
                        at = m.4 + 1;
                        if out.iter().any(|x| x.fid == m.1 && (x.kind == "boss" || x.kind == "cut")) && !sources.contains(&m.1) {
                            sources.push(m.1);
                        }
                    }
                    if sources.len() == 1 && (f.sections.len() == 1 || only.is_some()) {
                        f.section_face = Some(FaceRef { side: true, fid: sources[0], v: 0 });
                        if let Some(x) = only.and_then(|id| out.iter_mut().find(|x| x.kind == "sketch" && x.fid == id)) {
                            x.sketch.as_mut().unwrap().used = true;
                            f.sections.push(x.name.clone());
                        }
                    }
                }
            }
            if f.sections.len() + usize::from(f.section_face.is_some()) < 2 {
                f.kind = "tbd".into();
                f.reason = "loft's profiles not read".into();
            }
        } else if cls == "moOffsetRefSurface_c" {
            f = Feature::new("tbd", nm, r.offset, cls);
            let d1: Vec<(String, String)> = kw_feature_own(&kw, nm)
                .map(|inner| kw_dims(&inner).into_iter().filter(|d| d.0 == "D1").collect())
                .unwrap_or_default();
            if d1.len() == 1 {
                f.surface_offset_mm = surface_offset_distance_mm(b, &recs, r.offset, end, &d1[0].1);
            }
            f.reason = if d1.len() != 1 || f.surface_offset_mm.is_none() {
                "surface offset's unique D1 length parameter not read".into()
            } else {
                "surface offset's face and two edge selectors not resolved".into()
            };
        } else if cls == "moExtendRefSurface_c" {
            f = Feature::new("tbd", nm, r.offset, cls);
            let d1: Vec<(String, String)> = kw_feature_own(&kw, nm)
                .map(|inner| kw_dims(&inner).into_iter().filter(|d| d.0 == "D1").collect())
                .unwrap_or_default();
            if d1.len() == 1 {
                f.surface_extend_mm = surface_offset_distance_mm(b, &recs, r.offset, end, &d1[0].1);
            }
            f.reason = if d1.len() != 1 || f.surface_extend_mm.is_none() {
                "surface extend's unique D1 length parameter not read".into()
            } else {
                "surface extend's face and two edge selectors not resolved".into()
            };
        } else if cls == "moThicken_c" {
            // thicken: with no thickness in KeyWords, the volume a closed surface bounds taken out
            // of the solid or added to it (which, and which body is the surface, the rebuild
            // finds); a surface made thick by a thickness isn't converted yet
            f = Feature::new("thicken", nm, r.offset, cls);
            let d1 = kw_feature_own(&kw, nm).and_then(|i| kw_dims(&i).into_iter().find(|d| d.0 == "D1"));
            if let Some((_, shown)) = d1 {
                let mut thickness_unit = unit;
                f.surface_thickness_mm = thickness_unit.is_some().then(|| kw_length(Some(&shown), b, r.offset, end, &mut thickness_unit)).flatten()
                    .filter(|v| v.is_finite() && *v != 0.0);
                let source_id = thicken_surface_body_id(b, &recs, r.offset, end);
                f.surface_source = source_id.and_then(|id| surface_source(&out, id));
                if f.surface_thickness_mm.is_some() && f.surface_source.is_some() {
                    f.kind = "surface_thicken".into();
                } else {
                    f.kind = "tbd".into();
                    f.reason = if f.surface_thickness_mm.is_none() {
                        "surface thicken's D1 thickness or display unit not read".into()
                    } else {
                        "surface thicken's referenced surface feature not read uniquely".into()
                    };
                }
            } else if kw_feature_own(&kw, nm).is_some_and(|i| !kw_dims(&i).is_empty()) {
                f.kind = "tbd".into();
                f.reason = "surface thicken's D1 thickness not read".into();
            }
        } else if cls == "moDeleteBody_c" {
            // delete or keep bodies: which bodies go is chosen in the rebuild (each body so far, or
            // all but one)
            f = Feature::new("deletebody", nm, r.offset, cls);
        } else if cls == "moScale_c" {
            // a scale: its factors are the first three doubles in its record that are all sizes;
            // what it scales about is chosen in the rebuild
            f = Feature::new("scale", nm, r.offset, cls);
            f.scale = scale_factors(b, r.offset, end);
            if f.scale.is_none() {
                f.kind = "tbd".into();
                f.reason = "scale's factors not read".into();
            }
        } else if cls == "moMoveCopyBody_c" {
            // a body moved: a rotation (9 doubles), 8 bytes, the translation (3 doubles, m)
            f = Feature::new("move", nm, r.offset, cls);
            match body_move(b, r.offset, end) {
                None => {
                    f.kind = "tbd".into();
                    f.reason = "body move's transform not read".into();
                }
                Some((rot, t)) => {
                    f.rotation = Some(rot);
                    f.translate = Some(t.map(|x| x * 1000.0));
                }
            }
        } else if cls == GUSSET {
            // a gusset: the profile it draws for itself (the sketch recorded right after it),
            // extruded by its thickness, D1
            f = Feature::new("boss", nm, r.offset, cls);
            let own = named.get(n + 1).filter(|x| x.1.cls == SKETCH);
            let stop = named.get(n + 2).map_or(b.len(), |x| x.1.offset);
            let d1 = kw_element(&kw, nm).map(|i| kw_dims(&i)).unwrap_or_default().into_iter().find(|d| d.0 == "D1").map(|d| d.1);
            f.depth_mm = d1.and_then(|t| kw_length(Some(&t), b, r.offset, stop, &mut unit)).filter(|&v| v > 0.0);
            f.end_type = Some(0);
            f.mid_plane = true;
            f.own_body = true; // (SolidWorks keeps a gusset a body of its own)
            f.profile = own.map(|x| x.2.clone());
            if f.depth_mm.is_none() || f.profile.is_none() {
                f.kind = "tbd".into();
                f.reason = "gusset's thickness or profile not read".into();
            }
        } else if cls == "moRib_c" {
            // its thickness, the side of its sketch the wall lies on and the sketch (ribs.rs)
            f = Feature::new("rib", nm, r.offset, cls);
            let dims: Vec<String> = kw_feature_own(&kw, nm).map(|i| kw_dims_any(&i)).unwrap_or_default().into_iter().map(|d| d.0).collect();
            // D3 is the angle of its draft
            let shown = kw_feature_own(&kw, nm).map(|i| kw_dims_any(&i)).unwrap_or_default();
            f.draft_deg = extrude_drafts(|k| shown.iter().find(|d| d.0 == k && unescape(&d.1).ends_with('°')).map(|d| d.1.clone()), b, r.offset, end)
                .and_then(|d| d[0])
                .filter(|&a| a != 0.0);
            super::ribs::read_rib(&mut f, b, r.offset, end, &dims, &mut out, last_sketch);
        } else if cls == "moMoveFace_c" {
            // a move face (offset): KeyWords' D1 its distance. Which faces are found from the
            // part's own solid (search). (A draft is read above, from its records.)
            f = Feature::new("moveface", nm, r.offset, cls);
            let dims: Vec<(String, String)> = kw_feature(&kw, nm).map(|i| kw_dims(&i)).unwrap_or_default();
            let d1 = dims.iter().find(|d| d.0 == "D1").map(|d| d.1.clone());
            if dims.len() == 1 {
                // an offset; a translate or rotate names more

                f.move_mm = d1.as_deref().and_then(|t| kw_length(Some(t), b, r.offset, end, &mut unit)).filter(|&v| v != 0.0);
            }
            if f.move_mm.is_none() {
                f.kind = "tbd".into();
                f.reason = "move face's distance not read".into();
            }
        } else if cls == "moDome_c" {
            f = Feature::new("dome", nm, r.offset, cls);
            let d1 = kw_feature(&kw, nm).and_then(|i| kw_dims(&i).into_iter().find(|d| d.0 == "D1")).map(|d| d.1);
            f.dome_mm = d1.and_then(|t| kw_length(Some(&t), b, r.offset, end, &mut unit)).filter(|&v| v != 0.0);
            if f.dome_mm.is_none() {
                f.kind = "tbd".into();
                f.reason = "dome's height not read".into();
            }
        } else if let Some(kind) = pattern_kind(cls) {
            // counts and spacings are KeyWords' dimensions: D1 count, D3 spacing / angle, D2 the
            // second count, D4 the second spacing
            f = Feature::new("pattern", nm, r.offset, cls);
            let dims: Vec<(String, String)> = kw_feature_own(&kw, nm).map(|i| kw_pattern_dims(&i)).unwrap_or_default();
            let mut dmap: HashMap<String, String> = dims.iter().cloned().collect();
            if kind == "linear" {
                if let Some((count, spacing)) = fixed_pattern_dims(&dims) {
                    dmap.entry("D1".into()).or_insert(count);
                    dmap.entry("D3".into()).or_insert(spacing);
                }
            }
            let mut held = super::patterns::recorded_values(b, r.offset, end, kind);
            // both dimensions renamed: neither KeyWords nor the record has them as D1 and D3
            if kind == "linear" && !dmap.contains_key("D1") && !dmap.contains_key("D3") && held.count1.is_none() {
                let shown = kw_feature_own(&kw, nm).map(|i| kw_dims_any(&i)).unwrap_or_default();
                if let Some((count, spacing)) = c0.as_ref().and_then(|(c, ..)| super::patterns::renamed_values(c, &shown)) {
                    let text = shown.iter().find(|(_, v)| v.parse() != Ok(count));
                    dmap.insert("D1".into(), count.to_string());
                    dmap.insert("D3".into(), text.map_or_else(|| count.to_string(), |x| x.1.clone()));
                    (held.count1, held.spacing1) = (Some(f64::from(count)), Some(spacing));
                } else if let Some((count, spacing)) = super::patterns::renamed_as_shown(&shown) {
                    dmap.insert("D1".into(), count.to_string());
                    dmap.insert("D3".into(), spacing);
                    held.count1 = Some(f64::from(count));
                }
            }
            let val = |k: &str| dmap.get(k).and_then(|v| first_number(&unescape(v), true));
            let angle = dims.iter().find(|(_, v)| unescape(v).contains('°')).and_then(|(k, _)| val(k));
            let some = |x: Option<f64>| x.filter(|&v| v != 0.0);
            let count1 = some(val("D1")).or(held.count1).or(val("D1"));
            let angle = some(angle).or(held.angle).or(angle);
            let mut spacing1 = None;
            f.pattern.insert("kind".into(), json!(kind));
            f.pattern.insert("count1".into(), num_or_null(count1));
            let mut second = false;
            if kind == "circular" {
                f.pattern.insert("angle".into(), num_or_null(angle));
            } else {
                // the record's own spacing where it rounds to the one shown: a shown `2` alone
                // would also take another length near it
                let mut length = |k: &str, v: Option<f64>| {
                    let shown = dmap.get(k).map(|s| s.as_str());
                    v.filter(|&v| shown_as(shown, v)).or_else(|| kw_length(shown, b, r.offset, end, &mut unit))
                };
                spacing1 = length("D3", held.spacing1);
                let count2 = some(val("D2")).or(held.count2.filter(|&n| n > 1.0));
                let spacing2 = count2.and_then(|_| length("D4", held.spacing2));
                second = count2.is_some_and(|n| n > 1.0);
                f.pattern.insert("spacing1".into(), num_or_null(spacing1));
                f.pattern.insert("count2".into(), num_or_null(count2));
                f.pattern.insert("spacing2".into(), num_or_null(spacing2));
            }
            if kind != "curve" {
                for (k, v) in super::patterns::placement(b, r.offset, end, kind, second) {
                    f.pattern.insert(k.into(), v);
                }
            }
            if kind == "curve" {
                f.path = straight_pattern_path(b, r.offset, end, &out);
                f.pattern.insert("kind".into(), json!("linear"));
                if f.path.is_none() {
                    f.path = curved_pattern_path(b, r.offset, end, &out);
                    if f.path.is_some() {
                        f.pattern.insert("kind".into(), json!("path"));
                    }
                }
                // A curve pattern may name a spline or a sketch already used elsewhere.
                // Its unique serialized sketch reference is still authoritative for the path.
                if f.path.is_none() {
                    f.path = referenced_sketch(b, r.offset, end, &out, |_| true);
                    if f.path.is_some() {
                        f.pattern.insert("kind".into(), json!("path"));
                    }
                }
            }
            if kind == "sketch" {
                f.pattern.insert(
                    "grid_sketch".into(),
                    referenced_sketch(b, r.offset, end, &out, |_| true).map_or(Value::Null, |name| json!(name)),
                );
            }
            let skip = skipped_copies(b, &recs, r.offset, end);
            if !skip.is_empty() {
                f.pattern.insert("skip".into(), json!(skip));
            }
            let zero = |x: Option<f64>| x.is_none_or(|v| v == 0.0);
            if kind == "curve" && (zero(count1) || zero(spacing1) || f.path.is_none()) {
                f.kind = "tbd".into();
                f.reason = "curve pattern's path, count or spacing not read".into();
            } else if kind != "sketch" && (zero(count1) || (kind == "circular" && zero(angle)) || (kind == "linear" && zero(spacing1))) {
                f.kind = "tbd".into();
                f.reason = "pattern's counts not read".into();
            }
        } else if cls == THREAD {
            // a modelled thread: `<MOD-DIAM>4` the diameter; of the other lengths the smaller is
            // the pitch, the larger the length
            f = Feature::new("thread", nm, r.offset, cls);
            let all = Regex::new(r#"<Dimension Name="D\d+">([^<]*)</Dimension>"#).unwrap();
            let dims: Vec<String> = kw_feature(&kw, nm).map(|i| all.captures_iter(&i).map(|c| c[1].to_string()).collect()).unwrap_or_default();
            let mut lengths: Vec<f64> = Vec::new();
            for v in dims {
                let v = unescape(&v);
                let Some(num) = first_number(&v, true) else { continue };
                if v.contains('°') {
                    continue;
                }
                let mm = kw_length(Some(&v.replace("<MOD-DIAM>", "")), b, r.offset, end, &mut unit).unwrap_or(num);
                if v.contains("MOD-DIAM") {
                    f.thread.insert("diameter".into(), json!(mm));
                } else {
                    lengths.push(mm);
                }
            }
            let has_d = f.thread.contains_key("diameter");
            if lengths.len() >= 2 && has_d {
                let lo = lengths.iter().copied().fold(f64::INFINITY, f64::min);
                let hi = lengths.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                f.thread.insert("pitch".into(), json!(lo));
                f.thread.insert("length".into(), json!(hi));
            } else if lengths.len() == 1 && has_d {
                f.thread.insert("pitch".into(), json!(lengths[0]));
            } else {
                f.kind = "tbd".into();
                f.reason = "thread's sizes not read".into();
            }
        } else if MIRRORS.contains(&cls) {
            f = Feature::new("mirror", nm, r.offset, cls);
            f.mirror_face = first_face(b, r.offset, end, &fids, fid(b, r));
            for (o, nc) in plane_refs(b, &recs, r.offset, end) {
                match plane_from_ref(b, &recs, o, nc, &by_id, &by_off).0 {
                    Some(Got::One(p)) => f.mirror_planes.push(p),
                    Some(Got::Many(v)) => f.mirror_planes.extend(v),
                    None => {}
                }
            }
        } else if cls == "moSplit_c" {
            // a split: its tool a plane its record names, else a line of the sketch before it;
            // the piece it keeps is chosen in the rebuild
            f = Feature::new("split", nm, r.offset, cls);
            for (o, nc) in plane_refs(b, &recs, r.offset, end) {
                match plane_from_ref(b, &recs, o, nc, &by_id, &by_off).0 {
                    Some(Got::One(p)) => f.mirror_planes.push(p),
                    Some(Got::Many(v)) => f.mirror_planes.extend(v),
                    None => {}
                }
            }
            if f.mirror_planes.is_empty() {
                let (explicit, profile) = k.map_or((false, None), |k| split_profile(b, &recs, k, end, &out));
                let (face_present, face) = k.map_or((false, None), |k| split_face_ref(b, &recs, k, end, &out));
                if explicit {
                    let same = last_sketch.is_some_and(|i| Some(&out[i].name) == profile.as_ref()
                        && out[i].sketch.as_ref().is_some_and(|s| !s.used));
                    let source = profile.as_ref().and_then(|p| out.iter().find(|x| &x.name == p))
                        .and_then(|x| x.sketch.as_ref());
                    let single = source.is_some_and(single_split_curve);
                    let whole = k.is_some_and(|k| split_whole_profile(&recs, k, end));
                    let chain = whole && source.is_some_and(|s| !split_curve_chain(s).is_empty());
                    f.split_chain = chain;
                    f.profile = if single || chain || (same && !whole) { profile } else { None };
                }
                else if face_present { f.mirror_face = face; }
                else {
                    f.profile = last_sketch.and_then(|li| out[li].sketch.as_ref()
                        .filter(|s| !s.used && !split_curve_ids(s).is_empty()).map(|_| out[li].name.clone()));
                }
                if f.profile.is_none() && f.mirror_face.is_none() {
                    f.kind = "tbd".into();
                    f.reason = "split's tool (plane, sketch or face) not read".into();
                }
            }
        } else if IMPORTED.contains(&cls) {
            // it converts as SolidCraft's import of the body, as it was imported (kept under the
            // feature's name among the local bodies)
            f = Feature::new("import", nm, r.offset, cls);
            if local.is_none() {
                local = Some(crate::step::local_bodies(sw));
            }
            f.import_body = local.as_ref().and_then(|l| l.get(nm.as_str()).cloned());
        } else if cls == "moRefPlane_c" {
            f = Feature::new("plane", nm, r.offset, cls);
            f.frame = by_off.get(&r.offset).copied();
            if f.frame.is_none() {
                f.kind = "tbd".into();
                f.reason = "plane's placement not read".into();
            }
        } else if cls == "moSurfCut_c" {
            // a cut with a surface: the cutting surface is only in the saved solid (the faces
            // tagged with this feature's id), not decoded from the record. Copying it would be
            // reconstructing the answer. Left TBD until genuinely decoded (see Python)
            f = Feature::new("tbd", nm, r.offset, cls);
            f.reason = "surface cut: its surface is only in the saved solid, not decoded from the record yet".into();
        } else if is_3d && out.last().is_some_and(|x| x.cls == HOLE) {
            // a Hole Wizard hole's 3D placement sketch: its points become a sketch of points on a
            // plane through them
            // the points its point records flag as the hole's (2) first, then those flagged 1 or
            // 2, then all, the first set that lies on one plane; without such records, the
            // triples written twice
            let recs = point_records_3d(b, r.offset, end);
            let mut sets: Vec<Vec<([f64; 3], u8)>> = Vec::new();
            if recs.is_empty() {
                sets.push(points_3d(b, r.offset, end).into_iter().map(|p| (p, 0)).collect());
            } else {
                for keep in [&[2u8][..], &[1, 2], &[]] {
                    let s: Vec<([f64; 3], u8)> = recs.iter().copied().filter(|(_, fl)| keep.is_empty() || keep.contains(fl)).collect();
                    if !s.is_empty() && !sets.contains(&s) {
                        sets.push(s);
                    }
                }
            }
            let held = super::spatial::hole_placement(nm, r.offset, &sk3, None);
            let own: Vec<[f64; 3]> = if held.is_none() {
                sk3.points.iter().filter(|p| p.id != super::spatial::NO_ID && p.kind == 1).map(|p| p.xyz).collect()
            } else {
                vec![]
            };
            if !own.is_empty() {
                sets.insert(0, own.iter().map(|p| (*p, 2)).collect());
            }
            let placed = held.or_else(|| sets.iter().find_map(|s| {
                let pts: Vec<[f64; 3]> = s.iter().map(|x| x.0).collect();
                let mut sk = placement_from_3d(nm, r.offset, &pts)?;
                for (k, (_, fl)) in s.iter().enumerate() {
                    sk.point_flags.insert(k as u32 + 1, *fl);
                }
                Some(sk)
            }));
            match placed {
                None => {
                    f = Feature::new("tbd", nm, r.offset, cls);
                    f.reason = "3D sketch: its points not read, or not on one plane".into();
                    // (a hole on a face that isn't a plane: its points stay 3D, see place_holes)
                    f.points3d = points_3d_found(b, r.offset, end);
                }
                Some(mut sk) => {
                    sk.end = end;
                    f = Feature::new("sketch", nm, r.offset, cls);
                    f.sketch = Some(sk);
                }
            }
            f.placed3d = Some(sk3.clone()).filter(|_| !own.is_empty());
        } else if is_3d {
            // a 3D sketch: a profile on a 3D surface (not a plane), used for sweep paths,
            // 3D patterns, etc. Its points are read from the record; the sketch is written
            // as a regular sketch with points (the surface is chosen in the rebuild)
            let pts = points_3d_found(b, r.offset, end);
            let lines = super::spatial::read_spatial_lines(b, r.offset, end, &tags);
            let spatial = super::spatial::drawn_sketch(nm, r.offset, &sk3, lines);
            match spatial.or_else(|| if pts.is_empty() { None } else { placement_from_3d(nm, r.offset, &pts) }) {

                None => {
                    f = Feature::new("tbd", nm, r.offset, cls);
                    f.reason = "3D sketch: its points not read, or not on one plane".into();
                    f.points3d = pts;
                }
                Some(mut sk) => {
                    sk.end = end;
                    f = Feature::new("sketch", nm, r.offset, cls);
                    f.sketch = Some(sk);
                }
            }
        } else {
            f = Feature::new("tbd", nm, r.offset, cls);
            f.reason = format!("{cls} not converted yet");
        }
        if cls != SKETCH && cls != "moSketchBitmap_c" {
            if let Some(li) = last_sketch {
                if !out[li].sketch.as_ref().unwrap().used {
                    // every feature is preceded by the plane of the sketch it uses
                    out[li].sketch.as_mut().unwrap().used = true;
                    let prev = if n > 0 { named[n - 1].1.offset } else { 0 };
                    let refs = plane_refs(b, &recs, prev, r.offset);
                    if let Some(&(o, nc)) = refs.last() {
                        let (pl, how) = plane_from_ref(b, &recs, o, nc, &by_id, &by_off);
                        if pl.is_some() {
                            add_got(out[li].sketch.as_mut().unwrap(), pl, &format!("plane of the feature using it: {how}"), old_file);
                        }
                    }
                }
            }
        }
        if (f.kind == "boss" || f.kind == "cut") && matches!(f.end_type, Some(3..=5)) {
            if let Some(k) = k {
                (f.end_plane, f.end_point) = super::endrefs::read_end_reference(b, &recs, k, end, &by_id);
                let sketches: HashSet<u32> = out.iter().filter(|x| x.sketch.is_some()).map(|x| x.fid).collect();
                f.end_points = super::endrefs::read_end_points(b, &recs, k, end, &sketches);
                f.end_face = super::endrefs::read_end_face(b, &recs, k, end, &out);
            }
            if matches!(f.end_type, Some(3 | 4)) {
                f.through_all = false;
                f.depth_mm = None;
            }
        }
        f.bbox_center_mm = bbox_center_mm(b, &recs, r.offset, end);
        f.fid = fid(b, r);
        // Spatial placement sketches do not replace the last planar profile; a 3D sketch read as
        // loops on a plane is one.
        let flat = cls == "mo3DProfileFeature_c" && f.sketch.as_ref().is_some_and(|s| !s.lines.is_empty() && s.spatial_lines.is_empty());
        let is_sketch = (cls == SKETCH || flat) && f.kind == "sketch";
        out.push(f);
        if is_sketch {
            last_sketch = Some(out.len() - 1);
        }
    }
    // a gusset's profile is recorded after it: put before it, as the sketch an extrude takes is
    for k in 0..out.len().saturating_sub(1) {
        if out[k].cls == GUSSET && out[k + 1].kind == "sketch" && out[k].profile.as_ref() == Some(&out[k + 1].name) {
            out[k + 1].sketch.as_mut().unwrap().used = true;
            out.swap(k, k + 1);
        }
    }
    let config = stream.strip_prefix("Contents/Config-").and_then(|s| s.strip_suffix("-ResolvedFeatures")).and_then(|s| s.parse().ok()).unwrap_or(0);
    let hidden = crate::visibility::hidden_features(sw.streams.get(crate::visibility::STREAM).map_or(&[][..], |b| b), config);
    for f in &mut out {
        f.hidden = hidden.contains(&f.fid);
    }
    shared_sketches(&mut out);
    // the first sketch with no plane reference at all: the three standard planes, for the
    // rebuild check to choose between (see the Python)
    if let Some(first) = out.iter_mut().find(|f| f.kind == "sketch") {
        let sk = first.sketch.as_mut().unwrap();
        if sk.planes.is_empty() && !(sk.lines.is_empty() && sk.arcs.is_empty() && sk.circles.is_empty() && sk.splines.is_empty()) {
            for fr in STANDARD_PLANES {
                sk.add_plane(&(fr, [0.0, 0.0, 0.0]), "no plane reference: a standard plane tried", false);
            }
        }
    }
    // a plane offset from one of the planes through the origin keeps its offset in its own axes
    // (seen: a plane 147.5 mm off the right plane, read as 147.5 mm along z): each sketch plane
    // whose origin is off the origin is also tried with it as a point in the plane's own axes
    for f in out.iter_mut().filter(|f| f.kind == "sketch") {
        let sk = f.sketch.as_mut().unwrap();
        let more: Vec<(Frame, String)> = sk
            .planes
            .iter()
            .filter(|((_, t), _)| t.iter().any(|c| c.abs() > 1e-12))
            .map(|((r, t), how)| {
                let o = [0, 1, 2].map(|k| t[0] * r[0][k] + t[1] * r[1][k] + t[2] * r[2][k]);
                ((*r, o), format!("{how}, its offset in the plane's axes"))
            })
            .collect();
        for (p, how) in more {
            sk.add_plane(&p, &how, false);
        }
    }
    sweep_profiles_across(&mut out);
    // a sketch keeps its own transform (where its axes and origin are in the model): that is the
    // plane it is on, ahead of the plane references written around it
    for f in out.iter_mut().filter(|f| f.kind == "sketch") {
        let sk = f.sketch.as_mut().unwrap();
        // (the one that closes the sketch's record; dimensions keep transforms too, further in)
        let close = sk.end.saturating_sub(184).max(sk.offset);
        if let Some(&own) = super::planes::sketch_transforms(b, close, sk.end).last() {
            sk.planes.insert(0, (own, "the sketch's own transform".into()));
        }
    }
    // a sketch keeps its transform too, which says how it is turned in its plane and where its
    // origin is on it: the last one facing as the first plane does, at that plane's height, is
    // kept for a part nothing else rebuilds
    for f in out.iter_mut().filter(|f| f.kind == "sketch") {
        let sk = f.sketch.as_mut().unwrap();
        let Some(&((r, t), _)) = sk.planes.first() else { continue };
        let n = r[2];
        let along = |a: [f64; 3], c: [f64; 3]| (0..3).map(|k| a[k] * c[k]).sum::<f64>();
        let found = super::planes::sketch_transforms(b, sk.offset, sk.end).into_iter().rev().find(|(x, _)| along(x[2], n).abs() > 1.0 - 1e-9);
        let Some((axes, o)) = found else { continue };
        let shift = along(t, n) - along(o, n);
        sk.kept_plane = Some((axes, [0, 1, 2].map(|k| o[k] + shift * n[k])));
    }
    // a sketch whose own origin is not where the model's falls on its plane keeps the model's as a
    // point of outside geometry: geometry drawn on that point also has its plane tried shifted so
    for f in out.iter_mut().filter(|f| f.kind == "sketch") {
        let sk = f.sketch.as_mut().unwrap();
        let Some((x, y)) = crate::design::displaced_origin(sk) else { continue };
        let more: Vec<(Frame, String)> = sk
            .planes
            .iter()
            .map(|((r, t), how)| ((*r, [0, 1, 2].map(|k| t[k] - x * r[0][k] - y * r[1][k])), format!("{how}, the model's origin at its outside point")))
            .collect();
        for (p, how) in more {
            sk.add_plane(&p, &how, false);
        }
    }
    // an extrusion ending up to something keeps no base point to place its sketch by: the plane of
    // the extrusion before it, where that lies the same way, is also tried
    let mut before: Option<usize> = None;
    for k in 0..out.len() {
        if !matches!(out[k].kind.as_str(), "boss" | "cut") {
            continue;
        }
        let Some(at) = out[k].profile.as_ref().and_then(|p| out[..k].iter().rposition(|f| f.kind == "sketch" && &f.name == p)) else { continue };
        if let (Some(last), None, Some(2..=5)) = (before, out[k].depth_mm, out[k].end_type) {
            let was = out[last].sketch.as_ref().and_then(|sk| sk.planes.first()).map(|p| p.0);
            if let (Some((r, t)), Some(sk)) = (was, out[at].sketch.as_mut()) {
                if sk.planes.first().is_some_and(|p| p.0 .0 == r) {
                    sk.add_plane(&(r, t), "the plane of the extrusion before it", false);
                }
            }
        }
        before = Some(at);
    }
    // a solid made sheet metal: a sketch before it that a feature after it takes as its profile or
    // path is not one of its rip sketches
    let taken: HashSet<String> = out.iter().flat_map(|f| [f.profile.clone(), f.path.clone()]).flatten().collect();
    for f in out.iter_mut().filter(|f| f.kind == "sheetconvert") {
        f.rips.retain(|s| !taken.contains(s));
    }
    // a sketch on a face of sheet metal: the face's record doesn't settle which way round the
    // sketch lies on it (seen: a flange's bottom face read with x the wrong way), so each such
    // plane is also tried turned half round about its normal
    // (also in a solid made sheet metal)
    let plate = out.iter().any(|f| f.kind == "sheetbase");
    if plate {
        edge_extrudes_as_tabs(&mut out);
    }
    if plate || out.iter().any(|f| f.kind == "sheetconvert") {
        // an edge flange's profile sketch follows it; no feature takes it as its profile
        let used: HashSet<String> = out.iter().filter_map(|f| f.profile.clone()).chain(out.iter().filter_map(|f| f.path.clone())).collect();
        if !plate {
            // in a solid made sheet metal: where each profile's straight sides along the edge
            // lie, in each plane read for its sketch (the edge runs along one of them, and the
            // profile's ends there set the flange back from the edge's); its sketches are kept.
            // Only for a flange with one profile (with more, their sides in every plane read
            // meet too many of the part's edges by chance)
            for i in 0..out.len() {
                if out[i].kind != "sheetedge" {
                    continue;
                }
                let profiles: Vec<&Sketch> = out[i + 1..]
                    .iter()
                    .take_while(|x| x.kind == "absorbed" || x.kind == "sketch")
                    .filter(|x| x.cls == SKETCH && !used.contains(&x.name))
                    .filter_map(|x| x.sketch.as_ref())
                    .collect();
                let bases: Vec<serde_json::Value> = if profiles.len() == 1 { profile_bases_mm(profiles[0]) } else { vec![] };
                if !bases.is_empty() {
                    out[i].hole.insert("profile_bases".into(), serde_json::json!(bases));
                }
            }
        }
        for i in 0..out.len() {
            if !plate || out[i].kind != "sketch" || used.contains(&out[i].name) {
                continue;
            }
            if out[..i].iter().rev().find(|x| x.cls != SKETCH).is_some_and(|x| x.cls == SHEET_EDGE) {
                out[i].kind = "absorbed".into();
                out[i].reason = "the edge flange's profile sketch: the flange is built from its edge".into();
            }
        }
        // an edge flange whose references don't say which edge it stands on has a profile sketch
        // for each edge, as wide as the edge is long: as many edges, each looked for at that length
        for i in 0..out.len() {
            if !plate || out[i].kind != "sheetedge" {
                continue;
            }
            let lens: Vec<f64> = out[i + 1..]
                .iter()
                .take_while(|x| x.kind == "absorbed")
                .filter(|x| x.cls == SKETCH)
                .filter_map(|x| x.sketch.as_ref())
                .filter_map(profile_width_mm)
                .collect();
            if out[i].hole.get("edge_at").and_then(|v| v.as_str()) != Some("any") {
                // one whose edge is known: how wide its profile is, where it may be narrower
                // than the edge (its ends set back from the edge's)
                if lens.len() == out[i].edges.len() {
                    out[i].hole.insert("profile_widths".into(), serde_json::json!(lens));
                }
                continue;
            }
            if lens.len() > 1 {
                let e = out[i].edges[0];
                out[i].edges = vec![e; lens.len()];
            }
            if !lens.is_empty() {
                out[i].hole.insert("edge_lengths".into(), serde_json::json!(lens));
            }
        }
        // (in a solid made sheet metal, only a tab's sketch: the other sketches' planes stay as
        // the search has always had them)
        let tabs: HashSet<String> = out.iter().filter(|f| f.kind == "sheettab").filter_map(|f| f.profile.clone()).collect();
        for f in out.iter_mut().filter(|f| f.kind == "sketch" && (plate || tabs.contains(&f.name))) {
            // (a tab's sketch: also the face its tab names, seen on a wall a sketched bend folds)
            let tab = tabs.contains(&f.name);
            let sk = f.sketch.as_mut().unwrap();
            // a face's own half-turned candidate goes after the others too, with these: on sheet
            // metal the face's axes as read come first
            // (and what was made of it, as its offset in its axes)
            let half_turn = |a: &Frame, b: &Frame| a.0[2] == b.0[2] && a.0[0].iter().zip(b.0[0]).all(|(p, q)| *p == -q);
            let mut kept: Vec<(Frame, String)> = Vec::new();
            for (p, how) in std::mem::take(&mut sk.planes) {
                let face = how.starts_with("face it is on");
                if !(face && kept.iter().any(|(q, h)| h.starts_with("face it is on") && half_turn(q, &p))) {
                    kept.push((p, how));
                }
            }
            sk.planes = kept;
            let turned: Vec<(Frame, String)> = sk
                .planes
                .iter()
                .filter(|(_, how)| how.starts_with("face it is on") || (tab && how.starts_with("plane of the feature using it: face the sketch is on")))
                .map(|((r, o), how)| {
                    let neg = |v: V3| [-v[0], -v[1], -v[2]];
                    (([neg(r[0]), neg(r[1]), r[2]], *o), format!("{how}, turned half round"))
                })
                .collect();
            for (p, how) in turned {
                sk.add_plane(&p, &how, false);
            }
        }
    }
    resolve_single_face_sheet_edges(&mut out);
    super::sources::read_sources(b, &recs, &mut out);
    apply_end_faces(&mut out, &edge_tags);
    own_later_sketches(&mut out, &kw);
    let mut out = place_holes(out);
    resolve_sketch_patterns(&mut out);
    super::ribs::finish(&mut out, b);
    planes_offset_along_themselves(&mut out);
    super::regions::read(b, &mut out);
    for i in 0..out.len() {
        if out[i].cls != "moOffsetRefSurface_c" || out[i].surface_offset_mm.is_none() {
            continue;
        }
        let start = out[i].offset;
        let end = out.iter().filter(|f| f.offset > start).map(|f| f.offset).min().unwrap_or(b.len());
        let mapped: Vec<(String, String, Vec<String>)> = out[..i].iter()
            .filter_map(|source| surface_offset_curves(b, &recs, start, end, source, &out)
                .map(|(face, edges)| (source.name.clone(), face, edges)))
            .collect();
        if mapped.len() == 1 {
            out[i].kind = "surface_offset".into();
            out[i].reason.clear();
            out[i].surface_source = Some(mapped[0].0.clone());
            out[i].surface_face_curve = Some(mapped[0].1.clone());
            out[i].surface_edge_curves = mapped[0].2.clone();
        } else {
            out[i].reason = if mapped.is_empty() {
                "surface offset's face and two edge selectors did not resolve to one earlier profile".into()
            } else {
                "surface offset's selectors resolve to more than one earlier profile".into()
            };
        }
    }
    for i in 0..out.len() {
        if out[i].cls != "moExtendRefSurface_c" || out[i].surface_extend_mm.is_none() {
            continue;
        }
        let start = out[i].offset;
        let end = out.iter().filter(|f| f.offset > start).map(|f| f.offset).min().unwrap_or(b.len());
        let mapped: Vec<(String, Vec<String>)> = out[..i].iter()
            .filter_map(|surface| surface_extend_curves(b, &recs, start, end, surface, &out)
                .map(|edges| (surface.name.clone(), edges)))
            .collect();
        if mapped.len() == 1 {
            out[i].kind = "surface_extend".into();
            out[i].reason.clear();
            out[i].surface_source = Some(mapped[0].0.clone());
            out[i].surface_extend_edge_curves = mapped[0].1.clone();
        } else {
            out[i].reason = if mapped.is_empty() {
                "surface extend's selected face and two edges did not resolve to one earlier offset surface".into()
            } else {
                "surface extend's selected face and two edges resolve to more than one earlier offset surface".into()
            };
        }
    }
    turn_loose_polygons(&mut out);
    super::endrefs::settle_end_points(&mut out);
    // NOTE: the saved solid is used ONLY by the rebuild check, never to source feature geometry
    // here. The former solid-evidence passes reconstructed fillet/draft/hole/surface geometry
    // from the answer; they are no longer called, and the features that needed them are TBD until
    // decoded from the records. The code is kept for that genuine decode. See the Python.
    // A standalone import can be stored in the unnamed partition. A modified
    // part's final solid cannot supply the original import's source.
    if let Some(i) = standalone_import_index(&out) {
        let mut sources = crate::step::parasolid_sources(sw);
        if sources.len() == 1 && sources[0].0.is_empty() {
            out[i].import_body = sources.pop().map(|(_, data)| data);
        }
    }
    // Otherwise an import's own records may hold the body it brought in, ahead of the features
    // built on it.
    let starts: Vec<usize> = out.iter().map(|f| f.offset).collect();
    for f in out.iter_mut().filter(|f| f.kind == "import" && f.import_body.is_none()) {
        let end = starts.iter().copied().filter(|&o| o > f.offset).min().unwrap_or(b.len()).min(b.len());
        f.import_body = b.get(f.offset..end).and_then(crate::step::record_body);
    }
    // A cut whose feature scope names bodies lists each as a body record with a face of it.
    for f in out.iter_mut().filter(|f| f.kind == "cut") {
        let end = starts.iter().copied().filter(|&o| o > f.offset).min().unwrap_or(b.len()).min(b.len());
        let first = recs.partition_point(|r| r.offset < f.offset);
        let bodies: Vec<usize> = recs[first..].iter().take_while(|r| r.offset < end)
            .filter(|r| r.cls == "moCompSolidBody_c").map(|r| r.offset).collect();
        for (i, &at) in bodies.iter().enumerate() {
            if let Some(face) = face_ref_at(b, bodies.get(i + 1).copied().unwrap_or(end), at) {
                f.scope.push(face.1);
            }
        }
    }
    let selections: Vec<_> = out.iter().map(|f| {
        if !matches!(f.kind.as_str(), "draft" | "moveface") {
            return (None, Vec::new(), Some(MoveMode::Offset));
        }
        let end = out.iter().filter(|g| g.offset > f.offset).map(|g| g.offset).min().unwrap_or(b.len());
        let draft = (f.kind == "draft").then(|| {
            planar_draft_selection(b, f.offset, end, &out)
                .or_else(|| draft_surface_selection(b, f.offset, end, &recs, &tags, &out))
        }).flatten();
        let mode = (f.kind == "moveface").then(|| move_mode(b, f.offset, end, &tags)).unwrap_or(Some(MoveMode::Offset));
        let moved = (f.kind == "moveface").then(|| mode.and_then(|m| move_face_selection(b, f.offset, end, &out, m))).flatten().unwrap_or_default();
        (draft, moved, mode)
    }).collect();
    for (f, (selection, moved, mode)) in out.iter_mut().zip(selections) {
        f.draft_selection = selection;
        f.move_selection = moved;
        f.move_translation = matches!(mode, Some(MoveMode::Translate(_)));
        if mode.is_none() {
            f.kind = "tbd".into();
            f.reason = "move face: direction reference is not decoded".into();
        }
    }
    for f in out.iter_mut() {
        if (f.kind == "moveface" && f.move_selection.is_empty())
            || (f.kind == "draft" && f.draft_record.is_none() && f.draft_selection.is_none() && f.draft_faces.is_empty()) {
            f.reason = format!("{}'s faces are only in the saved solid, not decoded from the record yet", f.kind);

            f.kind = "tbd".into();
        } else if f.kind == "hole" && !f.points3d.is_empty() {
            f.reason = "3D-placed hole: its axis is only in the saved solid, not decoded from the record yet".into();
            f.kind = "tbd".into();
        }
    }
    let sketch_fids: Vec<u32> = out.iter().filter(|f| f.kind == "sketch" && f.sketch.is_some()).map(|f| f.fid).collect();
    let axis_refs: Vec<(usize, Option<(u32, u16)>)> = out.iter().enumerate().filter(|(_, f)| matches!(f.kind.as_str(), "revolve" | "revcut"))
        .map(|(i, f)| {
            let end = out.iter().filter(|g| g.offset > f.offset).map(|g| g.offset).min().unwrap_or(b.len());
            (i, revolve_axis_ref(b, &recs, f.offset, end, &sketch_fids))
        }).collect();
    for (i, axis) in axis_refs { out[i].revolve_axis = axis; }
    super::sketch::settle_axes(b, out.iter_mut().filter_map(|f| f.sketch.as_mut()).collect());
    resolve_frame_members(&mut out);
    out.retain(|f| !in_profile.contains(&f.offset));
    Some(out)
}

#[cfg(test)]
mod weldment_tests {
    use super::*;

    #[test]
    fn weldment_root_is_absorbed_and_member_is_decoded_separately() {
        let root = weldment_container("Weldment", 10, "moWeldmentFeature_c").unwrap();
        assert_eq!(root.kind, "absorbed");
        assert_eq!(root.cls, "moWeldmentFeature_c");
        assert!(weldment_container("Member", 20, "moWeldMemberFeat_c").is_none());
    }

    #[test]
    fn point_and_line_references_read_the_unique_non_null_pf_marker() {
        let mut bytes = vec![0u8; 96];
        let marker = |bytes: &mut [u8], at: usize, fid: u32, handle: u16| {
            bytes[at..at + 4].copy_from_slice(b"PF\0\0");
            bytes[at + 4..at + 8].copy_from_slice(&fid.to_le_bytes());
            bytes[at + 14..at + 16].copy_from_slice(&handle.to_le_bytes());
        };
        marker(&mut bytes, 8, 26, 1);
        marker(&mut bytes, 30, 0, 0);
        marker(&mut bytes, 60, 26, 2);
        let records = vec![
            Record { offset: 0, number: 1, cls: "moPointRef_w".into(), new_class: false },
            Record { offset: 48, number: 2, cls: "moLineRef_w".into(), new_class: false },
        ];
        assert_eq!(member_reference(&bytes, &records, 0, bytes.len(), "moPointRef_w").unwrap(), (26, 1));
        assert_eq!(member_reference(&bytes, &records, 0, bytes.len(), "moLineRef_w").unwrap(), (26, 2));
        marker(&mut bytes, 32, 26, 3);
        assert!(member_reference(&bytes, &records, 0, bytes.len(), "moPointRef_w").is_err());
    }

    #[test]
    fn named_angle_dimensions_preserve_their_parameter_names() {
        let inner = r#"<Dimension Name="a">50</Dimension><Dimension Name="b">50</Dimension><Dimension Name="t">3</Dimension><Dimension Name="r1">R6</Dimension><Dimension Name="r2">R3</Dimension>"#;
        let mut unit = None;
        let member = angle_member_data(inner, &[], 0, 0, &mut unit).unwrap();
        assert_eq!(member.profile_kind, "angle");
        assert_eq!(member.dimensions["width"], ("a".into(), 50.0));
        assert_eq!(member.dimensions["height"], ("b".into(), 50.0));
        assert_eq!(member.dimensions["thickness"], ("t".into(), 3.0));
        assert_eq!(member.dimensions["root_radius"], ("r1".into(), 6.0));
        assert_eq!(member.dimensions["toe_radius"], ("r2".into(), 3.0));
        assert!(angle_member_data(&inner.replace("Name=\"r2\">R3", "Name=\"r2\">0"), &[], 0, 0, &mut unit).is_none());
    }

    #[test]
    fn rectangular_tube_dimensions_keep_both_recorded_corner_radii() {
        let inner = r#"<Dimension Name="d">150</Dimension><Dimension Name="t">5</Dimension><Dimension Name="b">100</Dimension><Dimension Name="r-inner">R8</Dimension><Dimension Name="r-outer">R13</Dimension>"#;
        let mut unit = None;
        let member = member_profile_data(inner, &[], 0, 0, &mut unit).unwrap();
        assert_eq!(member.profile_kind, "rect_tube");
        assert_eq!(member.dimensions["width"], ("b".into(), 100.0));
        assert_eq!(member.dimensions["height"], ("d".into(), 150.0));
        assert_eq!(member.dimensions["wall"], ("t".into(), 5.0));
        assert_eq!(member.dimensions["inner_radius"], ("r-inner".into(), 8.0));
        assert_eq!(member.dimensions["outer_radius"], ("r-outer".into(), 13.0));
        assert!(member_profile_data(&inner.replace("Name=\"r-outer\">R13", "Name=\"r-outer\">R12"), &[], 0, 0, &mut unit).is_none());
    }

    #[test]
    fn angle_orientation_is_selected_per_path_plane() {
        let mut path = Sketch::new("Path", 0);
        path.points.extend([(1, (0.0, 0.0)), (2, (0.0, 0.7))]);
        path.lines.push((1, 2));
        path.planes.push((([[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]], [-0.162, 0.0, 0.0]), "negative Z".into()));
        path.planes.push((([[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], [-0.162, 0.0, 0.0]), "positive Z".into()));
        let section = ([[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], [-0.162, 0.0, 0.0]);
        let member = FrameMemberData { dimensions: [("width".into(), ("a".into(), 50.0)), ("height".into(), ("b".into(), 50.0))].into(), ..Default::default() };
        assert_eq!(angle_orientation(&path, "l1", 0, section, &member), Some(FrameMemberOrientation { angle_deg: 90.0, swap_dimensions: false, mirror: true }));
        assert_eq!(angle_orientation(&path, "l1", 1, section, &member), Some(FrameMemberOrientation { angle_deg: 90.0, swap_dimensions: false, mirror: false }));
    }
}

#[cfg(test)]
mod revolve_axis_ref_tests {
    use super::*;

    #[test]
    fn names_the_sketch_and_zero_based_line_from_the_entity_handle() {
        let mut b = vec![0u8; 16];
        b[6..10].copy_from_slice(&2076u32.to_le_bytes());
        b[14..16].copy_from_slice(&0u16.to_le_bytes());
        let recs = vec![
            Record { offset: 0, number: 1, cls: "moCompSketchEntHandle_c".into(), new_class: false },
            Record { offset: 2, number: 2, cls: "pre47".into(), new_class: false },
            Record { offset: 12, number: 3, cls: "sgLineHandle".into(), new_class: false },
        ];
        assert_eq!(revolve_axis_ref(&b, &recs, 0, b.len(), &[2076]), Some((2076, 0)));
        assert_eq!(revolve_axis_ref(&b, &recs, 0, b.len(), &[2077]), None);
    }
}

#[cfg(test)]
mod surface_revolve_axis_ref_tests {
    use super::*;

    #[test]
    fn reads_the_surface_revolve_external_sketch_reference_and_line_handle() {
        let mut b = vec![0u8; 16];
        b[6..10].copy_from_slice(&26u32.to_le_bytes());
        b[14..16].copy_from_slice(&5u16.to_le_bytes());
        let recs = vec![
            Record { offset: 0, number: 1, cls: "moSketchExtRef_w".into(), new_class: false },
            Record { offset: 2, number: 2, cls: "pre43".into(), new_class: false },
            Record { offset: 12, number: 3, cls: "sgLineHandle".into(), new_class: false },
        ];
        assert_eq!(surface_revolve_axis_ref(&b, &recs, 0, b.len(), &[26]), Some((26, 5)));
        assert_eq!(surface_revolve_axis_ref(&b, &recs, 0, b.len(), &[27]), None);
    }
}

#[cfg(test)]
mod surface_body_reference_tests {
    use super::*;

    #[test]
    fn surface_revolve_keeper_and_thicken_component_name_the_same_body() {
        let mut b = vec![0u8; 64];
        b[20..24].copy_from_slice(&101u32.to_le_bytes());
        b[43..47].copy_from_slice(&101u32.to_le_bytes());
        b[47..51].copy_from_slice(&101u32.to_le_bytes());
        let recs = vec![
            Record { offset: 0, number: 1, cls: "moRevolvRefSurfIdKeeper_c".into(), new_class: false },
            Record { offset: 32, number: 2, cls: "moCompSurfaceBody_c".into(), new_class: false },
        ];
        assert_eq!(surface_revolve_body_id(&b, &recs, 0, 32), Some(101));
        assert_eq!(thicken_surface_body_id(&b, &recs, 32, 64), Some(101));

        let mut source = Feature::new("surface_revolve", "Surface-Revolve1", 0, "test");
        source.surface_body_id = Some(101);
        assert_eq!(surface_source(&[source.clone()], 101).as_deref(), Some("Surface-Revolve1"));
        assert_eq!(surface_source(&[source.clone()], 102), None);
        assert_eq!(surface_source(&[source.clone(), source], 101), None);
    }
}

/// For studying a feature's records: the face references written from the named feature up to
/// the next feature that isn't a sketch or one its bends and flat pattern make, as (class name
/// where the stream defines it, feature id, value, offset).
pub fn feature_refs(sw: &SwFile, name: &str) -> Vec<(String, u32, u32, usize)> {
    let Some(b) = feature_stream(sw).and_then(|st| sw.streams.get(&st)) else { return vec![] };
    let Some(start) = archive::start_number(b) else { return vec![] };
    let kw = sw.xml("swXmlContents/KeyWords").unwrap_or_default();
    let recs = archive::records_typed(b, Some(start), None, true, Some(&kw_feature_types(&kw)));
    let kw_listed: HashSet<String> = kw_features(&kw).into_iter().map(|x| x.1).collect();
    let mut named: Vec<Named> = Vec::new();
    for (k, r) in recs.iter().enumerate() {
        if is_feature_class(&r.cls) {
            if let Some(nm) = planes::listed_name(b, r, &kw_listed) {
                named.push((Some(k), r.clone(), nm));
            }
        }
    }
    let named = recover(b, named, &kw);
    let Some(n) = named.iter().position(|x| x.2 == name) else { return vec![] };
    let stop = named[n + 1..]
        .iter()
        .find(|x| !(SHEET_ABSORBED.contains(&x.1.cls.as_str()) || x.1.cls == SKETCH))
        .map_or(b.len(), |x| x.1.offset);
    let tags = class_tags(&recs);
    let fids: HashSet<u32> = named.iter().map(|x| fid(b, &x.1)).collect();
    let mut out = Vec::new();
    let mut i = named[n].1.offset;
    while let Some(m) = face_ref_at(b, stop, i) {
        i = m.4 + 1;
        if fids.contains(&m.1) {
            out.push((tags.get(&(m.0 as u32)).cloned().unwrap_or_else(|| format!("tag {:#x}", m.0)), m.1, m.2, m.4));
        }
    }
    out
}

/// A Hole Wizard hole's sizes: its named parameters, lengths in mm, angles in degrees.
/// A scale's x, y and z factors: the first three doubles in a row, each a size (between a
/// thousandth and a thousand), after its name.
fn scale_factors(b: &[u8], s: usize, e: usize) -> Option<[f64; 3]> {
    let start = match find_in(b, &[0xff, 0xfe, 0xff], s, s + 40) {
        Some(i) => i + 4 + 2 * *b.get(i + 3)? as usize,
        None => s,
    };
    let stop = e.min(b.len()).saturating_sub(24);
    let sizes = |k: usize| Some(f64s::<3>(b, k)).filter(|v| v.iter().all(|x| 1e-3 < *x && *x < 1e3));
    // (a record that lists the bodies it scales holds their centres before the factors, metres
    // that read as sizes too: there the factors are the last three, ahead of the body it makes)
    if find_in(b, b"moBBoxCenterData_c", start, stop).is_some() {
        let made = find_in(b, b"moCompSolidBody_c", start, stop).unwrap_or(stop);
        return (start..made).rev().find_map(sizes);
    }
    (start..stop).find_map(sizes)
}

#[cfg(test)]
mod scale_factor_tests {
    use super::scale_factors;

    fn put(b: &mut Vec<u8>, v: [f64; 3]) {
        v.iter().for_each(|x| b.extend(x.to_le_bytes()));
    }

    #[test]
    fn a_scales_factors_stand_after_the_centres_of_the_bodies_it_lists() {
        let mut plain = vec![0u8; 8];
        put(&mut plain, [2.0, 3.0, 4.0]);
        plain.extend([0u8; 32]);
        assert_eq!(scale_factors(&plain, 0, plain.len()), Some([2.0, 3.0, 4.0]));
        let mut listed = b"moBBoxCenterData_c".to_vec();
        put(&mut listed, [0.026, 0.092, 0.07]);
        listed.extend([0u8; 16]);
        put(&mut listed, [3.0, 3.0, 3.0]);
        listed.extend([1, 0, 0, 0, 0, 0]);
        listed.extend(b"moCompSolidBody_c");
        put(&mut listed, [0.5, 0.5, 0.5]);
        assert_eq!(scale_factors(&listed, 0, listed.len()), Some([3.0, 3.0, 3.0]));
    }
}

/// Bind a boss or cut to the one sketch its KeyWords record names. A later sketch is moved
/// ahead of the feature. An earlier one replaces the sketch the feature was given only if no
/// other record names that one: an intervening sketch can be a picture or an unused sketch.
fn own_later_sketches(out: &mut Vec<Feature>, kw: &str) {
    let head = Regex::new(r#"<[A-Za-z]+\b[^>]*\bDissectableChildren="([^"]*)"[^>]*>"#).unwrap();
    let name = Regex::new(r#"\bName="([^"]*)""#).unwrap();
    let mut consumed: HashMap<String, u32> = HashMap::new();
    for m in head.captures_iter(kw) {
        let kids: Vec<u32> = m[1].split(|c: char| !c.is_ascii_digit()).filter_map(|s| s.parse().ok()).collect();
        if let ([one], Some(n)) = (&kids[..], name.captures(&m[0])) {
            consumed.insert(unescape(&n[1]), *one);
        }
    }
    let mut i = 0;
    while i < out.len() {
        let wanted = (out[i].kind == "boss" || out[i].kind == "cut").then(|| consumed.get(&out[i].name)).flatten();
        let matches: Vec<_> = wanted.map(|&id| (0..out.len()).filter(|&j| out[j].kind == "sketch" && out[j].fid == id && out[j].sketch.as_ref().is_some_and(|s| !s.points.is_empty())).collect()).unwrap_or_default();
        // The sketch the feature holds now is another record's own: leave it there.
        let owned = out[i].profile.as_ref().and_then(|p| out.iter().find(|f| f.kind == "sketch" && f.name == *p))
            .is_some_and(|s| consumed.iter().any(|(n, &id)| id == s.fid && *n != out[i].name));
        if let [j] = matches[..] {
            if j < i && owned {
                i += 1;
                continue;
            }
            let used = out[j].name.clone();
            if j > i {
                let sketch = out.remove(j);
                out.insert(i, sketch);
                i += 1;
            }
            out[i].profile = Some(used);
        }
        i += 1;
    }
}

/// A Hole Wizard hole's sizes as KeyWords shows them on its own sketches: (what it is, the text
/// shown), in KeyWords' order. Its element names those sketches' ids in `DissectableChildren`.
fn hole_kw_sizes(kw: &str, nm: &str) -> Vec<(&'static str, String)> {
    let head = Regex::new(&format!(r#"<HoleWizard [^>]*Name="{}"[^>]*>"#, regex::escape(&escape(nm)))).unwrap();
    let Some(m) = head.find(kw) else { return Vec::new() };
    let kids = Regex::new(r#"DissectableChildren="([^"]*)""#).unwrap();
    let Some(ids) = kids.captures(m.as_str()).map(|c| c[1].to_string()) else { return Vec::new() };
    let plain = Regex::new(r"^(\D+?)\d*$").unwrap();
    let mut out = Vec::new();
    for id in ids.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let sk = Regex::new(&format!(r#"(?s)<Sketch id="{}" [^>]*?>(.*?)</Sketch>"#, regex::escape(id))).unwrap();
        // (a sketch closed at once, `<Sketch ... />`, has no dimensions: the match would run on)
        let open = Regex::new(&format!(r#"<Sketch id="{}" [^>]*?/>"#, regex::escape(id))).unwrap();
        if open.is_match(kw) {
            continue;
        }
        let Some(inner) = sk.captures(kw).map(|c| c[1].to_string()) else { continue };
        for (name, val) in kw_all_dims(&inner) {
            let norm = plain.captures(&name).map_or(name.clone(), |c| c[1].trim().to_string());
            if let Some(key) = hole_param(&name).or_else(|| hole_param(&norm)) {
                if !out.iter().any(|(k, _)| *k == key) {
                    out.push((key, unescape(&val)));
                }
            }
        }
    }
    out
}

/// A Hole Wizard slot's length in metres, and the numbers after it: the first number in its data
/// after two empty strings and a 1 (`ff fe ff 00 ff fe ff 00 01 00 00 00`), between a millimetre
/// and 10 m; then the numbers in the 200 bytes after it (each slot's length from centre to centre
/// among them). Where a 0 stands for the 1, SolidWorks builds no slot of that length: the cut list
/// counts a round hole at each placement point.
fn slot_length(b: &[u8]) -> Option<(f64, Vec<f64>)> {
    const MARK: [u8; 8] = [0xff, 0xfe, 0xff, 0x00, 0xff, 0xfe, 0xff, 0x00];
    let at = b
        .windows(MARK.len() + 12)
        .position(|w| {
            let v = f64::from_le_bytes(w[MARK.len() + 4..].try_into().unwrap());
            w[..MARK.len()] == MARK && w[MARK.len() + 1..MARK.len() + 4] == [0, 0, 0] && w[MARK.len()] == 1 && v.is_finite() && (1e-3..10.0).contains(&v)
        })?;
    let s = at + MARK.len() + 4;
    let num = |i: usize| f64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let after = (s + 8..(s + 208).min(b.len().saturating_sub(7))).map(num).filter(|v| v.is_finite() && v.abs() > 1e-6 && v.abs() < 10.0).collect();
    Some((num(s), after))
}

fn hole_params(b: &[u8], s: usize, e: usize) -> IndexMap<String, Value> {
    let mut out: IndexMap<String, Value> = IndexMap::new();
    let e = e.min(b.len());
    let mut from = s;
    while let Some(j) = find_in(b, &[0xff, 0xfe, 0xff], from, e) {
        if j + 4 > e {
            break;
        }
        let n = b[j + 3];
        if !(0x04..=0x30).contains(&n) {
            from = j + 1;
            continue;
        }
        from = j + 4;
        let name = planes::utf16(&b[(j + 4).min(b.len())..(j + 4 + 2 * n as usize).min(b.len())]);
        // names in some languages carry a number and the side (top or bottom, e.g. the near side's
        // countersink): the near side's is read as the countersink; the far side's isn't built
        static PLAIN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
        let plain = PLAIN.get_or_init(|| Regex::new(r"^(\D+?)\d*(?: \((Oben|Unten)\))?$").unwrap());
        let norm = match plain.captures(&name) {
            Some(c) if c.get(2).is_some_and(|s| s.as_str() == "Unten") => continue,
            Some(c) => c[1].trim().to_string(),
            None => name.clone(),
        };
        let Some(key) = hole_param(&name).or_else(|| hole_param(&norm)) else { continue };
        if out.contains_key(key) {
            continue;
        }
        let Some(v) = param_value(b, j) else { continue };
        if !(0.0 < v && v < 10.0) {
            continue;
        }
        let val = if key.ends_with("angle") { py_round(v.to_degrees(), 6) } else { py_round(v * 1000.0, 9) };
        out.insert(key.into(), json!(val));
    }
    // a tapped hole with no drill diameter: its "Thread Major Dia." is the hole as drilled (see the Python)
    let major = out.shift_remove("thread_major");
    if !out.contains_key("diameter") {
        if let Some(v) = major {
            out.insert("diameter".into(), v);
        }
    }
    out
}

/// ISO metric sizes (public standards): (diameter, coarse pitch (ISO 261), ISO 273's medium
/// clearance hole, the Hole Wizard's "normal" fit).
const ISO_METRIC: [(f64, f64, f64); 15] = [
    (1.6, 0.35, 1.8), (2.0, 0.4, 2.4), (2.5, 0.45, 2.9), (3.0, 0.5, 3.4), (3.5, 0.6, 3.9), (4.0, 0.7, 4.5), (5.0, 0.8, 5.5),
    (6.0, 1.0, 6.6), (8.0, 1.25, 9.0), (10.0, 1.5, 11.0), (12.0, 1.75, 13.5), (14.0, 2.0, 15.5), (16.0, 2.0, 17.5),
    (20.0, 2.5, 22.0), (24.0, 3.0, 26.0),
];

/// A hole's diameter (mm) from the size in its Hole Wizard name, where the record names none (see the Python).
/// A 3D sketch's points (metres) from their own entity records: 1.0 (from 2018 then 8 zero bytes), a
/// 2-byte tag, x y z, the entity's kind (01 first point, 08 further points); see the Python.
fn point_entities_3d(b: &[u8], s: usize, e: usize) -> Vec<[f64; 3]> {
    let one = [0u8, 0, 0, 0, 0, 0, 0xF0, 0x3F];
    let e = e.min(b.len());
    let mut out: Vec<[f64; 3]> = Vec::new();
    let mut i = s;
    while i + 8 <= e {
        if b[i..i + 8] != one {
            i += 1;
            continue;
        }
        for k in [i + 10, i + 18] {
            if k + 27 > e || !matches!(b[k + 24], 1 | 8) || b[k + 25] != 0 {
                continue;
            }
            if k == i + 18 && b[i + 8..i + 16].iter().any(|&x| x != 0) {
                continue;
            }
            let d = |n: usize| f64::from_le_bytes(b[k + 8 * n..k + 8 * n + 8].try_into().unwrap());
            let p = [d(0), d(1), d(2)];
            if p.iter().all(|c| c.is_finite() && c.abs() < 10.0) && p.iter().any(|c| c.abs() > 1e-9) {
                if out.iter().all(|q| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt() > 1e-9) {
                    out.push(p);
                }
                break;
            }
        }
        i += 1;
    }
    out
}

/// A 3D sketch's points (metres): from their entity records where found; else the coordinate
/// triples its records write at least twice, in the order first written (see the Python).
fn points_3d_found(b: &[u8], s: usize, e: usize) -> Vec<[f64; 3]> {
    let recs = point_entities_3d(b, s, e);
    if !recs.is_empty() {
        return recs;
    }
    points_3d(b, s, e)
}

/// A 3D sketch's point records: each point (metres) once, in the order first written, with its
/// flag (the most any of its records gives). A record is a 2D point's with `0E 00` for `1E 00`:
/// `80 BF` .. `F0 3F`, in newer files 8 zero bytes, `0E 00`, then x, y, z; the flag is the byte
/// 8 before the `80 BF` (2 on a Hole Wizard sketch's hole points, 1 on its other points).
fn point_records_3d(b: &[u8], s: usize, e: usize) -> Vec<([f64; 3], u8)> {
    let e = e.min(b.len());
    let mut recs: Vec<([f64; 3], u8)> = Vec::new();
    let mut from = s;
    while let Some(i) = find_in(b, &[0xf0, 0x3f], from, e) {
        from = i + 1;
        let at = if b.get(i + 2..i + 12) == Some(&[0, 0, 0, 0, 0, 0, 0, 0, 0x0e, 0][..]) {
            i + 12
        } else if b.get(i + 2..i + 4) == Some(&[0x0e, 0][..]) {
            i + 4
        } else {
            continue;
        };
        // the record's own header: the last `80 BF` before it
        let mut h = None;
        let mut k = i.saturating_sub(40).max(s);
        while let Some(x) = find_in(b, &[0x80, 0xbf], k, i) {
            h = Some(x);
            k = x + 1;
        }
        let Some(h) = h else { continue };
        if at + 24 > e || h < s + 8 {
            continue;
        }
        let d = |k: usize| f64::from_le_bytes(b[at + 8 * k..at + 8 * k + 8].try_into().unwrap());
        let p = [d(0), d(1), d(2)];
        if !p.iter().all(|c| c.is_finite() && c.abs() < 10.0) {
            continue;
        }
        let fl = b[h - 8];
        match recs.iter_mut().find(|q| ((p[0] - q.0[0]).powi(2) + (p[1] - q.0[1]).powi(2) + (p[2] - q.0[2]).powi(2)).sqrt() <= 1e-9) {
            Some(q) => q.1 = q.1.max(fl),
            None => recs.push((p, fl)),
        }
    }
    recs
}

/// A 3D sketch's points (metres): the coordinate triples its records write at least twice, in
/// the order first written (see the Python).
fn points_3d(b: &[u8], s: usize, e: usize) -> Vec<[f64; 3]> {
    let mut count: HashMap<&[u8], usize> = HashMap::new();
    let mut order: Vec<[f64; 3]> = Vec::new();
    let e = e.min(b.len());
    if s > e || e - s < 24 {
        return order;
    }
    for j in s..=e - 24 {
        let d = |k: usize| f64::from_le_bytes(b[j + 8 * k..j + 8 * k + 8].try_into().unwrap());
        let p = [d(0), d(1), d(2)];
        if !p.iter().all(|c| c.is_finite() && c.abs() < 10.0)
            || !p.iter().any(|c| c.abs() > 1e-7)
            || p.iter().any(|c| *c != 0.0 && c.abs() < 1e-7)
            || ((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() - 1.0).abs() < 1e-9
        {
            continue; // (a unit vector is a direction the records keep, not a point)
        }
        let n = count.entry(&b[j..j + 24]).or_insert(0);
        *n += 1;
        if *n == 2 && order.iter().all(|q| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt() > 1e-9) {
            order.push(p);
        }
    }
    order
}

const AXES: [([f64; 3], [f64; 3]); 3] = [([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]), ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]), ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0])];

/// A hole's 3D placement sketch as a sketch of points on a plane through them (see the Python).
fn placement_from_3d(name: &str, offset: usize, pts: &[[f64; 3]]) -> Option<Sketch> {
    let sub = |a: &[f64; 3], c: &[f64; 3]| [a[0] - c[0], a[1] - c[1], a[2] - c[2]];
    let dot = |a: &[f64; 3], c: &[f64; 3]| a[0] * c[0] + a[1] * c[1] + a[2] * c[2];
    let cross = |a: &[f64; 3], c: &[f64; 3]| [a[1] * c[2] - a[2] * c[1], a[2] * c[0] - a[0] * c[2], a[0] * c[1] - a[1] * c[0]];
    let unit = |a: &[f64; 3]| {
        let l = dot(a, a).sqrt();
        [a[0] / l, a[1] / l, a[2] / l]
    };
    let o = *pts.first()?; // (no point read: nothing to place)
    // the first point farthest from o (as Python's max keeps the first of equals)
    let mut far = pts[0];
    for p in pts {
        if dot(&sub(p, &o), &sub(p, &o)) > dot(&sub(&far, &o), &sub(&far, &o)) {
            far = *p;
        }
    }
    let mut frames: Vec<[[f64; 3]; 3]> = Vec::new();
    if dot(&sub(&far, &o), &sub(&far, &o)) > 1e-18 {
        let x = unit(&sub(&far, &o));
        let mut best = pts[0];
        for p in pts {
            let cp = cross(&x, &sub(p, &o));
            let cb = cross(&x, &sub(&best, &o));
            if dot(&cp, &cp) > dot(&cb, &cb) {
                best = *p;
            }
        }
        let c = cross(&x, &sub(&best, &o));
        if dot(&c, &c) > 1e-18 {
            let n = unit(&c);
            if pts.iter().any(|p| dot(&sub(p, &o), &n).abs() > 1e-7) {
                return None;
            }
            frames.push([x, cross(&n, &x), n]);
        } else {
            for (a, _xa) in AXES {
                if dot(&a, &x).abs() < 0.999 {
                    let k = dot(&a, &x);
                    let n = unit(&[a[0] - k * x[0], a[1] - k * x[1], a[2] - k * x[2]]);
                    frames.push([x, cross(&n, &x), n]);
                }
            }
        }
    } else {
        for (a, xa) in AXES {
            frames.push([xa, cross(&a, &xa), a]);
        }
    }
    let mut sk = Sketch::new(name, offset);
    let [x0, y0, _n0] = frames[0];
    for (k, p) in pts.iter().enumerate() {
        sk.points.insert(k as u32 + 1, (dot(&sub(p, &o), &x0), dot(&sub(p, &o), &y0)));
    }
    for fr in &frames {
        sk.add_plane(&(*fr, o), "a 3D sketch's points, on a plane through them", false);
    }
    Some(sk)
}

/// An edge flange's profile sketch: how far its lines reach along its x axis (the edge), in mm.
fn profile_width_mm(sk: &Sketch) -> Option<f64> {
    let xs: Vec<f64> = sk.lines.iter().flat_map(|l| [l.0, l.1]).filter_map(|p| sk.points.get(&p)).map(|p| p.0).collect();
    let lo = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    (hi - lo > 1e-6).then_some((hi - lo) * 1000.0)
}

/// Which recorded boundary indices have the edge length the flange's profile spans along its
/// x axis. The index in the edge group is one-based, as are a sketch's line ids.
fn profile_edge_indices(sk: &Sketch, indices: &[u32]) -> Vec<u32> {
    let Some(width) = profile_width_mm(sk) else { return Vec::new() };
    indices.iter().copied().filter(|&id| {
        let Some(&(a, c)) = id.checked_sub(1).and_then(|i| sk.lines.get(i as usize)) else { return false };
        let (Some(a), Some(c)) = (sk.points.get(&a), sk.points.get(&c)) else { return false };
        let len = (a.0 - c.0).hypot(a.1 - c.1) * 1000.0;
        (len - width).abs() <= 0.5_f64.max(width * 1e-3)
    }).collect()
}

/// Resolve single-face edge groups against the following flange profile. Its width along x
/// identifies the source boundary lines among the group's four local edge indices.
fn resolve_single_face_sheet_edges(out: &mut [Feature]) {
    for i in 0..out.len() {
        if out[i].kind != "sheetedge" { continue; }
        let Some(face) = out[i].hole.get("edge_ref_face").and_then(Value::as_array) else { continue; };
        let (Some(fid), Some(local)) = (face.first().and_then(Value::as_u64), face.get(1).and_then(Value::as_u64)) else { continue; };
        let Some(indices) = out[i].hole.get("edge_ref_indices").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_u64).map(|n| n as u32).collect::<Vec<_>>()) else { continue; };
        let profile = out[i + 1..].iter()
            .take_while(|f| f.kind == "sketch" || f.kind == "absorbed")
            .find(|f| f.cls == SKETCH && f.sketch.as_ref().is_some_and(|s| profile_width_mm(s).is_some()))
            .and_then(|f| f.sketch.as_ref());
        let selected = profile.map_or_else(Vec::new, |sk| profile_edge_indices(sk, &indices));
        if selected.is_empty() {
            out[i].kind = "tbd".into();
            out[i].reason = "edge flange's grouped edge references do not match its profile".into();
            out[i].edges.clear();
            continue;
        }
        let source = FaceRef { side: false, fid: fid as u32, v: local as u32 };
        out[i].edges = selected.iter().map(|&edge| (source, FaceRef { side: true, fid: fid as u32, v: edge })).collect();
        out[i].hole.insert("selected_edge_indices".into(), json!(selected));
    }
}

const EDGE_TAB: &str = "a face of the sheet, at the edge an extrude stands on";

/// An extrude on a sheet's edge face, one sheet thick and standing out from the plate (a flat
/// extension of it), with sketched bends after it: SolidCraft keeps an extrude out of the sheet,
/// so a bend on it is refused, while the same strip as a tab in the sheet's plane folds (F-055).
/// Its outline there is drawn as a sketch of its own (on either face of the plate, its normal
/// either way, standing away from the plate), the extrude is made a tab on it, and the
/// extrude's own sketch is left out.
fn edge_extrudes_as_tabs(out: &mut Vec<Feature>) {
    let Some(t) = out.iter().find(|f| f.kind == "sheetrule").and_then(|f| f.thin_mm).map(|t| t / 1000.0) else { return };
    let Some(bi) = out.iter().position(|f| f.kind == "sheetbase") else { return };
    let Some(lf) = out.iter().rposition(|f| f.kind == "sheetfold") else { return };
    let Some(base) = out[bi].profile.as_deref().and_then(|p| out.iter().find(|x| x.name == p)).and_then(|x| x.sketch.as_ref()) else { return };
    let Some(((br, bo), _)) = base.planes.first().cloned() else { return };
    let nb = br[2];
    let bpts: Vec<(f64, f64)> = base.points.values().copied().collect();
    if bpts.is_empty() {
        return;
    }
    let fold = |s: &mut (f64, f64), x: f64| *s = (s.0.min(x), s.1.max(x));
    let (mut bu, mut bv) = ((f64::MAX, f64::MIN), (f64::MAX, f64::MIN));
    for (u, v) in &bpts {
        fold(&mut bu, *u);
        fold(&mut bv, *v);
    }
    let uses = |out: &[Feature], name: &str| out.iter().filter(|x| x.profile.as_deref() == Some(name) || x.path.as_deref() == Some(name)).count();
    let mut adds: Vec<(usize, Feature)> = Vec::new();
    for i in bi + 1..lf {
        let f = &out[i];
        if !(f.kind == "boss" || (f.kind == "cut" && f.alt_kind.as_deref() == Some("boss"))) || f.through_all {
            continue;
        }
        let Some(d) = f.depth_mm.filter(|d| *d > 0.0).map(|d| d / 1000.0) else { continue };
        let Some(pi) = f.profile.as_deref().and_then(|p| out.iter().position(|x| x.name == p && x.kind == "sketch")) else { continue };
        if uses(out, &out[pi].name) != 1 {
            continue;
        }
        let sk = out[pi].sketch.as_ref().unwrap();
        let lines: Vec<(u32, u32)> = sk.lines.iter().enumerate().filter(|(n, _)| !sk.construction.contains(n)).map(|(_, l)| *l).collect();
        if lines.len() != 4 || sk.arcs.len() > sk.arc_construction.len() || !sk.circles.is_empty() || !sk.ellipses.is_empty() || !sk.splines.is_empty() {
            continue;
        }
        let Some(pts) = lines.iter().flat_map(|(a, b)| [sk.points.get(a), sk.points.get(b)]).collect::<Option<Vec<_>>>() else { continue };
        let (mut su, mut sv) = ((f64::MAX, f64::MIN), (f64::MAX, f64::MIN));
        for (u, v) in &pts {
            fold(&mut su, *u);
            fold(&mut sv, *v);
        }
        // a rectangle along the sketch's axes: every end at a corner
        let at_end = |x: f64, s: (f64, f64)| (x - s.0).abs() < 1e-7 || (x - s.1).abs() < 1e-7;
        if !pts.iter().all(|(u, v)| at_end(*u, su) && at_end(*v, sv)) {
            continue;
        }
        let mut tab = Sketch::new(&format!("{} (tab)", sk.name), sk.offset);
        tab.end = sk.end;
        let mut len = 0.0;
        for ((r, o), _) in &sk.planes {
            if planes::dot(&r[2], &nb).abs() > 1e-6 {
                continue;
            }
            // the side one sheet thick runs across the plate
            let across_u = (su.1 - su.0 - t).abs() < 1e-6 && planes::dot(&r[0], &nb).abs() > 1.0 - 1e-6;
            let across_v = (sv.1 - sv.0 - t).abs() < 1e-6 && planes::dot(&r[1], &nb).abs() > 1.0 - 1e-6;
            if across_u == across_v {
                continue;
            }
            let at = |u: f64, v: f64| -> V3 { [0, 1, 2].map(|k| o[k] + u * r[0][k] + v * r[1][k]) };
            // its long sides, one on each face of the plate (the one in the plate's sketch plane first)
            let mut sides = if across_u {
                [(at(su.0, sv.0), at(su.0, sv.1)), (at(su.1, sv.0), at(su.1, sv.1))]
            } else {
                [(at(su.0, sv.0), at(su.1, sv.0)), (at(su.0, sv.1), at(su.1, sv.1))]
            };
            let off = |p: &V3| planes::dot(&[0, 1, 2].map(|k| p[k] - bo[k]), &nb).abs();
            sides.sort_by(|a, b| off(&a.0).total_cmp(&off(&b.0)));
            // (on the plate: each long side in one of its faces, within its outline)
            let on_plate = |p: &V3| {
                let rel = [0, 1, 2].map(|k| p[k] - bo[k]);
                let (u, v) = (planes::dot(&rel, &br[0]), planes::dot(&rel, &br[1]));
                (off(p).abs() < 1e-6 || (off(p) - t).abs() < 1e-6) && u > bu.0 - 1e-6 && u < bu.1 + 1e-6 && v > bv.0 - 1e-6 && v < bv.1 + 1e-6
            };
            if !sides.iter().all(|(p, q)| on_plate(p) && on_plate(q)) {
                continue;
            }
            len = if across_u { sv.1 - sv.0 } else { su.1 - su.0 };
            for e in [r[2], r[2].map(|x| -x)] {
                for (p, q) in sides {
                    // standing away from the plate: the far side's middle outside the plate's outline
                    let far = [0, 1, 2].map(|k| (p[k] + q[k]) / 2.0 + d * e[k]);
                    let rel = [0, 1, 2].map(|k| far[k] - bo[k]);
                    let (fu, fv) = (planes::dot(&rel, &br[0]), planes::dot(&rel, &br[1]));
                    if fu > bu.0 + 1e-6 && fu < bu.1 - 1e-6 && fv > bv.0 + 1e-6 && fv < bv.1 - 1e-6 {
                        continue;
                    }
                    let x = [0, 1, 2].map(|k| (q[k] - p[k]) / len);
                    for (org, xa) in [(p, x), (q, x.map(|c| -c))] {
                        tab.add_plane(&([xa, e, planes::cross(&xa, &e)], org), EDGE_TAB, false);
                    }
                }
            }
        }
        if tab.planes.is_empty() {
            continue;
        }
        for (k, p) in [(0.0, 0.0), (len, 0.0), (len, d), (0.0, d)].into_iter().enumerate() {
            tab.points.insert(k as u32 + 1, p);
        }
        tab.lines = vec![(1, 2), (2, 3), (3, 4), (4, 1)];
        let mut sf = out[pi].clone();
        sf.name = tab.name.clone();
        sf.sketch = Some(tab);
        adds.push((i, sf));
    }
    for (i, sf) in adds.into_iter().rev() {
        let pi = out.iter().position(|x| Some(x.name.as_str()) == out[i].profile.as_deref() && x.kind == "sketch").unwrap();
        out[pi].kind = "absorbed".into();
        out[pi].reason = "an extrude's sketch on the sheet's edge: the extrude is built as a tab, on a sketch of its outline in the sheet's plane".into();
        out[i].kind = "sheettab".into();
        out[i].alt_kind = None;
        out[i].profile = Some(sf.name.clone());
        out.insert(i, sf);
    }
}

/// An edge flange's profile: each of its lines along the sketch's x, in each plane read for the
/// sketch, as its two ends in the world (mm), [[x, y, z], [x, y, z]] from the profile's least x to
/// its greatest (the line through them is where the edge may run).
fn profile_bases_mm(sk: &Sketch) -> Vec<serde_json::Value> {
    let xs: Vec<f64> = sk.lines.iter().flat_map(|l| [l.0, l.1]).filter_map(|p| sk.points.get(&p)).map(|p| p.0).collect();
    let lo = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if hi - lo <= 1e-6 {
        return vec![];
    }
    let mut ys: Vec<f64> = Vec::new();
    for l in &sk.lines {
        let (Some(a), Some(b)) = (sk.points.get(&l.0), sk.points.get(&l.1)) else { continue };
        if (a.1 - b.1).abs() < 1e-9 && (a.0 - b.0).abs() > 1e-6 && !ys.iter().any(|y| (y - a.1).abs() < 1e-9) {
            ys.push(a.1);
        }
    }
    let mut out = Vec::new();
    for ((r, o), _) in &sk.planes {
        for y in &ys {
            let at = |x: f64| -> Vec<f64> { (0..3).map(|k| (o[k] + x * r[0][k] + y * r[1][k]) * 1000.0).collect() };
            out.push(serde_json::json!([at(lo), at(hi)]));
        }
    }
    out
}

fn hole_from_name(name: &str) -> Option<f64> {
    static C: OnceLock<Regex> = OnceLock::new();
    static T: OnceLock<Regex> = OnceLock::new();
    let clearance = C.get_or_init(|| Regex::new(r"^M(\d+(?:\.\d+)?)(?:x(\d+(?:\.\d+)?))?\s+(?:Clearance Hole|Durchgangsbohrung)").unwrap());
    let tapped = T.get_or_init(|| Regex::new(r"^(?:Tap Drill for )?M(\d+(?:\.\d+)?)(?:x(\d+(?:\.\d+)?))?\s+(?:Tapped Hole|Tap|Gewindebohrung)").unwrap());
    let row = |d: f64| ISO_METRIC.iter().find(|r| r.0 == d).copied();
    // a plain drilled hole named by its diameter (`Ø12.5 (12.5) Diameter Hole1`, likewise in
    // other languages); a slot (`Slot1`) is not a round hole
    static D: OnceLock<Regex> = OnceLock::new();
    let diameter = D.get_or_init(|| Regex::new(r"^(?:Ø|&#216;)\s*(\d+(?:[.,]\d+)?)\s*(?:\(|mm|$)").unwrap());
    if let Some(c) = diameter.captures(name) {
        let lower = name.to_lowercase();
        if lower.contains("langloch") || lower.contains("slot") {
            return None;
        }
        return c[1].replace(',', ".").parse().ok();
    }
    if let Some(c) = clearance.captures(name) {
        return row(c[1].parse().ok()?).map(|r| r.2);
    }
    if let Some(c) = tapped.captures(name) {
        let d: f64 = c[1].parse().ok()?;
        let p = match c.get(2) {
            Some(m) => m.as_str().parse().ok()?,
            None => row(d)?.1,
        };
        return Some(py_round(d - p, 9));
    }
    None
}

fn transpose(r: &[V3; 3]) -> [V3; 3] {
    let mut t = [[0.0; 3]; 3];
    for (i, row) in t.iter_mut().enumerate() {
        for (j, x) in row.iter_mut().enumerate() {
            *x = r[j][i];
        }
    }
    t
}

fn inverse_rotation_origin(frame: &[V3; 3], translation: V3) -> V3 {
    std::array::from_fn(|i| -frame[i].iter().zip(translation).map(|(a, b)| a * b).sum::<f64>())
}

/// Retain alternative interpretations of recorded rigid transforms for the rebuild check.
fn rotation_planes(sk: &mut Sketch) {
    let recorded = sk.planes.clone();
    // a frame read after a plane reference is a recorded transform too, though found by its shape
    let turned = |how: &str| how.contains("rotation") || how.contains("frame after its plane reference");
    for (fr, how) in &recorded {
        if turned(how) {
            sk.add_plane(&(transpose(&fr.0), fr.1), &format!("{how} (transposed)"), false);
        }
    }
    for (fr, how) in &recorded {
        if !turned(how) || !fr.1.iter().any(|v| v.abs() > 1e-12) {
            continue;
        }
        let origin = inverse_rotation_origin(&fr.0, fr.1);
        sk.add_plane(&(fr.0, origin), &format!("{how} (inverse translation)"), false);
        sk.add_plane(&(transpose(&fr.0), origin), &format!("{how} (transposed, inverse translation)"), false);
    }
}

/// A plane offset along itself would not have moved: a reference plane that reads that way keeps
/// its offset inverted, and a sketch on it goes first where the offset then takes it out.
fn planes_offset_along_themselves(features: &mut [Feature]) {
    let along = |(r, t): &Frame| t.iter().any(|v| v.abs() > 1e-12) && (0..3).map(|k| r[2][k] * t[k]).sum::<f64>().abs() < 1e-12;
    let wrong: Vec<Frame> = features.iter().filter(|f| f.kind == "plane").filter_map(|f| f.frame).filter(along).collect();
    for sk in features.iter_mut().filter_map(|f| f.sketch.as_mut()) {
        let Some((first, _)) = sk.planes.first() else { continue };
        // (also one behind a transform that moves nothing: the reference's offset is the only one)
        let unmoved = |f: &Frame| f.1.iter().all(|v| v.abs() < 1e-12);
        let found = sk.planes.iter().take(if unmoved(first) { 2 } else { 1 })
            .find(|p| wrong.iter().any(|w| w.0 == p.0 .0 && w.1 == p.0 .1) && (unmoved(first) == (p.0 != *first)) && p.0 .0 == first.0);
        let Some(&((r, _), ref how)) = found else { continue };
        let t = found.unwrap().0 .1;
        let how = format!("{how} (on the offset plane)");
        let origin = inverse_rotation_origin(&r, t);
        if let Some(at) = sk.planes.iter().position(|p| p.0 .0 == r && (0..3).all(|k| (p.0 .1[k] - origin[k]).abs() < 1e-9)) {
            sk.planes.remove(at);
        }
        sk.planes.insert(0, ((r, origin), how));
    }
}

/// Try first the plane a hole's placement sketch records as a transform into its own axes.
///
/// A plane reference can hold the plane as a rotation and a translation expressed in the plane's
/// axes: the axes are then the rotation's columns, the origin the translation taken back through
/// it. Without a translation, or where a named plane settled the frame, the order stays.
fn placement_rotation_first(sk: &mut Sketch) {
    let Some(((axes, t), how)) = sk.planes.first() else { return };
    if !how.contains("rotation in") || !how.ends_with("plane reference") || !t.iter().any(|v| v.abs() > 1e-12) || sk.planes[1..].iter().any(|p| p.1 == *how) {
        return;
    }
    let (cols, origin) = (transpose(axes), inverse_rotation_origin(axes, *t));
    let close = |a: &V3, b: &V3| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt() < 1e-9;
    let same = |p: &Frame| p.0.iter().zip(&cols).all(|(a, b)| close(a, b)) && close(&p.1, &origin);
    if let Some(i) = sk.planes.iter().position(|(p, _)| same(p)) {
        let first = sk.planes.remove(i);
        sk.planes.insert(0, first);
    }
}

/// A record that is a cosmetic thread by its class number alone, corrected to a Hole Wizard hole
/// where KeyWords lists that name as one and a sketch follows it. The numbering can drift. A
/// hole's named sizes prove nothing here: the thread of a tapped hole carries them too.
fn holes_numbered_as_threads(mut named: Vec<Named>, kw: &str) -> Vec<Named> {
    let is_sketch = |x: &Named| x.1.cls == SKETCH || x.1.cls == "mo3DProfileFeature_c";
    let listed: HashSet<String> = kw_features(kw).into_iter().filter(|x| x.0 == "HoleWizard").map(|x| x.1).collect();
    let holes: Vec<usize> = (0..named.len())
        .filter(|&n| {
            let (_, r, nm) = &named[n];
            r.cls == "moCosmeticThread_c" && !r.new_class && listed.contains(nm) && named.get(n + 1).is_some_and(is_sketch)
        })
        .collect();
    for n in holes {
        named[n].1.cls = HOLE.into();
    }
    named
}

/// A hole's placement sketch goes before it; transposed rotations as later candidates; unused
/// plane-less sketches absorbed; profiles with no curves TBD; fillets after what they round.
/// The faces of the part's own solid by the tag SolidWorks puts on each (with help from
/// cadkit-kernel: the Parasolid attribute `FACE_ID_2001`; see the Python `_tagged_faces`):
/// (kind, feature id, local) -> the faces' surface node indices.
fn tagged_faces(part: &crate::parasolid::Partition) -> std::collections::BTreeMap<(i64, i64, i64), Vec<(i64, i64)>> {
    use crate::parasolid::F;
    let chars = |f: Option<&F>| -> String {
        match f {
            Some(F::List(v)) => v.iter().map(F::ch).collect(),
            Some(F::Char(c)) => c.to_string(),
            _ => String::new(),
        }
    };
    let mut names: HashMap<i64, String> = HashMap::new();
    let mut out: std::collections::BTreeMap<(i64, i64, i64), Vec<(i64, i64)>> = std::collections::BTreeMap::new();
    for face in part.of_type("FACE") {
        let surf = face.p("surface");
        if part.get(surf).is_none() {
            continue;
        }
        let (mut a, mut hops) = (face.p("attributes_groups"), 0);
        while hops < 64 {
            let Some(at) = part.get(a) else { break };
            hops += 1;
            if at.name != "ATTRIBUTE" {
                break;
            }
            let d = at.p("definition");
            let name = names
                .entry(d)
                .or_insert_with(|| part.get(d).and_then(|dn| part.get(dn.p("identifier"))).map_or(String::new(), |idn| chars(idn.get("string"))))
                .clone();
            if name == "FACE_ID_2001" {
                let mut vals: Vec<i64> = Vec::new();
                if let Some(F::List(ps)) = at.get("fields") {
                    for p in ps {
                        if let Some(nv) = part.get(p.ptr()) {
                            if nv.name == "INT_VALUES" {
                                if let Some(F::List(vs)) = nv.get("values") {
                                    vals.extend(vs.iter().map(F::int));
                                }
                            }
                        }
                    }
                }
                if vals.len() >= 5 {
                    out.entry((vals[0], vals[1], vals[4])).or_default().push((surf, face.index));
                }
            }
            a = at.p("next");
        }
    }
    out
}

/// A surface cut's cutting sheets [(STEP text, a point on it in mm)]: the saved solid's faces
/// tagged kind 53 with the cut's feature id (the cut's own imprint), one extended one-face sheet
/// per face (Converter::cut_sheets). Empty when they aren't there. Python `_cut_sheet`.
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn cut_sheet(sw: &SwFile, fid: u32, name: &str) -> Vec<(String, [f64; 3])> {
    let srcs = crate::step::parasolid_sources(sw);
    let Some((_n, data)) = srcs.first() else { return Vec::new() };
    let Ok(part) = crate::parasolid::read(data) else { return Vec::new() };
    let tagged = tagged_faces(&part);
    let ids: Vec<i64> = tagged
        .iter()
        .filter(|((kind, f_id, _loc), _)| *kind == 53 && *f_id == fid as i64)
        .flat_map(|(_, faces)| faces.iter().map(|(_s, fc)| *fc))
        .collect();
    if ids.is_empty() {
        return Vec::new();
    }
    crate::xtgeom::Converter::new(&part).cut_sheets(&ids, name)
}

/// A decoded surface cut's inputs: the boundary surface it used is absorbed (its geometry is the
/// cut's sheet, imported from the solid), and so is a 3D sketch that made the surface's curves
/// when nothing solid stands between it and the boundary surface. Python `_absorb_surface_inputs`.
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn absorb_surface_inputs(feats: &mut [Feature]) {
    let solid = |k: &str| matches!(k, "boss" | "cut" | "revolve" | "revcut" | "sweep" | "sweepcut" | "import");
    for i in 0..feats.len() {
        if feats[i].kind != "surfcut" {
            continue;
        }
        for j in (0..i).rev() {
            if solid(&feats[j].kind) {
                break;
            }
            if feats[j].kind == "tbd" && feats[j].cls == "moNetBlend_c" {
                feats[j].kind = "absorbed".into();
                feats[j].reason = "its surface is the cut's sheet, imported from the solid".into();
                for k in (0..j).rev() {
                    if solid(&feats[k].kind) {
                        break;
                    }
                    if feats[k].kind == "tbd" && feats[k].cls == "mo3DProfileFeature_c" {
                        feats[k].kind = "absorbed".into();
                        feats[k].reason = "its curves made the surface the cut uses".into();
                        break;
                    }
                }
                break;
            }
        }
    }
}

/// The draft angles KeyWords lists for an extrude, in degrees: D3 its first direction's, D4 its
/// second's (None for a straight side); None where it has none. Which way the walls lean is not
/// read: the rebuild check tries both.
fn extrude_drafts(dim: impl Fn(&str) -> Option<String>, b: &[u8], lo: usize, hi: usize) -> Option<[Option<f64>; 2]> {
    let out = ["D3", "D4"].map(|k| {
        let t = dim(k)?.replace("&#176;", "\u{b0}").replace("&deg;", "\u{b0}");
        if !t.contains('\u{b0}') { return None; }
        let named = shown_number(&t).and_then(|(v, dec)| {
            let half = 0.5 * 10f64.powi(-dec) + 1e-9;
            parameter_records(b, lo, hi).iter().filter(|(_, n)| n == k).filter_map(|(pos, _)| param_value(b, *pos))
                .filter(|raw| *raw > 0.0 && *raw < std::f64::consts::PI)
                .map(f64::to_degrees).find(|angle| (*angle - v).abs() <= half)
        });
        named.or_else(|| kw_angle(&t, b, lo, hi)).filter(|v| *v > 0.0 && *v < 89.0)
    });
    out.iter().any(Option::is_some).then_some(out)
}

/// A KeyWords angle in degrees ("12.5°"), exact where the record (`b[lo..hi]`) keeps a double
/// in radians that rounds to it (see the Python `_kw_angle`).
fn kw_angle(text: &str, b: &[u8], lo: usize, hi: usize) -> Option<f64> {
    let (v, dec) = shown_number(text)?;
    let half = 0.5 * 10f64.powi(-dec) + 1e-9;
    let mut i = lo;
    while i + 8 < hi && i + 8 <= b.len() {
        let d = f64_at(b, i);
        if 1e-6 < d && d < std::f64::consts::PI && (d.to_degrees() - v).abs() <= half {
            return Some(d.to_degrees());
        }
        i += 1;
    }
    Some(v)
}

/// A draft's or move face's faces are found by where they end up: the part's own flat faces
/// (see the Python `_final_planes`).
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn final_planes(sw: &SwFile, feats: &mut [Feature]) {
    if !feats.iter().any(|f| f.kind == "draft" || f.kind == "moveface") {
        return;
    }
    let mut planes: Vec<([f64; 3], [f64; 3])> = Vec::new();
    let srcs = crate::step::parasolid_sources(sw);
    if let Some((_n, data)) = srcs.first() {
        if let Ok(part) = crate::parasolid::read(data) {
            for v in tagged_faces(&part).values() {
                for n in v.iter().filter_map(|(s, _)| part.get(*s)).filter(|n| n.name == "PLANE") {
                    let p = n.v("pvec");
                    planes.push((n.v("normal"), [p[0] * 1000.0, p[1] * 1000.0, p[2] * 1000.0]));
                }
            }
        }
    }
    for f in feats.iter_mut().filter(|f| f.kind == "draft" || f.kind == "moveface") {
        f.final_planes = planes.clone();
        if planes.is_empty() {
            f.reason = format!("{}'s faces: the part's own solid not read", f.kind);
            f.kind = "tbd".into();
        }
    }
}

/// The line two planes meet on, as (a point, a unit direction), mm (see the Python `_plane_line`).
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn plane_line(p1: [f64; 3], n1: [f64; 3], p2: [f64; 3], n2: [f64; 3]) -> Option<[[f64; 3]; 2]> {
    let d = [n1[1] * n2[2] - n1[2] * n2[1], n1[2] * n2[0] - n1[0] * n2[2], n1[0] * n2[1] - n1[1] * n2[0]];
    let dd = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    if dd < 1e-12 {
        return None;
    }
    let h1 = (n1[0] * p1[0] + n1[1] * p1[1] + n1[2] * p1[2]) * 1000.0;
    let h2 = (n2[0] * p2[0] + n2[1] * p2[1] + n2[2] * p2[2]) * 1000.0;
    let a = [n2[1] * d[2] - n2[2] * d[1], n2[2] * d[0] - n2[0] * d[2], n2[0] * d[1] - n2[1] * d[0]];
    let b = [d[1] * n1[2] - d[2] * n1[1], d[2] * n1[0] - d[0] * n1[2], d[0] * n1[1] - d[1] * n1[0]];
    let pt = [0, 1, 2].map(|k| (h1 * a[k] + h2 * b[k]) / dd);
    let ln = dd.sqrt();
    Some([pt, [d[0] / ln, d[1] / ln, d[2] / ln]])
}

/// For each fillet and chamfer edge between two flat faces, the line those faces meet on; and a
/// fillet's own faces' axes where all are cylinders (see the Python `_edge_lines`).
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn edge_lines(sw: &SwFile, feats: &mut [Feature]) {
    if !feats.iter().any(|f| (f.kind == "fillet" || f.kind == "chamfer") && !f.edges.is_empty()) {
        return;
    }
    let srcs = crate::step::parasolid_sources(sw);
    let Some((_n, data)) = srcs.first() else { return };
    let Ok(part) = crate::parasolid::read(data) else { return };
    let tagged = tagged_faces(&part);
    if tagged.is_empty() {
        return;
    }
    let planes: HashMap<(i64, i64, i64), Vec<([f64; 3], [f64; 3])>> = tagged
        .iter()
        .map(|(k, v)| (*k, v.iter().filter_map(|(s, _)| part.get(*s)).filter(|n| n.name == "PLANE").map(|n| (n.v("pvec"), n.v("normal"))).collect::<Vec<_>>()))
        .filter(|(_, v)| !v.is_empty())
        .collect();
    for f in feats.iter_mut() {
        if !((f.kind == "fillet" || f.kind == "chamfer") && !f.edges.is_empty()) {
            continue;
        }
        // a fillet's own faces (kind 72): each a cylinder whose axis runs along the edge it rounds
        let own: Vec<&crate::parasolid::Node> = tagged
            .iter()
            .filter(|((kind, fid, _), _)| *kind == 72 && *fid == f.fid as i64)
            .flat_map(|(_, v)| v.iter().filter_map(|(s, _)| part.get(*s)))
            .collect();
        // likewise a chamfer of round edges (a hole's rim): its own faces cones (see the Python)
        if !own.is_empty()
            && ((f.kind == "fillet" && own.iter().all(|n| n.name == "CYLINDER"))
                || (f.kind == "chamfer" && own.iter().all(|n| n.name == "CONE")))
        {
            f.round_axes = own
                .iter()
                .map(|n| {
                    let p = n.v("pvec");
                    ([p[0] * 1000.0, p[1] * 1000.0, p[2] * 1000.0], n.v("axis"), n.r("radius") * 1000.0)
                })
                .collect();
        }
    }
    // kind 40 an end; a side is 74 on a boss, 83 on a cut (as read on our own samples)
    let plane_of = |r: &FaceRef| -> Option<([f64; 3], [f64; 3])> {
        let kinds: &[i64] = if r.side { &[74, 83] } else { &[40] };
        kinds.iter().find_map(|k| planes.get(&(*k, r.fid as i64, r.v as i64)).map(|v| v[0]))
    };
    for f in feats.iter_mut() {
        if !((f.kind == "fillet" || f.kind == "chamfer") && !f.edges.is_empty()) {
            continue;
        }
        f.edge_lines = f
            .edges
            .iter()
            .map(|(a, b)| match (plane_of(a), plane_of(b)) {
                (Some((p1, n1)), Some((p2, n2))) => plane_line(p1, n1, p2, n2),
                _ => None,
            })
            .collect();
    }
}

/// Plane candidates for a hole's placement sketch from the hole's own cylinders in the part's
/// solid: the idea ported from cadkit-kernel crates/ck-swedit/src/hole.rs, MIT OR Apache-2.0
/// (the sketch's normal the hole's axis, at its entry). See the Python `_hole_planes`.
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn hole_planes(sw: &SwFile, feats: &mut [Feature]) {
    if !feats.iter().any(|f| f.kind == "hole" && f.profile.is_some()) {
        return;
    }
    let srcs = crate::step::parasolid_sources(sw);
    let Some((_n, data)) = srcs.first() else { return };
    let Ok(part) = crate::parasolid::read(data) else { return };
    let tagged = tagged_faces(&part);
    if tagged.is_empty() {
        return;
    }
    let dot = |a: [f64; 3], c: [f64; 3]| a[0] * c[0] + a[1] * c[1] + a[2] * c[2];
    let cross = |a: [f64; 3], c: [f64; 3]| [a[1] * c[2] - a[2] * c[1], a[2] * c[0] - a[0] * c[2], a[0] * c[1] - a[1] * c[0]];
    let mut units: Vec<[f64; 3]> = Vec::new();
    for k in 0..3 {
        for sg in [1.0, -1.0] {
            let mut u = [0.0; 3];
            u[k] = sg;
            units.push(u);
        }
    }
    let holes: Vec<(u32, String)> = feats.iter().filter(|f| f.kind == "hole").filter_map(|f| f.profile.clone().map(|p| (f.fid, p))).collect();
    for (fid, prof) in holes {
        let mut axes: Vec<([f64; 3], [f64; 3])> = Vec::new();
        for ((_kind, f_id, _loc), surfs) in &tagged {
            if *f_id != fid as i64 {
                continue;
            }
            for n in surfs.iter().filter_map(|(s, _)| part.get(*s)) {
                if n.name != "CYLINDER" {
                    continue;
                }
                let ax = n.v("axis");
                if ax.iter().fold(0.0f64, |m, c| m.max(c.abs())) <= 1.0 - 1e-9 {
                    continue;
                }
                let a = ax.map(|c| c.round() + 0.0);
                let pv = n.v("pvec");
                if !axes.iter().any(|(b, q)| *b == a && *q == pv) {
                    axes.push((a, pv));
                }
            }
        }
        if axes.is_empty() {
            continue;
        }
        let Some(f) = feats.iter_mut().find(|f| f.kind == "sketch" && f.name == prof) else { continue };
        let Some(sk) = f.sketch.as_mut() else { continue };
        if sk.points.is_empty() {
            continue;
        }
        let pts: Vec<(f64, f64)> = sk.points.values().copied().collect();
        let on_axis = |w: [f64; 3]| {
            axes.iter().any(|(a, pv)| {
                let d = [w[0] - pv[0], w[1] - pv[1], w[2] - pv[2]];
                (dot(d, d) - dot(d, *a).powi(2)).max(0.0).sqrt() < 1e-6
            })
        };
        let mut scored: Vec<(usize, Frame)> = Vec::new();
        for (a, pv) in &axes {
            for nrm in [*a, a.map(|c| -c)] {
                for x in &units {
                    if dot(*x, nrm).abs() > 1e-9 {
                        continue;
                    }
                    let y = cross(nrm, *x);
                    for (u, v) in &pts {
                        let t = [0, 1, 2].map(|i| pv[i] - u * x[i] - v * y[i]);
                        let hits = pts.iter().filter(|(p, q)| on_axis([0, 1, 2].map(|i| t[i] + p * x[i] + q * y[i]))).count();
                        scored.push((hits, ([*x, y, nrm], t)));
                    }
                }
            }
        }
        let best = scored.iter().map(|s| s.0).max().unwrap_or(0);
        let off = |fr: &Frame| {
            let (t, n) = (fr.1, fr.0[2]);
            (dot(t, t) - dot(t, n).powi(2)).max(0.0).sqrt()
        };
        let mut top: Vec<Frame> = scored.into_iter().filter(|s| s.0 == best).map(|s| s.1).collect();
        top.sort_by(|p, q| off(p).partial_cmp(&off(q)).unwrap()); // stable, as Python's sorted
        top.truncate(4);
        for fr in top.iter().rev() {
            sk.add_plane(fr, "the hole's own axis in the solid (after cadkit-kernel's hole.rs)", true);
        }
    }
}

/// Each 3D-placed hole point's axis from the hole's own cylinders in the part's solid (the tags
/// of tagged_faces, as in hole_planes): the point lies on the axis line of the hole drilled
/// there, and the cylinder's radius is the hole's. The axis is oriented into the material by the
/// wall face's trimmed extent (its edge charts and circle centres run from the entry at the
/// point to the wall's far end); the rebuild's flip pick settles the rest. A sketch point no
/// tagged cylinder of the hole's radius holds drills no hole in the solid (a construction
/// point): it is left out, and the solid's own count decides in the rebuild. No axis is guessed.
/// (Python `_hole_point_axes`.)
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn hole_point_axes(sw: &SwFile, feats: &mut [Feature]) {
    if !feats.iter().any(|f| f.kind == "hole" && !f.points3d.is_empty()) {
        return;
    }
    let srcs = crate::step::parasolid_sources(sw);
    let Some((_n, data)) = srcs.first() else { return };
    let Ok(part) = crate::parasolid::read(data) else { return };
    let tagged = tagged_faces(&part);
    let dot = |a: [f64; 3], c: [f64; 3]| a[0] * c[0] + a[1] * c[1] + a[2] * c[2];
    let holes: Vec<usize> = feats.iter().enumerate().filter(|(_, f)| f.kind == "hole" && !f.points3d.is_empty()).map(|(i, _)| i).collect();
    for hi in holes {
        let fid = feats[hi].fid as i64;
        // each cylinder tagged with the hole's id: axis, a point on it, radius, trim points
        let mut cyls: Vec<([f64; 3], [f64; 3], f64, Vec<[f64; 3]>)> = Vec::new();
        for ((_kind, f_id, _loc), surfs) in &tagged {
            if *f_id != fid {
                continue;
            }
            for (s, fc) in surfs {
                let Some(n) = part.get(*s) else { continue };
                if n.name != "CYLINDER" {
                    continue;
                }
                let mut ep = face_edge_points(&part, *fc);
                ep.extend(face_points(&part, *fc));
                cyls.push((n.v("axis"), n.v("pvec"), n.r("radius"), ep));
            }
        }
        let diameter = feats[hi].hole.get("diameter").and_then(|v| v.as_f64());
        let mut axes: Vec<([f64; 3], [f64; 3])> = Vec::new();
        for pt in feats[hi].points3d.clone() {
            for (a, pv, radius, ep) in &cyls {
                let d = [pt[0] - pv[0], pt[1] - pv[1], pt[2] - pv[2]];
                if (dot(d, d) - dot(d, *a).powi(2)).max(0.0).sqrt() >= 1e-6 {
                    continue;
                }
                if let Some(dia) = diameter {
                    if (radius - dia / 2000.0).abs() > 1e-5 {
                        continue; // not this hole's wall (a radius that isn't the hole's)
                    }
                }
                let ss: Vec<f64> = ep.iter().map(|q| dot([q[0] - pt[0], q[1] - pt[1], q[2] - pt[2]], *a)).filter(|s| s.abs() > 1e-9).collect();
                // Python's max(ss, key=abs): the first of the farthest, so a strict fold
                let mut far: Option<f64> = None;
                for s in ss {
                    if far.is_none_or(|b| s.abs() > b.abs()) {
                        far = Some(s);
                    }
                }
                let Some(far) = far else { continue }; // no trimmed extent: another wall may
                axes.push((pt, if far > 0.0 { *a } else { a.map(|c| -c) }));
                break;
            }
        }
        if !axes.is_empty() {
            feats[hi].hole_axes = axes;
        } else {
            feats[hi].kind = "tbd".into();
            feats[hi].reason = "hole's placement: no point's cylinder found in the solid".into();
        }
    }
}

/// Circular edges in the part's own saved solid, with their loop orientation.
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn saved_circular_edges(sw: &SwFile) -> Vec<std::rc::Rc<crate::xtgeom::Edge>> {
    let mut out = Vec::new();
    for (_name, data) in crate::step::parasolid_sources(sw) {
        let Ok(part) = crate::parasolid::read(&data) else { continue };
        let bodies = crate::xtgeom::Converter::new(&part).bodies();
        for body in bodies {
            for shell in body.outer.iter().chain(body.voids.iter()) {
                for face in &shell.faces {
                    for lp in &face.loops {
                        for (edge, _orientation) in &lp.edges {
                            if matches!(&edge.curve, crate::xtgeom::CurveSpec::Circle(..)) && edge.start.is_some() && edge.end.is_some() {
                                out.push(edge.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Resolve a repeated sketch's ambiguous centres and arc senses from its saved circular edges.
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn correct_sketch_from_saved(sk: &mut Sketch, edges: &[std::rc::Rc<crate::xtgeom::Edge>]) {
    let Some((frame, _)) = sk.planes.first() else { return };
    let ([x, y, normal], origin) = *frame;
    let points = sk.points.clone();
    if points.is_empty() {
        return;
    }
    let dot = crate::xtgeom::dot;
    let dist = crate::xtgeom::dist;
    let world = |p: (f64, f64)| [0, 1, 2].map(|i| origin[i] + p.0 * x[i] + p.1 * y[i]);
    let point_id = |p: V3| {
        let q = [0, 1, 2].map(|i| p[i] - origin[i]);
        let uv = (dot(q, x), dot(q, y));
        let mut best: Option<(u32, f64)> = None;
        for (&pid, &at) in &points {
            let d = (at.0 - uv.0).hypot(at.1 - uv.1);
            if best.is_none_or(|(_, current)| d < current) {
                best = Some((pid, d));
            }
        }
        let (pid, d) = best?;
        (d <= 5e-5).then_some(pid)
    };

    for (n, (a, b, ctr)) in sk.arcs.clone().into_iter().enumerate() {
        let (Some(&pa), Some(&pb), Some(&pc)) = (points.get(&a), points.get(&b), points.get(&ctr)) else { continue };
        let centre = world(pc);
        let radius = (pa.0 - pc.0).hypot(pa.1 - pc.1);
        let mut choices = HashSet::new();
        for edge in edges {
            let crate::xtgeom::CurveSpec::Circle(c, normal2, _axis, r) = &edge.curve else { continue };
            if dist(centre, *c) > 1e-6 || (radius - r).abs() > 1e-6 || (dot(*c, normal) - dot(origin, normal)).abs() > 5e-5 {
                continue;
            }
            let ends = [world(pa), world(pb)];
            let (Some(start), Some(end)) = (edge.start.as_ref(), edge.end.as_ref()) else { continue };
            let saved = [start.point, end.point];
            let touches = ends.iter().any(|p| saved.iter().map(|q| dist(*p, *q)).fold(f64::INFINITY, f64::min) <= 5e-5);
            if dist(saved[0], saved[1]) < TOL || !touches {
                continue;
            }
            let forward = edge.same_sense == (dot(*normal2, normal) > 0.0);
            let directed = if forward { saved } else { [saved[1], saved[0]] };
            if let (Some(first), Some(last)) = (point_id(directed[0]), point_id(directed[1])) {
                if first != last {
                    choices.insert((first, last));
                }
            }
        }
        if choices.len() == 1 {
            let (a2, b2) = choices.iter().next().copied().unwrap();
            sk.arcs[n] = (a2, b2, ctr);
        }
    }

    let mut full: Vec<(V3, u32, f64)> = Vec::new();
    for edge in edges {
        let crate::xtgeom::CurveSpec::Circle(centre, _normal, _axis, radius) = &edge.curve else { continue };
        let (Some(start), Some(end)) = (edge.start.as_ref(), edge.end.as_ref()) else { continue };
        if dist(start.point, end.point) >= TOL {
            continue;
        }
        let Some(pid) = point_id(*centre) else { continue };
        if points.iter().any(|(&p, &at)| {
            p != pid && ((at.0 - points[&pid].0).hypot(at.1 - points[&pid].1) - radius).abs() <= 1e-6
        }) {
            full.push((*centre, pid, *radius));
        }
    }
    for (n, (ctr, radius)) in sk.circles.clone().into_iter().enumerate() {
        let Some(&point) = points.get(&ctr) else { continue };
        let centre = world(point);
        if full.iter().any(|(c, _p, r)| dist(centre, *c) <= 1e-6 && (radius - r).abs() <= 1e-6) {
            continue;
        }
        let mut best: Vec<(u32, f64, f64)> = Vec::new();
        for &(c, pid, r) in &full {
            let d = dist(centre, c);
            if let Some(item) = best.iter_mut().find(|(p, saved_r, _)| *p == pid && *saved_r == r) {
                item.2 = item.2.min(d);
            } else {
                best.push((pid, r, d));
            }
        }
        if best.is_empty() {
            continue;
        }
        let mut nearest = 0;
        for i in 1..best.len() {
            if best[i].2 < best[nearest].2 {
                nearest = i;
            }
        }
        let distance = best[nearest].2;
        if best.iter().filter(|item| (item.2 - distance).abs() <= 1e-9).count() == 1 {
            sk.circles[n] = (best[nearest].0, best[nearest].1);
        }
    }
}

/// Select contours whose geometry belongs to each repeated feature's own saved side faces.
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn select_boss_loops(part: &crate::parasolid::Partition, feats: &mut [Feature], targets: &HashSet<String>) {
    let tagged = tagged_faces(part);
    if tagged.is_empty() {
        return;
    }
    let sketches: HashMap<String, Sketch> = feats.iter().filter(|f| f.kind == "sketch").filter_map(|f| f.sketch.clone().map(|sk| (f.name.clone(), sk))).collect();
    let dist = crate::xtgeom::dist;
    for f in feats {
        if !["boss", "cut"].contains(&f.kind.as_str()) || !f.profile.as_ref().is_some_and(|p| targets.contains(p)) {
            continue;
        }
        let Some(sk) = f.profile.as_ref().and_then(|p| sketches.get(p)) else { continue };
        let Some((frame, _)) = sk.planes.first() else { continue };
        let ([x, y, _normal], origin) = *frame;
        let loops: Vec<Vec<String>> = crate::design::loops(sk).into_iter().map(|(ids, _poly)| ids).collect();
        let loop_count = loops.len();
        if loop_count < 2 {
            continue;
        }
        let world = |p: (f64, f64)| [0, 1, 2].map(|i| origin[i] + p.0 * x[i] + p.1 * y[i]);
        let mut own: Vec<(&crate::parasolid::Node, i64)> = Vec::new();
        for ((kind, fid, _local), surfaces) in &tagged {
            if *fid != f.fid as i64 || ![74, 83].contains(kind) {
                continue;
            }
            for (surface, face) in surfaces {
                if let Some(node) = part.get(*surface) {
                    own.push((node, *face));
                }
            }
        }
        let mut selected = Vec::new();
        for ids in loops {
            let mut evidence = false;
            if ids.len() == 1 && ids[0].starts_with('c') {
                let index = ids[0][1..].parse::<usize>().ok().and_then(|n| n.checked_sub(1));
                if let Some((ctr, radius)) = index.and_then(|n| sk.circles.get(n)).copied() {
                    let Some(&point) = sk.points.get(&ctr) else { continue };
                    let centre = world(point);
                    for (surface, _face) in &own {
                        let saved_radius = surface.get("radius").map_or(0.0, crate::parasolid::F::real);
                        if surface.name != "CYLINDER" || (saved_radius - radius).abs() > 1e-6 || surface.get("axis").is_none() {
                            continue;
                        }
                        let pvec = surface.v("pvec");
                        let axis = surface.v("axis");
                        let delta = [0, 1, 2].map(|i| pvec[i] - centre[i]);
                        let along = crate::xtgeom::dot(delta, axis);
                        let off = (crate::xtgeom::dot(delta, delta) - along * along).max(0.0).sqrt();
                        if off <= 1e-6 {
                            evidence = true;
                            break;
                        }
                    }
                }
            } else {
                let mut points = HashSet::new();
                for curve in &ids {
                    let Some(n) = curve.get(1..).and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1)) else { continue };
                    if curve.starts_with('l') {
                        if let Some(&(a, b)) = sk.lines.get(n) {
                            points.extend([a, b]);
                        }
                    } else if curve.starts_with('a') {
                        if let Some(&(a, b, _)) = sk.arcs.get(n) {
                            points.extend([a, b]);
                        }
                    }
                }
                'faces: for (_surface, face) in &own {
                    for p in face_points(part, *face) {
                        if points.iter().filter_map(|q| sk.points.get(q)).any(|q| dist(world(*q), p) <= 5e-5) {
                            evidence = true;
                            break 'faces;
                        }
                    }
                }
            }
            if evidence {
                selected.push(ids);
            }
        }
        if !selected.is_empty() && selected.len() < loop_count {
            f.selected_loops = Some(selected);
        }
    }
}

#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn correct_repeated_sketches(sw: &SwFile, feats: &mut [Feature]) {
    let mut uses: HashMap<String, usize> = HashMap::new();
    for f in feats.iter() {
        if ["boss", "cut"].contains(&f.kind.as_str()) {
            if let Some(profile) = f.profile.as_ref() {
                *uses.entry(profile.clone()).or_insert(0) += 1;
            }
        }
    }
    let targets: HashSet<String> = uses.into_iter().filter(|(_, count)| *count > 1).map(|(name, _)| name).collect();
    if targets.is_empty() {
        return;
    }
    let edges = saved_circular_edges(sw);
    if edges.is_empty() {
        return;
    }
    for f in feats.iter_mut() {
        if f.kind == "sketch" && targets.contains(&f.name) {
            if let Some(sk) = f.sketch.as_mut() {
                correct_sketch_from_saved(sk, &edges);
            }
        }
    }
    let sources = crate::step::parasolid_sources(sw);
    let Some((_name, data)) = sources.first() else { return };
    let Ok(part) = crate::parasolid::read(data) else { return };
    select_boss_loops(&part, feats, &targets);
}

/// A sketch used by a second feature is written again as `SketchN<k>`: no points and no plane
/// reference of its own, only which of SketchN's contours it takes (not read). It is given
/// SketchN's geometry and planes; the rebuild check says if that holds. A matching earlier
/// extrude is reassigned to the clone, which moves immediately before that extrude.
fn shared_sketches(out: &mut Vec<Feature>) {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^(.*)<\d+>$").unwrap());
    // SolidWorks makes the copy as the feature is made, so its id is the feature's and one, and its
    // record comes after the feature's: the sketch before that one in the records is another feature's
    let solid = |f: &Feature| ["boss", "cut", "revolve", "revcut"].contains(&f.kind.as_str());
    let owner: HashMap<String, usize> = out.iter().filter(|f| f.kind == "sketch" && f.fid != 0 && re.is_match(&f.name))
        .filter_map(|f| Some((f.name.clone(), out.iter().rposition(|g| g.fid != 0 && g.kind != "sketch" && g.fid == f.fid - 1)?))).collect();
    let mut real: Option<String> = None;
    for i in 0..out.len() {
        if out[i].kind == "sketch" && !re.is_match(&out[i].name) {
            real = Some(out[i].name.clone());
        } else if real.is_some() && solid(&out[i]) && out[i].profile.as_ref().and_then(|p| owner.get(p)).is_some_and(|&o| o != i) {
            out[i].profile = real.clone();
        }
    }
    let base: HashMap<String, Sketch> = out
        .iter()
        .filter_map(|f| f.sketch.as_ref().filter(|s| !s.points.is_empty()).map(|s| (f.name.clone(), s.clone())))
        .collect();
    let mut moves: Vec<(String, usize, String, usize)> = Vec::new();
    for index in 0..out.len() {
        let Some(&made) = owner.get(&out[index].name).filter(|_| out[index].kind == "sketch") else { continue };
        if solid(&out[made]) && re.captures(&out[index].name).is_some_and(|m| base.contains_key(&m[1])) {
            out[made].profile = Some(out[index].name.clone());
            moves.push((out[index].name.clone(), out[index].offset, out[made].name.clone(), out[made].offset));
        }
    }
    for index in 0..out.len() {
        let Some(s) = out[index].sketch.as_ref() else { continue };
        if !s.points.is_empty() || !s.planes.is_empty() {
            continue;
        }
        let Some(base_name) = re.captures(&out[index].name).map(|m| m[1].to_string()) else { continue };
        let Some(src) = base.get(&base_name).cloned() else { continue };
        let (name, offset, end) = (s.name.clone(), s.offset, s.end);
        let mut new = src.clone();
        new.name = name;
        new.offset = offset;
        new.end = end;
        new.used = false;
        new.planes = src.planes.iter().map(|(fr, how)| (*fr, format!("shared sketch: {}'s {}", src.name, how))).collect();
        out[index].sketch = Some(new);
        if owner.contains_key(&out[index].name) {
            continue;
        }
        let previous = (0..index).rev().find(|&i| {
            ["boss", "cut"].contains(&out[i].kind.as_str()) && out[i].profile.as_deref() == Some(base_name.as_str())
        });
        if let Some(previous) = previous {
            let clone_name = out[index].name.clone();
            out[previous].profile = Some(clone_name);
            moves.push((out[index].name.clone(), out[index].offset, out[previous].name.clone(), out[previous].offset));
        }
    }
    for (sketch_name, sketch_offset, feature_name, feature_offset) in moves {
        let sketch_index = out.iter().position(|f| f.name == sketch_name && f.offset == sketch_offset).unwrap();
        let sketch = out.remove(sketch_index);
        let feature_index = out.iter().position(|f| f.name == feature_name && f.offset == feature_offset).unwrap();
        out.insert(feature_index, sketch);
    }
}

fn is_slot_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("langloch") || lower.contains("slot")
}

/// Hole Wizard slots become a cut of their outline: two lines and two half circles round each
/// slot's centre line, which stays as construction. The width is the hole's diameter. Where the
/// record gives the length, a slot is centred on each placement point, along the sketch entity
/// centred there (the length as drawn), else along the sketch's x axis. Without a length, a hole
/// named as a slot takes the lines standing alone in its sketch as centre lines.
fn slot_holes(out: &mut [Feature]) {
    for i in 0..out.len() {
        if out[i].kind != "hole" || !(out[i].hole.contains_key("slot_length") || is_slot_name(&out[i].name)) {
            continue;
        }
        let Some(w) = out[i].hole.get("diameter").and_then(Value::as_f64).filter(|w| *w > 0.0) else { continue };
        let Some(prof) = out[i].profile.clone() else { continue };
        let Some(k) = out.iter().position(|x| x.kind == "sketch" && x.name == prof) else { continue };
        let length = out[i].hole.get("slot_length").and_then(Value::as_f64);
        // end to end, unless the slots as built (after it) show the length itself between centres
        let after: Vec<f64> = out[i].hole.get("slot_after").and_then(Value::as_array).map_or(vec![], |a| a.iter().filter_map(Value::as_f64).collect());
        let shows = |x: f64| after.iter().any(|v| (v - x).abs() < 1e-6);
        let half = length.map(|l| if !shows(l - w) && shows(l) { l / 2000.0 } else { (l - w) / 2000.0 });
        let sk = out[k].sketch.as_mut().unwrap();
        let made = if sk.circles.is_empty() && sk.ellipses.is_empty() && sk.conics.is_empty() && sk.splines.is_empty() {
            slot_lines(sk, half.zip(length))
        } else {
            vec![]
        };
        if made.is_empty() {
            if length.is_some() {
                out[i].kind = "tbd".into();
                out[i].reason = "slot's place or direction not read".into();
            }
            continue;
        }
        let r = w / 2000.0;
        let mut next = sk.points.keys().copied().max().unwrap_or(0).max(31_000_000) + 1;
        for n in made {
            let (a, b) = sk.lines[n];
            let (pa, pb) = (sk.points[&a], sk.points[&b]);
            let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
            let l = dx.hypot(dy);
            let (nx, ny) = (-dy / l * r, dx / l * r);
            let ids = [next, next + 1, next + 2, next + 3];
            next += 4;
            for (id, q) in ids.iter().zip([(pa.0 + nx, pa.1 + ny), (pb.0 + nx, pb.1 + ny), (pb.0 - nx, pb.1 - ny), (pa.0 - nx, pa.1 - ny)]) {
                sk.points.insert(*id, q);
            }
            sk.construction.insert(n);
            sk.lines.push((ids[0], ids[1]));
            sk.lines.push((ids[2], ids[3]));
            // (the way round each half circle goes is settled by the lines along it at its ends)
            sk.arcs.push((ids[1], ids[2], b));
            sk.arcs.push((ids[3], ids[0], a));
        }
        let f = &mut out[i];
        f.kind = "cut".into();
        f.depth_mm = f.hole.get("depth").and_then(Value::as_f64);
        f.through_all = f.depth_mm.is_none();
        f.hole.clear();
    }
}

/// The indices of the slots' centre lines in the sketch, the rest of its curves made
/// construction; empty (and the sketch unchanged) where they can't be told. `size`: half the
/// length between the end centres (metres) and the recorded length (mm).
fn slot_lines(sk: &mut Sketch, size: Option<(f64, f64)>) -> Vec<usize> {
    let near = |p: (f64, f64), q: (f64, f64)| (p.0 - q.0).hypot(p.1 - q.1) < 1e-9;
    let drawn: Vec<usize> = (0..sk.lines.len()).filter(|n| !sk.construction.contains(n)).collect();
    let Some((half, length)) = size else {
        if !sk.arcs.is_empty() {
            return vec![];
        }
        let mut meets: HashMap<u32, usize> = HashMap::new();
        for &n in &drawn {
            for p in [sk.lines[n].0, sk.lines[n].1] {
                *meets.entry(p).or_default() += 1;
            }
        }
        let made: Vec<usize> = drawn
            .iter()
            .copied()
            .filter(|&n| {
                let (a, b) = sk.lines[n];
                meets[&a] == 1 && meets[&b] == 1 && !near(sk.points[&a], sk.points[&b])
            })
            .collect();
        if !made.is_empty() {
            sk.construction.extend(drawn);
        }
        return made;
    };
    if half <= 1e-9 {
        return vec![];
    }
    let spans: Vec<(u32, u32)> = sk
        .lines
        .iter()
        .copied()
        .chain(sk.arcs.iter().map(|a| (a.0, a.1)))
        .filter(|(a, b)| matches!((sk.points.get(a), sk.points.get(b)), (Some(p), Some(q)) if !near(*p, *q)))
        .collect();
    let ends: HashSet<u32> = spans.iter().flat_map(|s| [s.0, s.1]).chain(sk.arcs.iter().map(|a| a.2)).collect();
    // the points marked as placed by the user; without any, the flagged ones no curve uses
    let mut placed: Vec<u32> = sk.placed_points.iter().copied().filter(|p| sk.points.contains_key(p)).collect();
    if placed.is_empty() {
        placed = sk.points.keys().copied().filter(|p| !ends.contains(p) && sk.point_flags.get(p).is_some_and(|f| *f != 0)).collect();
    }
    let mut centres: Vec<(f64, f64)> = Vec::new();
    for p in placed {
        let q = sk.points[&p];
        if !centres.iter().any(|c| near(*c, q)) {
            centres.push(q);
        }
    }
    let mut next = sk.points.keys().copied().max().unwrap_or(0).max(31_000_000) + 1;
    let mut made = Vec::new();
    for c in centres {
        let at = |s: &(u32, u32)| (sk.points[&s.0], sk.points[&s.1]);
        let along: Vec<_> = spans.iter().map(at).filter(|(p, q)| near(c, ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0))).collect();
        // the length as drawn, before another curve that happens to be centred there
        let d = along
            .iter()
            .find(|(p, q)| ((q.0 - p.0).hypot(q.1 - p.1) - length / 1000.0).abs() <= 1e-7)
            .or(along.first())
            .map_or((1.0, 0.0), |(p, q)| {
                let l = (q.0 - p.0).hypot(q.1 - p.1);
                ((q.0 - p.0) / l, (q.1 - p.1) / l)
            });
        sk.points.insert(next, (c.0 - d.0 * half, c.1 - d.1 * half));
        sk.points.insert(next + 1, (c.0 + d.0 * half, c.1 + d.1 * half));
        sk.lines.push((next, next + 1));
        made.push(sk.lines.len() - 1);
        next += 2;
    }
    if !made.is_empty() {
        sk.construction.extend(drawn);
        let arcs = sk.arcs.len();
        sk.arc_construction.extend(0..arcs);
    }
    made
}

/// The x and y axes and origin of a hole's profile sketch: the plane read from the face after its
/// records, else the one of the feature using it, else the face it is on. Its origin is where the
/// first hole starts and its y axis runs along that hole, into the material.
fn profile_frame(sk: &Sketch) -> Option<(V3, V3, V3)> {
    ["plane reference after it: face", "plane of the feature using it: face", "face it is on"].iter().find_map(|start| {
        sk.planes.iter().find(|(_, how)| how.starts_with(start) && !how.contains("its offset in")).map(|(p, _)| (p.0[0], p.0[1], p.1))
    })
}

/// Places a hole by its profile sketch's frame where its own placement sketch gives no plane: a 3D
/// sketch whose points aren't held on a recorded one, or no placement sketch at all (the one
/// sketch after the hole is then its profile, which has no placed point).
fn place_by_profile(after: &mut [Feature]) {
    let count = after.iter().take_while(|g| g.cls == SKETCH || g.cls == "mo3DProfileFeature_c").count();
    if count == 0 || after[count - 1].kind != "sketch" {
        return;
    }
    let Some(prof) = after[count - 1].sketch.as_ref() else { return };
    let host = &after[0];
    if (count == 1 && (host.placed3d.is_some() || host.cls != SKETCH || !prof.placed_points.is_empty() || prof.lines.is_empty()))
        || (count == 2 && host.placed3d.is_none())
    {
        return;
    }
    let Some((x, y, o)) = profile_frame(prof) else { return };
    let n = [-y[0], -y[1], -y[2]];
    let v = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]];
    let (mut sk, plane, how) = if count == 2 {
        // its points, with the lines and dimensions that place them, on that plane
        let sk3 = host.placed3d.as_ref().unwrap();
        let away = |p: &V3| ((p[0] - o[0]).powi(2) + (p[1] - o[1]).powi(2) + (p[2] - o[2]).powi(2)).sqrt() > 1e-7;
        if sk3.points.iter().filter(|p| p.id != super::spatial::NO_ID && p.kind == 1).all(|p| away(&p.xyz)) {
            return;
        }
        let Some(sk) = super::spatial::hole_placement(&host.name, host.offset, sk3, Some((x, v, o))) else { return };
        let plane = sk.planes[0].0;
        // its points are read, so a dimension that isn't doesn't stop the hole; it is named here
        let mut sk = sk;
        let lost: Vec<String> = sk.problems.iter().filter_map(|pr| pr.strip_prefix("3D sketch: dimension ")?.split(' ').next().map(String::from)).collect();
        if lost.len() == sk.problems.len() {
            sk.problems.clear();
        }
        let named = if lost.is_empty() { String::new() } else { format!(" (its dimension {} not read)", lost.join(", ")) };
        (sk, plane, format!("square to the hole's profile sketch, at its start{named}"))
    } else {
        let mut sk = Sketch::new(&host.name, host.offset);
        for (id, flag) in [(1, 0), (2, 2)] {
            sk.points.insert(id, (0.0, 0.0));
            sk.point_flags.insert(id, flag);
        }
        sk.placed_points.push(2);
        (sk, ([x, v, n], o), "square to the hole's profile sketch, at its origin (its placement sketch isn't read)".to_string())
    };
    sk.planes.clear();
    sk.add_plane(&plane, &how, false);
    sk.end = host.sketch.as_ref().map_or(0, |s| s.end);
    let host = &mut after[0];
    host.kind = "sketch".into();
    host.reason = String::new();
    host.sketch = Some(sk);
    host.points3d = vec![];
}

fn place_holes(mut out: Vec<Feature>) -> Vec<Feature> {
    let holes: Vec<(String, usize)> = out.iter().filter(|x| x.kind == "hole").map(|x| (x.name.clone(), x.offset)).collect();
    for (name, off) in holes {
        let i = out.iter().position(|x| x.name == name && x.offset == off).unwrap();
        let after: Vec<usize> = (i + 1..(i + 3).min(out.len())).collect();
        let end = (i + 3).min(out.len());
        place_by_profile(&mut out[i + 1..end]);
        let ok = after.first().is_some_and(|&a| out[a].kind == "sketch" && !out[a].sketch.as_ref().unwrap().points.is_empty());
        if !ok {
            // holes on a face that isn't a plane (a cylinder's side): the placement sketch's
            // points stay 3D; the solid's own cylinders give each its axis (hole_point_axes)
            if after.first().is_some_and(|&a| out[a].kind == "tbd" && !out[a].points3d.is_empty()) {
                let a = after[0];
                out[i].points3d = out[a].points3d.clone();
                out[a].kind = "absorbed".into();
                out[a].reason = String::new();
                continue;
            }
            out[i].kind = "tbd".into();
            out[i].reason = "hole's placement sketch not found".into();
            continue;
        }
        let second_is_sketch = after.len() > 1 && out[after[1]].kind == "sketch";
        let place = out.remove(after[0]);
        let place_name = place.name.clone();
        out.insert(i, place);
        out[i + 1].profile = Some(place_name);
        if second_is_sketch {
            // (indices unchanged: the placement sketch moved from i + 1 to i)
            out[after[1]].kind = "absorbed".into();
            out[after[1]].reason = String::new();
        }
    }
    let placements: HashSet<String> = out.iter().filter(|f| f.kind == "hole").filter_map(|f| f.profile.clone()).collect();
    slot_holes(&mut out);
    for f in out.iter_mut() {
        if f.kind != "sketch" {
            continue;
        }
        let sk = f.sketch.as_mut().unwrap();
        rotation_planes(sk);
        if placements.contains(&f.name) {
            placement_rotation_first(sk);
        }
    }
    // in a part with sketched bends, its sketches' planes are also tried as far off along their
    // own normal as their origin is off the origin, either way (seen: the plate's plane 17 mm off
    // the right plane, read as 17 mm along z with its axes the other way round; the bends'
    // sketches, on the plate's faces, then lie on no face of it)
    if out.iter().any(|f| f.kind == "sheetfold") {
        for f in out.iter_mut().filter(|f| f.kind == "sketch") {
            let sk = f.sketch.as_mut().unwrap();
            let more: Vec<(Frame, String)> = sk
                .planes
                .iter()
                // (not a tab's outline drawn on the sheet's face here: its planes are where the sheet is)
                .filter(|((_, t), how)| t.iter().any(|c| c.abs() > 1e-12) && how != EDGE_TAB)
                .flat_map(|((r, t), how)| {
                    let m = t.iter().map(|c| c * c).sum::<f64>().sqrt();
                    [1.0, -1.0].map(|s| ((*r, r[2].map(|c| s * m * c)), format!("{how}, as far off along its normal")))
                })
                .collect();
            for (p, how) in more {
                sk.add_plane(&p, &how, false);
            }
        }
        // a base flange's sketch: first the planes a later sketch's face lies in (a bend's
        // sketch on the plate's face says where the plate is)
        let dot = |a: &[f64; 3], b: &[f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let faces: Vec<([f64; 3], f64)> = out
            .iter()
            .filter(|f| f.kind == "sketch")
            .filter_map(|f| f.sketch.as_ref()?.planes.first().filter(|(_, how)| how.contains("face it is on")).map(|((r, t), _)| (r[2], dot(&r[2], t))))
            .collect();
        let bases: Vec<String> = out.iter().filter(|f| f.kind == "sheetbase").filter_map(|f| f.profile.clone()).collect();
        for f in out.iter_mut().filter(|f| f.kind == "sketch" && bases.contains(&f.name)) {
            let sk = f.sketch.as_mut().unwrap();
            let on = |((r, t), _): &(Frame, String)| faces.iter().any(|(n, d)| (dot(n, &r[2]).abs() - 1.0).abs() < 1e-9 && (dot(n, t) - d).abs() < 1e-9);
            if sk.planes.iter().any(on) && !on(&sk.planes[0]) {
                let (first, rest): (Vec<_>, Vec<_>) = sk.planes.drain(..).partition(on);
                sk.planes = first.into_iter().chain(rest).collect();
            }
        }
    }
    // a sketch a second feature uses: SolidWorks records an empty copy, `Sketch3<3>`, for it; the
    // feature uses the sketch itself
    let names: HashSet<String> = out.iter().filter(|f| f.kind == "sketch").map(|f| f.name.clone()).collect();
    let mut aliases: Vec<(String, String)> = Vec::new();
    for f in out.iter_mut() {
        if f.kind != "sketch" || !f.sketch.as_ref().is_some_and(|s| s.points.is_empty()) {
            continue;
        }
        let Some(base) = f.name.strip_suffix('>').and_then(|n| n.rsplit_once('<')).filter(|(_, d)| !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit())).map(|(b, _)| b.to_string()) else { continue };
        if base.is_empty() || !names.contains(&base) {
            continue;
        }
        aliases.push((f.name.clone(), base.clone()));
        f.kind = "absorbed".into();
        f.reason = format!("the same sketch as {base}, for a second feature");
    }
    for g in out.iter_mut() {
        if let Some((_, base)) = aliases.iter().find(|(a, _)| g.profile.as_deref() == Some(a.as_str())) {
            g.profile = Some(base.clone());
        }
    }
    // an extrude or revolve whose sketch wasn't found can't be built
    let sketches: HashSet<String> = out.iter().filter(|f| f.kind == "sketch").map(|f| f.name.clone()).collect();
    // one written before the sketch inside it: the sketch right after it, which nothing else uses
    let used: HashSet<String> = out.iter().filter_map(|f| f.profile.clone()).collect();
    let mut i = 0;
    while i + 1 < out.len() {
        let f = &out[i];
        if ["boss", "cut", "revolve", "revcut"].contains(&f.kind.as_str()) && !f.profile.as_ref().is_some_and(|p| sketches.contains(p))
            && out[i + 1].kind == "sketch" && !used.contains(&out[i + 1].name)
        {
            out.swap(i, i + 1);
            let name = out[i].name.clone();
            out[i + 1].profile = Some(name);
            i += 1;
        }
        i += 1;
    }
    for f in out.iter_mut() {
        if ["boss", "cut", "revolve", "revcut"].contains(&f.kind.as_str()) && !f.profile.as_ref().is_some_and(|p| sketches.contains(p)) {
            f.kind = "tbd".into();
            f.reason = NO_SKETCH.into();
        }
    }
    // one whose sketch has no curves read (an older layout) has nothing to build from
    let empty: HashSet<String> = out
        .iter()
        .filter(|f| f.kind == "sketch" && f.sketch.as_ref().is_some_and(|s| s.lines.is_empty() && s.arcs.is_empty() && s.circles.is_empty() && s.ellipses.is_empty() && s.conics.is_empty() && s.spatial_lines.is_empty() && s.spatial_points.is_empty()))
        .map(|f| f.name.clone())
        .collect();
    for k in 0..out.len() {
        let solid_before = out[..k].iter().any(|x| ["boss", "cut", "revolve", "revcut", "sweep", "loft", "import"].contains(&x.kind.as_str()));
        let f = &mut out[k];
        // (the sketch stays in the tree as read, under its own name)
        if ["boss", "cut"].contains(&f.kind.as_str()) && f.profile.as_ref().is_some_and(|p| empty.contains(p)) {
            if !solid_before {
                // the first solid feature: no model for it to select edges of (see the Python)
                f.kind = "tbd".into();
                f.reason = "its sketch's curves weren't read".into();
            } else {
                // SolidWorks extrudes edges of the model the sketch selects: SolidCraft extrudes a
                // face of the body (its outline projected), the face chosen in the rebuild
                f.from_face = true;
            }
        } else if ["revolve", "revcut", "sweep", "sweepcut"].contains(&f.kind.as_str())
            && (f.profile.as_ref().is_some_and(|p| empty.contains(p)) || f.path.as_ref().is_some_and(|p| empty.contains(p)))
        {
            f.kind = "tbd".into();
            f.reason = "its sketch has no curves of its own (likely model edges it selects)".into();
        } else if ["loft", "loftcut"].contains(&f.kind.as_str()) && f.sections.iter().any(|p| empty.contains(p)) {
            f.kind = "tbd".into();
            f.reason = "its sketch has no curves of its own (likely model edges it selects)".into();
        }
    }
    let used: HashSet<String> = out.iter().flat_map(|f| f.profile.iter().chain(&f.sections).chain(&f.guides).cloned()).collect();
    for f in out.iter_mut() {
        if f.kind == "sketch" && !used.contains(&f.name) && f.sketch.as_ref().unwrap().planes.is_empty() {
            let s = f.sketch.as_mut().unwrap();
            if s.points.is_empty() && s.lines.is_empty() && s.arcs.is_empty() && s.circles.is_empty() && s.ellipses.is_empty() && s.conics.is_empty() {
                // an empty sketch (SolidWorks keeps them): written empty, on the Front plane, so
                // the tree keeps its names and order (see the Python)
                s.add_plane(&(FRONT, [0.0, 0.0, 0.0]), "an empty sketch whose plane isn't read: kept for its place in the tree", false);
            } else {
                f.kind = "absorbed".into();
                f.reason = "sketch plane not read (no feature uses this sketch)".into();
            }
        }
    }
    let shaped: HashSet<String> = out.iter().filter(|f| f.kind != "hole").filter_map(|f| f.profile.clone()).collect();
    for f in out.iter_mut() {
        if f.kind == "sketch" && shaped.contains(&f.name) {
            let sk = f.sketch.as_ref().unwrap();
            if !sk.points.is_empty() && sk.lines.is_empty() && sk.arcs.is_empty() && sk.circles.is_empty() && sk.ellipses.is_empty() && sk.conics.is_empty() && sk.splines.is_empty() {
                f.kind = "tbd".into();
                f.reason = "sketch curves not read".into();
            }
        }
    }
    after_what_it_rounds(out)
}

/// A fillet or chamfer dragged up the tree goes right after the latest feature its edges name.
fn after_what_it_rounds(mut out: Vec<Feature>) -> Vec<Feature> {
    let todo: Vec<(String, usize)> =
        out.iter().filter(|x| (x.kind == "fillet" || x.kind == "chamfer") && !x.edges.is_empty()).map(|x| (x.name.clone(), x.offset)).collect();
    for (name, off) in todo {
        let mut pos: HashMap<u32, usize> = HashMap::new();
        for (i, x) in out.iter().enumerate() {
            if x.kind != "sketch" {
                pos.insert(x.fid, i);
            }
        }
        let here = out.iter().position(|x| x.name == name && x.offset == off).unwrap();
        let f = &out[here];
        let named: HashSet<u32> = f.edges.iter().chain(f.edge_ends.iter()).flat_map(|e| [e.0.fid, e.1.fid]).collect();
        let latest = named.iter().filter(|n| **n != f.fid).filter_map(|n| pos.get(n)).copied().max();
        if let Some(latest) = latest {
            if latest > here {
                let f = out.remove(here);
                out.insert(latest, f); // (latest moved down one when f was taken out)
            }
        }
    }
    out
}

/// Points marking where a face is trimmed (metres): the chart points of its intersection-curve
/// edges and the centres of its circular edges (a hole wall's two ends), as `_face_edge_points`.
#[allow(dead_code)] // kept for the genuine record-based decode; unused while no solid-sourcing
fn face_edge_points(part: &crate::parasolid::Partition, face: i64) -> Vec<[f64; 3]> {
    let mut out = Vec::new();
    let Some(fc) = part.get(face) else { return out };
    let (mut lp, mut hops) = (fc.p("loop"), 0);
    while hops < 256 {
        let Some(l) = part.get(lp).filter(|n| n.name == "LOOP") else { break };
        hops += 1;
        let first = l.p("fin");
        let (mut fin, mut n) = (first, 0);
        while n < 4096 {
            let Some(fi) = part.get(fin) else { break };
            n += 1;
            if let Some(cv) = part.get(fi.p("edge")).and_then(|e| part.get(e.p("curve"))) {
                if cv.get("chart").is_some() {
                    if let Some(ch) = part.get(cv.p("chart")) {
                        out.extend(ch.get("hvec").map_or(vec![], |f| f.list().iter().map(crate::parasolid::F::v3).collect::<Vec<_>>()));
                    }
                } else if cv.name == "CIRCLE" {
                    if let Some(c) = cv.get("pvec").or_else(|| cv.get("centre")) {
                        out.push(crate::parasolid::F::v3(c));
                    }
                }
            }
            fin = fi.p("forward");
            if fin == first {
                break;
            }
        }
        lp = l.p("next");
    }
    out
}

/// The points of a face's vertices (metres), loop by loop, fin by fin (as `_face_points`).
fn face_points(part: &crate::parasolid::Partition, face: i64) -> Vec<[f64; 3]> {
    let mut out = Vec::new();
    let Some(fc) = part.get(face) else { return out };
    let (mut lp, mut hops) = (fc.p("loop"), 0);
    while hops < 256 {
        let Some(l) = part.get(lp).filter(|n| n.name == "LOOP") else { break };
        hops += 1;
        let first = l.p("fin");
        let (mut fin, mut n) = (first, 0);
        while n < 4096 {
            let Some(fi) = part.get(fin) else { break };
            n += 1;
            if let Some(pt) = part.get(fi.p("vertex")).and_then(|vx| part.get(vx.p("point"))) {
                if pt.get("pvec").is_some() {
                    out.push(pt.v("pvec"));
                }
            }
            fin = fi.p("forward");
            if fin == first {
                break;
            }
        }
        lp = l.p("next");
    }
    out
}

/// Read a body move's rotation and translation in metres. A frame can precede
/// the transform with a final coordinate of 1.0. Preserve a sole such candidate
/// because a one-metre translation has the same representation.
fn body_move(b: &[u8], s: usize, e: usize) -> Option<([f64; 9], [f64; 3])> {
    let mut frame = None;
    for i in super::planes::triads(b, s, e) {
        if i + 72 + 8 + 24 > b.len() { break; }
        let t: [f64; 3] = f64s(b, i + 80);
        if !t.iter().all(|x| x.is_finite() && x.abs() < 100.0) { continue; }
        let candidate = (f64s::<9>(b, i), t);
        if t[2] == 1.0 {
            if frame.is_none() { frame = Some(candidate); }
            continue;
        }
        return Some(candidate);
    }
    frame
}

#[cfg(test)]
mod tests {
    #[test]
    fn repeated_single_face_edge_groups_keep_their_local_edge_indices() {
        use super::*;
        fn reference(fid: u32, face: u32, edge: u32) -> Vec<u8> {
            [
                36107u16.to_le_bytes().as_slice(),
                &[0, 0, 0x37, 0x80, 0, 0],
                &fid.to_le_bytes(),
                &[0; 4],
                &face.to_le_bytes(),
                &edge.to_le_bytes(),
            ]
            .concat()
        }
        let mut b = Vec::new();
        for _ in 0..3 {
            b.extend_from_slice(&GROUP_HEAD);
            b.extend_from_slice(&[0; 22]);
            for edge in [3, 1, 2, 4] {
                b.extend(reference(129, 0, edge));
            }
        }
        let groups = single_face_edge_groups(&b, 0, b.len(), &HashSet::from([129]), 210);
        assert_eq!(
            groups,
            vec![(FaceRef { side: false, fid: 129, v: 0 }, vec![3, 1, 2, 4])]
        );
    }

    #[test]
    fn profile_width_selects_matching_local_edges_only() {
        use super::*;
        let mut sk = Sketch::new("Profile", 0);
        sk.points.extend([
            (1, (0.0, 0.0)),
            (2, (0.0, 0.001)),
            (3, (0.15648, 0.001)),
            (4, (0.15648, 0.0)),
        ]);
        sk.lines.extend([(1, 2), (2, 3), (3, 4), (4, 1)]);
        assert_eq!(profile_edge_indices(&sk, &[3, 1, 2, 4]), vec![2, 4]);
    }

    #[test]
    fn hem_selection_requires_one_face_and_two_distinct_end_faces() {
        use super::*;
        let reference = |tag: u16, face: u32| {
            [
                tag.to_le_bytes().as_slice(),
                &[0, 0, 0x37, 0x80, 0, 0],
                &90u32.to_le_bytes(),
                &[0; 4],
                &face.to_le_bytes(),
                &1u32.to_le_bytes(),
            ]
            .concat()
        };
        let b = [
            reference(36107, 1),
            reference(36680, 2),
            reference(36680, 4),
        ]
        .concat();
        assert_eq!(
            hem_edge_refs(&b, 0, b.len(), &HashSet::from([90]), 129),
            Some((
                FaceRef { side: false, fid: 90, v: 1 },
                [
                    FaceRef { side: false, fid: 90, v: 2 },
                    FaceRef { side: false, fid: 90, v: 4 },
                ],
            ))
        );
        let bad = [
            reference(36107, 1),
            reference(36680, 2),
            reference(36107, 4),
        ]
        .concat();
        assert!(hem_edge_refs(&bad, 0, bad.len(), &HashSet::from([90]), 129).is_none());
    }

    #[test]
    fn shown_sheet_length_needs_a_matching_feature_double() {
        use super::*;
        let mut b = vec![0u8; 80];
        b[32..40].copy_from_slice(&0.003048f64.to_le_bytes());
        let mut unit = Some(25.4);
        assert_eq!(
            kw_length_record(Some("0.12"), &b, 0, b.len(), &mut unit),
            Some(3.048)
        );
        assert_eq!(
            kw_length_record(Some("0"), &b, 0, b.len(), &mut unit),
            Some(0.0)
        );
        assert_eq!(
            kw_length_record(Some("0.12"), &[0; 80], 0, 80, &mut unit),
            None
        );
    }

    #[test]
    fn a_sweeps_profile_crosses_its_path() {
        let front: Frame = ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);
        let right: Frame = ([[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]], [0.0; 3]);
        let top: Frame = ([[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], [0.0; 3]);
        // a path up the y axis from the origin, on the front plane
        let mut path = Sketch::new("Path", 0);
        path.points.insert(1, (0.0, 0.0));
        path.points.insert(2, (0.0, 0.05));
        path.lines.push((1, 2));
        path.planes.push((front, String::new()));
        let mut profile = Sketch::new("Profile", 1);
        profile.planes = vec![(right, "first".into()), (top, "second".into())];
        let feature = |name: &str, sk: &Sketch| {
            let mut f = Feature::new("sketch", name, sk.offset, SKETCH);
            f.sketch = Some(sk.clone());
            f
        };
        let mut sweep = Feature::new("sweep", "Sweep1", 2, "moSweep_c");
        (sweep.profile, sweep.path) = (Some("Profile".into()), Some("Path".into()));
        let mut out = vec![feature("Path", &path), feature("Profile", &profile), sweep];
        sweep_profiles_across(&mut out);
        let planes = |out: &[Feature]| out[1].sketch.as_ref().unwrap().planes.iter().map(|p| p.1.clone()).collect::<Vec<_>>();
        assert_eq!(planes(&out), ["second", "first"]);
        // one that crosses the path already stays first
        sweep_profiles_across(&mut out);
        assert_eq!(planes(&out), ["second", "first"]);
    }

    #[test]
    fn extrude_binds_named_earlier_sketch_across_an_intervening_sketch() {
        use super::*;
        let sketch = |name: &str, fid| {
            let mut f = Feature::new("sketch", name, 0, "");
            let mut sk = Sketch::new(name, 0);
            sk.points.insert(1, (0.0, 0.0));
            f.fid = fid;
            f.sketch = Some(sk);
            f
        };
        let mut boss = Feature::new("boss", "Boss", 2, "");
        boss.profile = Some("Intervening".into());
        let mut feats = vec![sketch("Profile", 1), sketch("Intervening", 2), boss];
        own_later_sketches(&mut feats, r#"<Extrusion id="3" Name="Boss" DissectableChildren="1">"#);
        assert_eq!(feats[2].profile.as_deref(), Some("Profile"));
        feats[2].profile = Some("Intervening".into());
        own_later_sketches(&mut feats, r#"<Extrusion id="3" Name="Boss" DissectableChildren="1,2">"#);
        assert_eq!(feats[2].profile.as_deref(), Some("Intervening"));
        own_later_sketches(&mut feats, r#"<Extrusion id="4" Name="Other" DissectableChildren="2"><Extrusion id="3" Name="Boss" DissectableChildren="1">"#);
        assert_eq!(feats[2].profile.as_deref(), Some("Intervening"));
    }

    #[test]
    fn a_chamfer_has_an_angle_or_a_second_distance() {
        use super::*;
        let record = |dim: u8, value: f64| -> Vec<u8> {
            [&[0xff, 0xfe, 0xff, 2, b'D', 0, dim, 0][..], &[0; 8], &[0xff; 4], &[0; 2], &value.to_le_bytes(), &[0; 3], &47u32.to_le_bytes(), &[0; 14]].concat()
        };
        let second = |more: &[(u8, f64)], cls: &str| {
            let mut b = record(b'1', 0.0006);
            let offset = b.len();
            more.iter().for_each(|(d, v)| b.extend(record(*d, *v)));
            chamfer_second(&b, &[Record { offset, number: 9, cls: cls.into(), new_class: false }], 0, b.len())
        };
        let length = "moLengthParameter_c";
        assert_eq!(second(&[], length), (Some(45.0), None, "D3"));
        assert_eq!(second(&[(b'2', 0.5)], length), (Some(28.64789), None, ANGLE_RECORDED));
        assert_eq!(second(&[(b'2', 0.05)], "moAngleParameter_c"), (Some(2.864789), None, ANGLE_RECORDED));
        assert_eq!(second(&[(b'2', 0.01)], length), (None, Some(10.0), "D2"));
        assert_eq!(second(&[(b'3', 0.01)], length), (None, Some(10.0), "D3"));
    }

    #[test]
    fn helical_dimensions_require_named_consistent_parameters() {
        fn text(s: &str) -> Vec<u8> {
            let u: Vec<u16> = s.encode_utf16().collect();
            let mut b = vec![0xff, 0xfe, 0xff, u.len() as u8];
            for c in u { b.extend_from_slice(&c.to_le_bytes()); }
            b
        }
        fn record(height: f64, pitch: f64, turns: f64) -> Vec<u8> {
            let mut b = b"moHelix_c".to_vec();
            b.extend_from_slice(&[1, 0x80]);
            b.extend(text("Spiral"));
            for (name, value) in [("D3", height), ("D4", pitch), ("D5", turns)] {
                b.extend(text(name));
                b.extend([0; 8]);
                b.extend([0xff; 4]);
                b.extend([0; 6]);
                b.extend(value.to_le_bytes());
            }
            b
        }
        let kw = r#"<Feature id="1" Name="Spiral" Type="Helix/Spiral"></Feature>"#;
        let b = record(0.0024, 0.0012, 2.0);
        assert_eq!(helix_dimensions(&b, 0, b.len(), kw), Some(Some((1.2, 2.0))));
        assert_eq!(helix_dimensions(&b, 0, b.len(), ""), None);
        // Values outside the feature interval must not be read from the backing stream.
        let d5 = [0xff, 0xfe, 0xff, 2, b'D', 0, b'5', 0];
        let key_end = b.windows(d5.len()).position(|w| w == d5).unwrap() + d5.len();
        for end in [b.len() - 1, key_end] {
            assert_eq!(helix_dimensions(&b, 0, end, kw), Some(None));
        }
        for b in [record(0.003, 0.0012, 2.0), record(0.0024, 0.0, 2.0),
                  record(0.0024, 0.0012, f64::NAN)] {
            assert_eq!(helix_dimensions(&b, 0, b.len(), kw), Some(None));
        }
        let mut duplicate = b.clone();
        duplicate.extend(text("D4"));
        assert_eq!(helix_dimensions(&duplicate, 0, duplicate.len(), kw), Some(None));
    }
    #[test]
    fn an_extrudes_record_says_whether_it_adds_or_removes() {
        use super::*;
        let read = |name: &str, mark: [u8; 2], cls: &str, kw: &str| {
            let mut b = vec![5, 0x80, 7, 0x80, 0xff, 0xfe, 0xff, name.encode_utf16().count() as u8];
            b.extend(name.encode_utf16().flat_map(|u| u.to_le_bytes()));
            b.extend([0; 4]);
            b.extend(mark);
            b.extend([0, 0xc0]);
            b.extend([0; 24]);
            let r = Record { offset: 0, number: 1, cls: cls.into(), new_class: false };
            let kind = extrude_kind(&b, &r, walled_extrudes(kw).contains(name));
            (recover(&b, vec![(Some(0), r, name.into())], kw).remove(0).1.cls, kind)
        };
        for name in ["Rib plate", "Cut-Extrude1", "Yükseklik1"] {
            assert_eq!(read(name, [0x40, 1], CUT, ""), (BOSS.to_string(), Some("boss")));
            assert_eq!(read(name, [0xca, 1], BOSS, ""), (CUT.to_string(), Some("cut")));
            assert_eq!(read(name, [0xca, 2], "", ""), (CUT.to_string(), Some("cut")));
        }
        let kw = r#"<Extrusion id="9" Name="A1" Type="Cut-Extrude">"#;
        assert_eq!(read("A1", [0x40, 1], CUT, kw).0, BOSS);
        // a thin cut has the mark of a boss
        let kw = |dim: &str| format!(r#"<Extrusion id="9" Name="A1"><Dimension Name="D1">5</Dimension><Dimension Name="{dim}">2</Dimension></Extrusion>"#);
        for cls in [CUT, BOSS] {
            assert_eq!(read("A1", [0x40, 1], cls, &kw("D5")), (cls.to_string(), None));
        }
        assert_eq!(read("A1", [0x40, 1], CUT, &kw("D2")), (BOSS.to_string(), Some("boss")));
        assert_eq!(read("A1", [0xca, 1], BOSS, &kw("D5")), (CUT.to_string(), Some("cut")));
        for mark in [[0, 0], [4, 0], [0x40, 0]] {
            assert_eq!(read("A1", mark, CUT, ""), (CUT.to_string(), None));
            assert_eq!(read("A1", mark, BOSS, ""), (BOSS.to_string(), None));
        }
        assert_eq!(read("Fillet1", [0x40, 1], FILLET, "").0, FILLET);
    }
    #[test]
    fn combine_with_unknown_operation_remains_tbd() {
        use super::*;
        let cls = b"moCombineBodies_c";
        let name = "Combine";
        let mut stream = 100u32.to_le_bytes().to_vec();
        stream.extend([0, 0, 0xff, 0xff]);
        stream.extend(1u16.to_le_bytes());
        stream.extend((cls.len() as u16).to_le_bytes());
        stream.extend(cls);
        stream.extend([0, 0x81, 0xff, 0xfe, 0xff, name.len() as u8]);
        for c in name.encode_utf16() { stream.extend(c.to_le_bytes()); }
        stream.extend([0; 8]);
        stream.extend(37u16.to_le_bytes());
        let sw = SwFile {
            name: "test".into(), container: "v2015", warnings: vec![],
            streams: std::collections::BTreeMap::from([(STREAM.into(), stream)]),
        };
        let feats = read(&sw).expect("a feature");
        assert_eq!(feats.len(), 1);
        assert_eq!(feats[0].kind, "tbd");
        assert_eq!(feats[0].reason, "combine: its operation isn't read");
        assert!(!crate::verify::fully_decoded(&feats));
    }

    #[test]
    fn recorded_bbox_center_is_bounded_and_unambiguous() {
        use super::*;
        let mut b = vec![0u8; 80];
        for start in [2usize, 42] {
            b[start..start + 4].copy_from_slice(&1u32.to_le_bytes());
            for (i, v) in [0.01_f64, -0.02, 0.0].iter().enumerate() {
                b[start + 4 + i * 8..start + 12 + i * 8].copy_from_slice(&v.to_le_bytes());
            }
        }
        let rs: Vec<Record> = [0, 40].into_iter().map(|offset| Record {
            offset, number: offset as i64, cls: "moBBoxCenterData_c".into(), new_class: false
        }).collect();
        assert_eq!(bbox_center_mm(&b, &rs, 0, 80), Some([10.0, -20.0, 0.0]));
        assert!(bbox_center_mm(&b, &rs, 0, 20).is_none());
        b[46..54].copy_from_slice(&0.04_f64.to_le_bytes());
        assert!(bbox_center_mm(&b, &rs, 0, 80).is_none());
        b[2..6].copy_from_slice(&0u32.to_le_bytes());
        assert!(bbox_center_mm(&b, &rs, 0, 40).is_none());
    }
    #[test]
    fn split_face_uses_the_first_named_face() {
        use super::*;
        fn face(fid: u32, v: u32, next: u32) -> Vec<u8> {
            let mut out = vec![0x11, 0x80, 0, 0, 0x22, 0x80, 0, 0];
            for x in [fid, 0, v, next] { out.extend(x.to_le_bytes()); }
            out
        }
        let mut a = Feature::new("boss", "first", 0, "boss"); a.fid = 11;
        let mut c = Feature::new("cut", "second", 0, "cut"); c.fid = 12;
        let fs = vec![a, c];
        let mut recs = vec![
            Record { offset: 0, number: 0, cls: "moSplit_c".into(), new_class: false },
            Record { offset: 4, number: 1, cls: "moSingleFaceRef_w".into(), new_class: false },
        ];
        let mut b = vec![0; 6]; b.extend(face(11, 0, 0)); b.extend(face(12, 4, 0));
        let (present, found) = split_face_ref(&b, &recs, 0, b.len(), &fs);
        let found = found.unwrap();
        assert!(present && !found.side && found.fid == 11 && found.v == 0);
        assert!(split_face_ref(&b, &recs, 0, 15, &fs).1.is_none());
        assert!(split_face_ref(&b, &recs, 0, b.len(), &fs[1..]).1.is_none());
        recs.push(Record { offset: b.len(), number: 2, cls: "moSingleFaceRef_w".into(), new_class: false });
        b.extend([0; 2]); b.extend(face(12, 4, 0));
        assert!(split_face_ref(&b, &recs, 0, b.len(), &fs).1.is_none());
    }
    #[test]
    fn split_whole_profile_requires_one_direct_general_curve_reference() {
        use super::*;
        let record = |offset, cls: &str| Record { offset, number: offset as i64, cls: cls.into(), new_class: false };
        let recs = vec![record(0, "moSplit_c"), record(10, "moGeneralCurveRef_w"),
                        record(20, "moCompProfile_c"), record(30, "moFeatureDimHandle_c")];
        assert!(split_whole_profile(&recs, 0, 40));
        assert!(!split_whole_profile(&recs, 0, 20));
        let mut conflict = recs.clone();
        conflict.push(record(35, "moEdgeRef_c"));
        assert!(!split_whole_profile(&conflict, 0, 40));
        conflict[4] = record(35, "moGeneralCurveRef_w");
        assert!(!split_whole_profile(&conflict, 0, 40));
    }
    #[test]
    fn split_profile_uses_only_a_unique_recorded_sketch() {
        use super::*;
        fn wrapper(id: u32, nested: bool, marker: u32) -> Vec<u8> {
            let mut v = vec![0; 89 + if nested { 2 } else { 0 }];
            let p = if nested { v[..2].copy_from_slice(&[0x82, 0x82]); 2 } else { 0 };
            v[p..p+4].copy_from_slice(&[0x2e, 0x80, 2, 0]);
            v[p+81..p+85].copy_from_slice(&marker.to_le_bytes());
            v[p+85..p+89].copy_from_slice(&id.to_le_bytes());
            v
        }
        let feature = |name: &str, id| {
            let mut f = Feature::new("sketch", name, 0, "sketch");
            let mut sk = Sketch::new(name, 0);
            sk.lines.push((1, 2));
            f.sketch = Some(sk);
            f.fid = id;
            f
        };
        let fs = vec![feature("first", 11), feature("last", 12)];
        let records = vec![
            Record { offset: 0, number: 0, cls: "moSplit_c".into(), new_class: false },
            Record { offset: 4, number: 1, cls: "moCompProfile_c".into(), new_class: false },
        ];
        for nested in [false, true] {
            let mut b = vec![0; 6];
            b.extend(wrapper(11, nested, 18000));
            assert_eq!(split_profile(&b, &records, 0, b.len(), &fs),
                       (true, if nested { None } else { Some("first".into()) }));
            assert_eq!(split_profile(&b, &records, 0, 30, &fs), (true, None));
        }
        // older layout: no marker, the ID after 16 bytes of 0xFF and 16 zeros
        let mut b = vec![0; 6];
        let mut old = wrapper(0, false, 7);
        old[45..61].fill(0xff);
        old[77..81].copy_from_slice(&11u32.to_le_bytes());
        b.extend(old);
        assert_eq!(split_profile(&b, &records, 0, b.len(), &fs), (true, Some("first".into())));
        for (id, marker) in [(99, 18000), (11, 7)] {
            let mut b = vec![0; 6];
            b.extend(wrapper(id, false, marker));
            assert_eq!(split_profile(&b, &records, 0, b.len(), &fs), (true, None));
        }
        let mut b = vec![0; 6];
        b.extend(wrapper(11, false, 18000));
        let mut conflicting = records.clone();
        conflicting.push(Record { offset: b.len(), number: 2, cls: "moCompProfile_c".into(), new_class: false });
        b.extend([0; 2]);
        b.extend(wrapper(12, false, 18000));
        assert_eq!(split_profile(&b, &conflicting, 0, b.len(), &fs), (true, None));
    }
    #[test]
    fn a_plain_sketch_is_taken_by_name_only_right_after_a_hole() {
        use super::*;

        let record = |name: &str| {
            let mut b = vec![0x20, 0x80, 0x01, 0x80, 0xff, 0xfe, 0xff, name.len() as u8];
            for c in name.encode_utf16() { b.extend(c.to_le_bytes()); }
            b.extend([0; 16]);
            b
        };
        let parts = [record("Sketch8"), record("Hole1"), record("Sketch8"), record("Sketch9")];
        let b = parts.concat();
        let at: Vec<usize> = (0..4).map(|n| parts[..n].iter().map(Vec::len).sum()).collect();
        let hole = r#"<HoleWizard id="3" Name="Hole1" DissectableChildren="2"/><Sketch id="2" Name="Sketch9" Dissectable="true"/>"#;
        let names = |kw: &str| recover(&b, vec![], kw).into_iter().map(|(_, r, nm)| (r.offset, r.cls, nm)).collect::<Vec<_>>();
        let plain = r#"<Sketch id="1" Name="Sketch8" Type="Sketch"/>"#;
        assert_eq!(names(&format!("{hole}{plain}")), vec![
            (at[1], HOLE.to_string(), "Hole1".to_string()),
            (at[2], SKETCH.to_string(), "Sketch8".to_string()),
            (at[3], SKETCH.to_string(), "Sketch9".to_string()),
        ]);
        assert!(names(plain).is_empty());
    }

    #[test]
    fn untyped_extrusions_require_a_known_class_or_direction() {
        use super::*;

        let mut b = vec![0x20, 0x80, 0x01, 0x80, 0x20, 0x80, 0x02, 0x80, 0xff, 0xfe, 0xff, 5];
        for c in "Plain".encode_utf16() { b.extend(c.to_le_bytes()); }
        let unknown = r#"<Extrusion Name="Plain"/>"#;
        assert!(recover(&b, vec![], unknown).is_empty());

        for (kw, expected) in [
            (r#"<Extrusion Name="Plain" Type="Boss-Extrude"/>"#, BOSS),
            (r#"<Extrusion Name="Plain" Type="Cut-Extrude"/>"#, CUT),
            (r#"<Cut Name="Plain"/>"#, CUT),
        ] {
            let records = recover(&b, vec![], kw);
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].1.cls, expected);
        }

        let known = (Some(0), Record { offset: 0, number: 1, cls: CUT.into(), new_class: false }, "Known".into());
        let records = recover(&b, vec![known], r#"<Feature id="1" Name="Known" Type="Control"/><Extrusion Name="Plain"/>"#);
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].1.cls, CUT);
    }
    #[test]
    fn untyped_extrusion_identity_can_be_referenced_without_guessing_direction() {
        use super::*;

        let mut head = vec![0x20, 0x80, 0x01, 0x80, 0x20, 0x80, 0x02, 0x80, 0xff, 0xfe, 0xff, 5];
        for c in "Plain".encode_utf16() { head.extend(c.to_le_bytes()); }
        let mut data = head.clone();
        data.extend([0; 4]);
        data.extend([0; 4]);
        data.extend(37u32.to_le_bytes());
        let kw = r#"<Extrusion Name="Plain"/>"#;
        let records = recover(&data, vec![], kw);
        assert_eq!(records.len(), 1);
        assert!(records[0].1.cls.is_empty());
        let id = fid(&data, &records[0].1);
        assert_eq!(id, 37);
        let mut refs = vec![4, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0];
        for v in [2u32, 3, 0, 1] {
            for w in [0x8001u16, 0, 0x8002, 0] { refs.extend(w.to_le_bytes()); }
            for w in [id, 0, v, 0] { refs.extend(w.to_le_bytes()); }
        }
        assert!(edge_refs(&refs, &[], None, refs.len(), &HashSet::new(), 999, 0, true, false).is_empty());
        assert_eq!(edge_refs(&refs, &[], None, refs.len(), &HashSet::from([id]), 999, 0, true, false).len(), 1);

        let mut bad_prefix = data.clone();
        bad_prefix[head.len()] = 1;
        let mut zero_id = data.clone();
        zero_id[head.len() + 8..].copy_from_slice(&0u32.to_le_bytes());
        let mut wide_id = data.clone();
        wide_id[head.len() + 8..].copy_from_slice(&0x10000u32.to_le_bytes());
        for bad in [&data[..head.len() + 8], &bad_prefix, &zero_id, &wide_id] {
            assert!(recover(bad, vec![], kw).is_empty());
        }
        assert!(recover(&data, vec![], r#"<Feature id="1" Name="Plain" Type="Other"/>"#).is_empty());
    }

    #[test]
    fn explicit_edge_groups_remain_an_alternative_to_an_ungrouped_run() {
        use super::*;
        let reference = |id: u32, v: u32| {
            let mut b = Vec::new();
            for w in [0x8001u16, 0, 0x8002, 0] { b.extend(w.to_le_bytes()); }
            for w in [id, 0, v, 0] { b.extend(w.to_le_bytes()); }
            b
        };
        let mut b = Vec::new();
        for id in 1..=4 { b.extend(reference(id, id)); }
        b.extend(GROUP_HEAD);
        b.extend([0; 24]);
        for id in 5..=8 { b.extend(reference(id, id)); }
        let ids: HashSet<u32> = (1..=8).collect();
        let recs = [Record { offset: 0, number: 1, cls: "Fillet_c".into(), new_class: false }];
        let original = edge_refs(&b, &recs, Some(0), b.len(), &ids, 999, 0, true, false);
        let grouped = edge_refs(&b, &recs, Some(0), b.len(), &ids, 999, 0, true, true);
        assert_eq!(original.len(), 2);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].map(|r| r.fid), [5, 6, 7, 8]);
        assert!(edge_refs(&b[..b.len()-24], &[], None, b.len()-24, &ids, 999, 0, true, true).iter().all(|g| g[0].fid != 5));
    }

    #[test]
    fn class_ownership_requires_unique_independent_introductions() {
        use super::*;
        fn named(offset: usize, cls: &str, new_class: bool, name: &str) -> Named {
            (Some(offset), Record { offset, number: offset as i64 + 1, cls: cls.into(), new_class }, name.into())
        }
        let records = vec![named(1, "AlphaClass", true, "First"), named(2, "BetaClass", true, "Second"),
            named(3, "BetaClass", false, "Third"), named(4, "UnknownClass", false, "Fourth")];
        let mut types = HashMap::from([("First", ("Feature", Some("Alpha"))), ("Second", ("Feature", Some("Beta"))),
            ("Third", ("Feature", Some("Alpha"))), ("Fourth", ("Feature", Some("Alpha")))]);
        let recovered = recover_class_owners(records.clone(), &types);
        assert_eq!(recovered.iter().map(|x| x.1.cls.as_str()).collect::<Vec<_>>(),
            ["AlphaClass", "BetaClass", "AlphaClass", "UnknownClass"]);
        assert_eq!(recovered[2].1.offset, records[2].1.offset);
        assert_eq!(recovered[2].1.number, records[2].1.number);
        let kw = r#"<Feature id="1" Name="First" Type="Alpha"/><Feature id="2" Name="Second" Type="Beta"/>
            <Feature id="3" Name="Third" Type="Alpha"/><Feature id="4" Name="Fourth" Type="Alpha"/>"#;
        assert_eq!(recover(&[], records.clone(), kw), recovered);

        // a tag resolved to a face's id record, never a feature, takes the type's class
        let mut id_record = records.clone();
        id_record[3].1.cls = "moCirPatternSurfIdRep2_c".into();
        assert_eq!(recover_class_owners(id_record, &types)[3].1.cls, "AlphaClass");
        let mut extrude = records.clone();
        extrude[3].1.cls = "moICE_c".into();
        assert_eq!(recover_class_owners(extrude, &types)[3].1.cls, "AlphaClass");

        let mut ambiguous = records.clone();
        ambiguous[2].1.new_class = true;
        ambiguous[2].1.cls = "OtherAlphaClass".into();
        assert_eq!(recover_class_owners(ambiguous.clone(), &types), ambiguous);
        types.insert("Third", ("Feature", Some("Gamma")));
        types.insert("Fourth", ("Extrusion", Some("Alpha")));
        assert_eq!(recover_class_owners(ambiguous.clone(), &types), ambiguous);
        types.insert("Fourth", ("Feature", Some("Alpha")));
        types.insert("Second", ("Feature", Some("Alpha")));
        assert_eq!(recover_class_owners(ambiguous.clone(), &types), ambiguous);
        types.insert("Second", ("Feature", Some("Beta")));
        let mut synthetic = records;
        synthetic[3].0 = None;
        assert_eq!(recover_class_owners(synthetic.clone(), &types), synthetic);
    }

    #[test]
    fn body_move_skips_frames_and_nonfinite_candidates() {
        use super::*;
        fn zone(t: [f64; 3]) -> Vec<u8> {
            let mut bytes = Vec::new();
            for x in [1.0f64, 0., 0., 0., 1., 0., 0., 0., 1.] { bytes.extend(x.to_le_bytes()); }
            bytes.extend([0; 8]);
            for x in t { bytes.extend(x.to_le_bytes()); }
            bytes
        }
        let mut bytes = zone([0., 0., 1.]);
        bytes.extend([0xff; 16]);
        bytes.extend(zone([f64::NAN, 0., 0.]));
        bytes.extend([0xff; 16]);
        bytes.extend(zone([0.05, 0., 0.]));
        assert_eq!(body_move(&bytes, 0, bytes.len()).unwrap().1, [0.05, 0., 0.]);
        let single = zone([0.1, 0.2, 1.]);
        assert_eq!(body_move(&single, 0, single.len()).unwrap().1, [0.1, 0.2, 1.]);
        let near = zone([0., 0., 1. + 1e-10]);
        assert_eq!(body_move(&near, 0, near.len()).unwrap().1, [0., 0., 1. + 1e-10]);
        let invalid = zone([f64::NAN, 0., 0.]);
        assert!(body_move(&invalid, 0, invalid.len()).is_none());
    }
    #[test]
    fn rotated_translation_has_inverse_frame_candidates() {
        use super::*;
        let frame = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];
        let translation = [0.0, 0.0, -0.42545];
        let origin = inverse_rotation_origin(&frame, translation);
        assert_eq!(origin, [0.0, 0.42545, 0.0]);
        let mut sk = Sketch::new("Sketch", 0);
        sk.add_plane(&(frame, translation), "rotation in the plane reference", false);
        sk.add_plane(&(FRONT, [0.0; 3]), "face reference", false);
        rotation_planes(&mut sk);
        assert_eq!(sk.planes.len(), 5);
        assert_eq!(sk.planes[0].0, (frame, translation));
        assert!(sk.planes.iter().any(|(p, _)| *p == (frame, origin)));
        assert!(sk.planes.iter().any(|(p, _)| *p == (transpose(&frame), origin)));
    }

    /// A fillet can list its own faces, each with the faces around it, before the selected edges.
    #[test]
    fn the_borders_of_a_fillets_faces_are_not_its_selected_edges() {
        use super::*;
        const FILLET: u32 = 90;
        const POCKET: u32 = 20;
        fn reference(tag: u16, fid: u32, v: u32, nxt: u32) -> Vec<u8> {
            let mut b = Vec::new();
            for x in [tag, 0, 0x8011, 1] { b.extend(x.to_le_bytes()); }
            for x in [fid, 7, v, nxt, 0] { b.extend(x.to_le_bytes()); }
            b
        }
        fn listed(refs: &[Vec<u8>], kind: u8, stamp: u32) -> Vec<u8> {
            let mut b = vec![if refs.len() == 5 { 6 } else { 4 }, 0, 0, 0, 0, kind, 0, 0];
            b.extend(stamp.to_le_bytes());
            b.extend([0x7d; 16]);
            b.extend([0; 2]);
            b.extend(refs.concat());
            b.extend([0; 24]); // (lists stand further apart than references in one)
            b
        }
        let side = |v| reference(0x80af, POCKET, v, 99);
        let end = |fid| reference(0x80d5, fid, 1, 0);
        let face = |n, a, b, kind| listed(&[reference(0x8098, FILLET, n, 0), end(10), side(a), end(30), side(b)], kind, 0);
        let edge = |a, b, stamp| listed(&[side(a), side(b), end(10), end(30)], 2, stamp);
        let ids: HashSet<u32> = HashSet::from([10, POCKET, 30, FILLET]);
        let read = |b: &[u8], explicit| edge_refs(b, &[], None, b.len(), &ids, FILLET, 0, true, explicit);
        let corners = [(3u32, 4u32), (4, 5), (5, 3)];
        let f = |side, fid, v| FaceRef { side, fid, v };
        let want: Vec<[FaceRef; 4]> = corners.iter()
            .map(|&(a, b)| [f(true, POCKET, a), f(true, POCKET, b), f(false, 10, 1), f(false, 30, 1)]).collect();
        let faces: Vec<u8> = corners.iter().zip(1u32..).flat_map(|(&(a, b), n)| face(n, a, b, 2)).collect();
        let edges: Vec<u8> = corners.iter().flat_map(|&(a, b)| edge(a, b, 100 + a)).collect();
        let again: Vec<u8> = corners.iter().zip(1u32..).flat_map(|(&(a, b), n)| [face(n, a, b, 3), edge(a, b, 0)].concat()).collect();
        let data = [&faces[..], &edges, &again, &edge(8, 9, 0)].concat();
        assert_eq!(read(&data, false), want);
        assert_eq!(read(&data, true), want); // so no other selection is offered
        assert_eq!(read(&[&faces[..], &edges, &edge(3, 4, 7), &edge(8, 9, 8)].concat(), false), want);
        assert_eq!(read(&edges, false), want); // listed without faces: as before
        // fewer edges than faces: not the whole selection, so the reading before stays
        let numbered: Vec<u8> = (1..4).flat_map(|n| reference(0x8098, FILLET, n, 0)).collect();
        let short = [&numbered[..], &faces, &edge(3, 4, 7), &edge(3, 4, 7)].concat();
        assert_eq!(read(&short, false).len(), 3);
        let chamfer = |b: &[u8]| edge_refs_tagged(b, &[], None, b.len(), &ids, FILLET, 0, true, false, false, false).0;
        assert_ne!(chamfer(&data), want); // a chamfer's references are read as before
        assert_eq!(chamfer(&edges), want);
        // a full round lists one side, the other and the face between, each with the faces around it
        let faces = |refs: &[Vec<u8>]| {
            let mut b = listed(refs, 3, 0);
            b[0] = refs.len() as u8 + 1;
            b
        };
        let round = |lists: &[Vec<u8>]| edge_refs_tagged(&lists.concat(), &[], None, lists.concat().len(), &ids, FILLET, 0, true, false, true, true).0;
        let one = faces(&[side(3), side(4), end(10), side(6), side(5)]);
        let other = faces(&[side(5), side(4), side(3), side(6), end(10)]);
        let top = faces(&[end(10), side(3), side(4), side(5), side(6)]);
        let (s, t) = (|v| f(true, POCKET, v), f(false, 10, 1));
        assert_eq!(round(&[one.clone(), other.clone(), top.clone()]), vec![[t, s(3), s(6), s(4)], [t, s(5), s(4), s(6)]]);
        let apart = faces(&[end(10), side(3), side(4), side(7), side(6)]);
        for no in [vec![one.clone(), other.clone()], vec![one.clone(), other.clone(), apart], vec![one.clone(), one.clone(), top.clone()], vec![one, other.clone(), top, other]] {
            assert!(round(&no).is_empty());
        }
    }

    /// The end of one region of an extrude has the region's number after it; no side has.
    #[test]
    fn a_region_number_after_a_face_makes_it_an_end() {
        use super::*;
        let refs: Vec<RawRef> = [(10, 5, 1, 100000), (20, 5, 1, 77), (30, 5, 0, 100001), (40, 5, 2, 100000), (50, 5, 1, 0)]
            .iter().map(|r: &(u16, u32, u32, u32)| (r.0, r.1, r.2, r.3, 0)).collect();
        assert_eq!(region_end_tags(refs.iter(), None), HashSet::from([10, 30]));
        let tags: Tags = [(50, "moEndFace3IntSurfIdRep_c".to_string()), (20, "moFromSktEnt3IntSurfIdRep_c".to_string())].into_iter().collect();
        assert_eq!(region_end_tags(refs.iter(), Some(&tags)), HashSet::from([10, 30, 50]));
    }

    #[test]
    fn a_class_tag_is_one_kind_of_face_throughout_the_file() {
        use super::*;
        let refs = |v: &[(u16, u32, u32, u32)]| -> Vec<RawRef> { v.iter().map(|r| (r.0, r.1, r.2, r.3, 0)).collect() };
        // tag 10 an end face (0 or 1), tag 20 sketch entities, tag 30 the faces of fillet 7
        let first = refs(&[(10, 1, 1, 0), (20, 1, 5, 40), (20, 1, 1, 0), (20, 1, 6, 40)]);
        let second = refs(&[(10, 1, 0, 0), (30, 7, 1, 0), (20, 1, 1, 0), (20, 1, 1, 0)]);
        let end: HashSet<u16> = [10].into_iter().collect();
        assert_eq!(resolve_end_faces(&[&first, &second], &HashSet::from([7]), &HashSet::new(), &HashSet::new()), vec![end.clone(), end]);
        // two end-face tags are both kept, an entity without a higher number is not
        let two = refs(&[(10, 1, 0, 0), (11, 2, 1, 1), (20, 1, 1, 77), (20, 1, 1, 90)]);
        assert_eq!(resolve_end_faces(&[&two], &HashSet::new(), &HashSet::new(), &HashSet::new()), vec![[10, 11].into_iter().collect()]);
        let none = refs(&[(20, 1, 3, 77); 4]);
        assert_eq!(resolve_end_faces(&[&none, &[]], &HashSet::new(), &HashSet::new(), &HashSet::new()), vec![HashSet::new(), HashSet::new()]);
        // face 0 of extrude 3 makes tag 10 an end class, despite its trailing words and the higher
        // number it has on feature 9, which isn't read; on a feature that is read it stays a side
        let mixed = refs(&[(10, 3, 0, 500), (10, 3, 1, 600), (10, 9, 8, 0), (20, 3, 4, 700)]);
        let (ex, none) = (HashSet::from([3]), HashSet::new());
        assert_eq!(resolve_end_faces(&[&mixed], &none, &ex, &HashSet::from([9])), vec![HashSet::from([10])]);
        assert_eq!(resolve_end_faces(&[&mixed], &none, &ex, &none), vec![HashSet::new()]);
        assert_eq!(resolve_end_faces(&[&mixed], &HashSet::from([9]), &ex, &HashSet::from([9])), vec![HashSet::new()]);
        // tag 10 also names a face of fillet 9, but face 1 of extrude 3 is already tag 20's side
        let twin = refs(&[(10, 3, 1, 500), (20, 3, 1, 600), (20, 3, 4, 700), (10, 9, 5, 0)]);
        assert_eq!(resolve_end_faces(&[&twin], &HashSet::from([9]), &ex, &none), vec![HashSet::from([10])]);
        assert_eq!(resolve_end_faces(&[&[&twin[..1], &twin[2..]].concat()], &HashSet::from([9]), &ex, &none), vec![HashSet::new()]);
    }

    #[test]
    fn a_placement_sketchs_recorded_transform_is_read_into_its_own_axes() {
        use super::*;
        // turned about two axes, so rows and columns differ in every reading
        let (axes, t) = ([[0., 1., 0.], [0., 0., 1.], [1., 0., 0.]], [0.01, 0.02, 0.03]);
        let mut sk = Sketch::new("placement", 0);
        sk.add_plane(&(axes, t), "rotation in its plane reference", false);
        rotation_planes(&mut sk);
        let (n, mut confirmed) = (sk.planes.len(), sk.clone());
        placement_rotation_first(&mut sk);
        assert_eq!((sk.planes[0].0, sk.planes.len()), ((transpose(&axes), [-0.02, -0.03, -0.01]), n));
        // each point's own coordinates come back through the recorded transform
        let (([x, y, _], o), (u, v)) = (sk.planes[0].0, (0.004, 0.005));
        let w: V3 = std::array::from_fn(|i| o[i] + u * x[i] + v * y[i]);
        let back: V3 = std::array::from_fn(|i| (0..3).map(|j| w[j] * axes[j][i]).sum::<f64>() + t[i]);
        assert!(back.iter().zip([u, v, 0.]).all(|(a, b)| (a - b).abs() < 1e-12));
        // a frame a named plane settled, and one without a translation, stay first
        confirmed.planes[1].1 = confirmed.planes[0].1.clone();
        placement_rotation_first(&mut confirmed);
        assert_eq!(confirmed.planes[0].0, (axes, t));
        let mut plain = Sketch::new("placement", 0);
        plain.add_plane(&(axes, [0.; 3]), "rotation in its plane reference", false);
        rotation_planes(&mut plain);
        placement_rotation_first(&mut plain);
        assert_eq!(plain.planes[0].0, (axes, [0.; 3]));
    }

    #[test]
    fn a_3d_placement_sketch_with_no_points_read_places_nothing() {
        assert!(super::placement_from_3d("placement", 0, &[]).is_none());
    }

    #[test]
    fn a_hole_numbered_as_a_cosmetic_thread_is_a_hole() {
        use super::*;
        let rec = |offset, cls: &str, new_class| Record { offset, number: 1, cls: cls.into(), new_class };
        let named = |new_class, next: &str| {
            vec![(Some(0), rec(0, "moCosmeticThread_c", new_class), "Drill".to_string()), (Some(1), rec(4, next, false), "Place".to_string())]
        };
        let kw = r#"<HoleWizard id="7" Name="Drill">"#;
        let cls = |n, kw: &str| holes_numbered_as_threads(n, kw)[0].1.cls.clone();
        assert_eq!(cls(named(false, SKETCH), kw), HOLE);
        assert_eq!(cls(named(false, "mo3DProfileFeature_c"), kw), HOLE);
        assert_eq!(cls(named(true, SKETCH), kw), "moCosmeticThread_c");
        assert_eq!(cls(named(false, "Fillet_c"), kw), "moCosmeticThread_c");
        assert_eq!(cls(named(false, SKETCH), ""), "moCosmeticThread_c");
    }

    #[test]
    fn end_face_tags_require_consistent_unknown_records() {
        use super::*;
        let tags: Tags = [(10, "moEndFaceSurfIdRep_c".to_string()), (20, "moFromSktEntSurfIdRep_c".to_string())].into_iter().collect();
        let refs: Vec<RawRef> = [(10, 1, 1, 0), (30, 2, 1, 0), (30, 3, 1, 0), (20, 4, 1, 0),
            (40, 5, 1, 0), (40, 6, 2, 0), (50, 7, 1, 5)].into_iter().map(|(a,b,c,d)| (a,b,c,d,0)).collect();
        assert_eq!(end_face_tags(&refs, &tags), [10, 30].into_iter().collect());
        assert!(end_face_tags(&[(30, 2, 1, 0, 0)], &tags).is_empty());
    }
    #[test]
    fn planar_draft_selection_requires_one_end_and_distinct_sides() {
        use super::*;
        fn header() -> Vec<u8> {
            let mut b = vec![1, 0x80, 0, 0, 2, 0, 0, 0, 0x40, 0, 0];
            b.extend(42u32.to_le_bytes());
            b.extend(42u32.to_le_bytes());
            b
        }
        fn face(fid: u32, value: u32, tail: u32) -> Vec<u8> {
            let mut b = vec![1, 0x80, 0, 0, 2, 0x80, 0, 0];
            for x in [fid, 0, value, tail] { b.extend(x.to_le_bytes()); }
            b
        }
        let mut source = Feature::new("boss", "B", 0, BOSS);
        source.fid = 8;
        let mut b = vec![0];
        for (v, tail) in [(3, u32::MAX), (0, 0), (4, u32::MAX)] {
            b.extend(header()); b.extend(face(8, v, tail));
        }
        assert_eq!(planar_draft_selection(&b, 1, b.len(), &[source.clone()]), Some((8, 2, 8)));
        let mut neutral = Feature::new("cut", "C", 0, CUT);
        neutral.fid = 9;
        let mut mixed = vec![0];
        mixed.extend(header()); mixed.extend(face(9, 0, 0));
        mixed.extend(header()); mixed.extend(face(8, 3, u32::MAX));
        assert_eq!(planar_draft_selection(&mixed, 1, mixed.len(), &[source.clone(), neutral]), Some((8, 1, 9)));
        b.extend(header()); b.extend(face(8, 4, u32::MAX));
        assert_eq!(planar_draft_selection(&b, 1, b.len(), &[source]), None);
    }

    #[test]
    fn draft_surface_reference_reads_component_neutral_and_latest_source_faces() {
        use super::*;
        fn face(fid: u32, value: u32, tail: u32) -> Vec<u8> {
            let mut b = vec![0x89, 0x80, 0, 0, 0x36, 0x80, 0x39, 0];
            for x in [fid, 0, value, tail] { b.extend(x.to_le_bytes()); }
            b
        }
        let mut b = vec![0; 12];
        b.extend([0x2f, 0x80, 0x2d, 0x80, 2, 0, 0, 0, 0x40, 0, 0]);
        b.extend(110u32.to_le_bytes());
        b.extend(110u32.to_le_bytes());
        let surface_at = b.len();
        b.extend([0, 0]);
        b.extend(face(79, 14, u32::MAX));
        b.extend(face(305, 34, u32::MAX));
        let recs = vec![
            Record { offset: 10, number: 1, cls: "moPlaneRef_w".into(), new_class: false },
            Record { offset: surface_at, number: 2, cls: "moDraftSurfIdRep_c".into(), new_class: false },
        ];
        let tags: Tags = [(0x802d, "moCompFace_c".into())].into_iter().collect();
        let mut old = Feature::new("boss", "Older", 1, BOSS); old.fid = 79;
        let mut neutral = Feature::new("boss", "Neutral", 2, BOSS); neutral.fid = 110;
        let mut source = Feature::new("cut", "Source", 3, CUT); source.fid = 305;
        assert_eq!(draft_surface_selection(&b, 10, b.len(), &recs, &tags, &[old, neutral, source]), Some((305, 1, 110)));
        let unmapped = Tags::new();
        assert_eq!(draft_surface_selection(&b, 10, b.len(), &recs, &unmapped, &[]), None);
    }

    #[test]
    fn recorded_draft_reads_plane_direction_and_points() {
        use super::*;
        fn wrapper(fid: u32, value: u32, tail: u32) -> Vec<u8> {
            let mut b = vec![1, 0x80, 0, 0, 2, 0, 0, 0, 0x40, 0, 0];
            for x in [42u32, 42] { b.extend(x.to_le_bytes()); }
            b.extend([1, 0x80, 0, 0, 2, 0x80, 0, 0]);
            for x in [fid, 0, value, tail] { b.extend(x.to_le_bytes()); }
            b
        }
        fn record(reverse: u8, form: u8, count: u8, points: &[[f64; 3]]) -> Vec<u8> {
            spaced(reverse, form, count, points, 20)
        }
        fn spaced(reverse: u8, form: u8, count: u8, points: &[[f64; 3]], zeros: usize) -> Vec<u8> {
            let mut b = vec![9];
            b.extend(wrapper(8, 1, 0));
            for v in [-1.0f64, 1.0, 1.0, -1.0, 0.0, 0.0, 0.002, 0.0, 0.0, 1.0] { b.extend(v.to_le_bytes()); }
            b.extend([0u8; 58]);
            b.extend([reverse, 0, 0, 0, 0, form, 0, 0, 0, 0, 0, 1, 0, 0, 0, count, 0]);
            for v in [3, 4] { b.extend(wrapper(7, v, u32::MAX)); }
            b.extend(vec![0u8; zeros]);
            b.extend(2u32.to_le_bytes());
            for v in points.iter().flatten() { b.extend(v.to_le_bytes()); }
            b
        }
        let pts = [[0.01, 0.0, 0.005], [0.0, 0.01, 0.005]];
        let read = |b: Vec<u8>| recorded_draft(&b, 1, b.len());
        let d = read(record(0, 3, 2, &pts)).unwrap();
        assert_eq!(read(spaced(0, 3, 2, &pts, 12)).as_ref(), Some(&d)); // the older form
        // a face named 120 bytes into its wrapper, as from a cylinder
        let mut far = record(0, 3, 2, &pts);
        let first = wrapper(7, 3, u32::MAX);
        let at = far.windows(first.len()).position(|w| w == first).unwrap() + 19;
        far.splice(at..at, [0u8; 101]);
        assert_eq!(read(far).as_ref(), Some(&d));
        assert_eq!((d.points, d.origin, d.pull, d.sources),
                   (vec![[10.0, 0.0, 5.0], [0.0, 10.0, 5.0]], [0.0, 0.0, 2.0], [0.0, 0.0, 1.0], vec![7, 7]));
        // A neutral plane stored before its one drafted-face wrapper (Front Body's layout).
        let mut standalone = vec![9];
        for v in [-1.0f64, 1.0, 1.0, -1.0, 0.0, 0.0, 0.002, 0.0, 0.0, 1.0] { standalone.extend(v.to_le_bytes()); }
        standalone.extend([0u8; 58]);
        standalone.extend([0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0]);
        standalone.extend(wrapper(8, 1, 0));
        standalone.extend([0u8; 20]);
        standalone.extend(1u32.to_le_bytes());
        for v in [0.01f64, 0.0, 0.005] { standalone.extend(v.to_le_bytes()); }
        let single = read(standalone).unwrap();
        assert_eq!((single.points, single.origin, single.pull, single.sources),
                   (vec![[10.0, 0.0, 5.0]], [0.0, 0.0, 2.0], [0.0, 0.0, 1.0], vec![8]));
        assert_eq!(read(record(1, 3, 2, &pts)).unwrap().pull, [0.0, 0.0, -1.0]);
        assert_eq!(read(record(2, 3, 2, &pts)), None);              // unknown direction word
        assert_eq!(read(record(0, 1, 2, &pts)), None);              // another form of draft
        assert_eq!(read(record(0, 3, 3, &pts)), None);              // count disagrees with the wrappers
        assert_eq!(read(record(0, 3, 2, &[pts[0], pts[0]])), None); // the same face twice
        assert_eq!(read(record(0, 3, 2, &pts[..1])), None);         // a point missing
    }

    #[test]
    fn move_mode_requires_a_line_direction_before_faces() {
        let tags = Tags::from([(0x8123, "moDirectionSpec_c".into()), (0x8124, "moLineRef_w".into())]);
        let named = b"moDirectionSpec_c\0moLineRef_w";
        assert_eq!(move_mode(named, 0, named.len(), &tags), Some(MoveMode::Translate(named.len())));
        let tagged = [0x23, 0x81, 0, 0, 0x24, 0x81];
        assert_eq!(move_mode(&tagged, 0, tagged.len(), &tags), Some(MoveMode::Translate(tagged.len())));
        let unsupported = b"moDirectionSpec_c\0moEdgeRef_w";
        assert_eq!(move_mode(unsupported, 0, unsupported.len(), &tags), None);
        assert_eq!(move_mode(b"offset", 0, 6, &tags), Some(MoveMode::Offset));
        let mut after_face = vec![1, 0x80, 0, 0, 2, 0, 0, 0, 0x40, 0, 0];
        after_face.extend(42u32.to_le_bytes()); after_face.extend(42u32.to_le_bytes());
        after_face.extend(named);
        assert_eq!(move_mode(&after_face, 0, after_face.len(), &tags), Some(MoveMode::Offset));
    }

    #[test]
    fn move_face_selection_uses_first_reference_per_wrapper() {
        fn header() -> Vec<u8> {
            let mut b = vec![1, 0x80, 0, 0, 2, 0, 0, 0, 0x40, 0, 0];
            b.extend(42u32.to_le_bytes()); b.extend(42u32.to_le_bytes()); b
        }
        fn face(fid: u32, value: u32, tail: u32) -> Vec<u8> {
            let mut b = vec![1, 0x80, 0, 0, 2, 0x80, 0, 0];
            for x in [fid, 0, value, tail] { b.extend(x.to_le_bytes()); } b
        }
        let mut boss = Feature::new("boss", "B", 0, BOSS); boss.fid = 8;
        let mut cut = Feature::new("cut", "C", 0, CUT); cut.fid = 9;
        let mut b = vec![0];
        b.extend(header()); b.extend(face(8, 11, u32::MAX)); b.extend(face(9, 3, 0));
        b.extend(header()); b.extend(face(9, 0, 0));
        assert_eq!(move_face_selection(&b, 1, b.len(), &[boss.clone(), cut.clone()], MoveMode::Offset),
                   Some(vec![(8, 11, false), (9, 0, true)]));
        assert!(move_face_selection(&b, 1, b.len() - 1, &[boss.clone(), cut.clone()], MoveMode::Offset).is_none());
        assert!(move_face_selection(&b, 1, b.len(), &[boss.clone()], MoveMode::Offset).is_none());
        b.extend(header()); b.extend(face(9, 0, 0));
        assert!(move_face_selection(&b, 1, b.len(), &[boss, cut], MoveMode::Offset).is_none());
    }

    #[test]
    fn move_direction_reference_is_not_a_selected_face() {
        fn header() -> Vec<u8> {
            let mut b = vec![1, 0x80, 0, 0, 2, 0, 0, 0, 0x40, 0, 0];
            b.extend(42u32.to_le_bytes()); b.extend(42u32.to_le_bytes()); b
        }
        fn face(fid: u32, value: u32) -> Vec<u8> {
            let mut b = vec![1, 0x80, 0, 0, 2, 0x80, 0, 0];
            for x in [fid, 0, value, u32::MAX] { b.extend(x.to_le_bytes()); } b
        }
        let mut boss = Feature::new("boss", "B", 0, BOSS); boss.fid = 8;
        let mut cut = Feature::new("cut", "C", 0, CUT); cut.fid = 9;
        let tags = Tags::from([(0x8123, "moDirectionSpec_c".into()), (0x8124, "moLineRef_w".into())]);
        for direction in [&b"moDirectionSpec_c\0moLineRef_w"[..], &[0x23, 0x81, 0x24, 0x81][..]] {
            let mut b = vec![0]; b.extend(direction);
            b.extend(header()); b.extend(face(8, 11));
            b.extend(header()); b.extend(face(9, 10));
            b.extend(header()); b.extend(face(9, 14));
            let mode = move_mode(&b, 1, b.len(), &tags).unwrap();
            assert_eq!(move_face_selection(&b, 1, b.len(), &[boss.clone(), cut.clone()], mode),
                       Some(vec![(9, 10, false), (9, 14, false)]));
        }
    }

    #[test]
    fn sketch_ids_are_not_reference_planes() {
        use super::*;
        let mut b = vec![0u8; 80];
        for (offset, id) in [(0usize, 41u16), (40usize, 42u16)] {
            b[offset..offset + 5].copy_from_slice(&[0xff, 0xfe, 0xff, 1, b'S']);
            b[offset + 14..offset + 16].copy_from_slice(&id.to_le_bytes());
        }
        let named = vec![
            (None, Record { offset: 0, number: 0, cls: SKETCH.into(), new_class: false }, "Sketch1".into()),
            (None, Record { offset: 40, number: 0, cls: "moRefPlane_c".into(), new_class: false }, "Plane1".into()),
        ];
        let mut by_id = planes::ById::new();
        by_id.insert(41, (STANDARD_PLANES[0], [0.0; 3]));
        by_id.insert(42, (STANDARD_PLANES[0], [0.0; 3]));
        exclude_sketch_plane_ids(&mut by_id, &b, &named);
        assert!(!by_id.contains_key(&41));
        assert!(by_id.contains_key(&42));
    }

    use super::*;

    #[test]
    fn partition_is_only_a_source_for_one_standalone_import() {
        let feature = |kind| Feature::new(kind, kind, 0, "");
        let imported = feature("import");
        assert_eq!(standalone_import_index(&[feature("plane"), imported.clone(), feature("sketch")]), Some(1));
        assert_eq!(standalone_import_index(&[imported.clone(), feature("cut")]), None);
        assert_eq!(standalone_import_index(&[feature("boss"), imported.clone()]), None);
        assert_eq!(standalone_import_index(&[imported.clone(), feature("split")]), None);
        assert_eq!(standalone_import_index(&[imported.clone(), imported.clone()]), None);
        let mut local = imported;
        local.import_body = Some(vec![1]);
        assert_eq!(standalone_import_index(&[local]), None);
    }

    #[test]
    fn variable_fillet_dimensions_stay_in_the_named_feature() {
        let kw = r#"<Feature id="1" Name="Empty" Type="Fillet"/><Feature id="2" Name="Round &amp; Blend" Type="Fillet"><Dimension Name="D0">1.25</Dimension><Dimension Name="D01">2.5</Dimension></Feature>"#;
        let dims = |name| kw_feature_own(kw, name).map(|v| kw_dims(&v)).unwrap_or_default();
        assert!(dims("Empty").is_empty());
        assert!(dims("Missing").is_empty());
        assert_eq!(dims("Round & Blend"), vec![("D0".to_string(), "1.25".to_string()), ("D01".to_string(), "2.5".to_string())]);
    }

    #[test]
    fn variable_controls_require_complete_ordered_distinct_records() {
        let names = ["D0", "D01", "D02", "D03"];
        let radii: Vec<_> = names.iter().enumerate().map(|(i, n)| (n.to_string(), (i + 2) as f64)).collect();
        let points: Vec<_> = names.iter().enumerate().map(|(i, n)| (n.to_string(), [i as f64, 0., 0.])).collect();
        let controls = variable_edge_controls(&[7, 3], &radii, &points);
        assert_eq!(controls[0], (7, vec![("D0".into(), 2., [0., 0., 0.]), ("D01".into(), 3., [1., 0., 0.])]));
        assert_eq!(controls[1].0, 3);
        assert!(variable_edge_controls(&[7, 7], &radii, &points).is_empty());
        assert!(variable_edge_controls(&[7], &radii, &points).is_empty());
        assert!(variable_edge_controls(&[7, 3], &radii, &points[..3]).is_empty());
        let mut reordered = points.clone();
        reordered.reverse();
        assert!(variable_edge_controls(&[7, 3], &radii, &reordered).is_empty());
        let mut bad = radii.clone();
        bad[0].1 = f64::NAN;
        assert!(variable_edge_controls(&[7, 3], &bad, &points).is_empty());
        let mut coincident = points.clone();
        coincident[1].1 = coincident[0].1;
        assert!(variable_edge_controls(&[7, 3], &radii, &coincident).is_empty());
    }

    #[test]
    fn variable_radius_points_require_a_matching_repeated_point() {
        let mut b = vec![0xff, 0xfe, 0xff, 2, b'D', 0, b'0', 0];
        let p = b.len();
        b.resize(p + 101, 0);
        b[p + 8..p + 12].copy_from_slice(&[0xff; 4]);
        b[p + 16..p + 22].copy_from_slice(&[0xff, 0xfe, 0xff, 0, 0, 0]);
        b[p + 22..p + 30].copy_from_slice(&0.0125f64.to_le_bytes());
        for offset in [53, 77] {
            for (i, v) in [0.1f64, -0.2, 0.3].into_iter().enumerate() {
                b[p + offset + i * 8..p + offset + (i + 1) * 8].copy_from_slice(&v.to_le_bytes());
            }
        }
        let radii = [("D0".to_string(), 12.5)];
        assert_eq!(variable_radius_points(&b, 0, b.len(), &radii), vec![("D0".to_string(), [0.1, -0.2, 0.3])]);
        assert!(variable_radius_points(&b, 0, b.len() - 1, &radii).is_empty());
        assert!(variable_radius_points(&b, 0, b.len(), &[("D0".to_string(), 13.0)]).is_empty());
        let both = [b.clone(), b.clone()].concat();
        assert!(variable_radius_points(&both, 0, both.len(), &radii).is_empty());
    }

    #[test]
    fn variable_edges_require_all_own_faces() {
        let reference = |tag: u16, fid: u32, value: u32, next: u32| {
            let mut b = Vec::new();
            for v in [tag, 0, 0x8020, 0] { b.extend(v.to_le_bytes()); }
            for v in [fid, 0, value, next] { b.extend(v.to_le_bytes()); }
            b
        };
        let mut b = Vec::new();
        for (tag, fid, value, next) in [(0x8012, 10, 2, 0), (0x8010, 11, 4, 100), (0x8011, 12, 0, 0),
                                         (0x8012, 10, 1, 0), (0x8010, 11, 5, 100), (0x8011, 12, 1, 0)] {
            b.extend(reference(tag, fid, value, next));
        }
        let ids = [10, 11, 12].into_iter().collect();
        let refs = variable_edge_refs(&b, &[], 0, b.len(), 10, &ids, 2);
        assert_eq!(refs.len(), 2);
        assert_eq!((refs[0].0, refs[0].1.0.side, refs[0].1.1.side), (2, true, false));
        assert!(variable_edge_refs(&b, &[], 0, b.len() - 24, 10, &ids, 2).is_empty());
        assert!(variable_edge_refs(&b, &[], 0, b.len(), 10, &ids, 3).is_empty());
    }

    #[test]
    fn spatial_point_records_stay_inside_the_feature() {
        let p = [0.0231f64, 0.0367, 0.0449];
        let mut b = 1.0f64.to_le_bytes().to_vec();
        b.extend_from_slice(&0x8038u16.to_le_bytes());
        b.extend_from_slice(&1.0f64.to_le_bytes());
        b.extend_from_slice(&0x000eu16.to_le_bytes());
        for v in p { b.extend_from_slice(&v.to_le_bytes()); }
        b[0] = 1;
        b[8..10].copy_from_slice(&0xbf80u16.to_le_bytes());
        assert_eq!(point_records_3d(&b, 0, b.len()), vec![(p, 1)]);
        assert!(point_records_3d(&b, 0, b.len() - 1).is_empty());
        assert!(point_records_3d(&b, 0, 8).is_empty());
    }

    #[test]
    fn repeated_spatial_point_can_end_at_the_feature_boundary() {
        let p = [0.0231f64, 0.0367, 0.0449];
        let mut b = Vec::new();
        for v in p { b.extend_from_slice(&v.to_le_bytes()); }
        b.extend_from_slice(&[0x55, 0x66, 0x77]);
        for v in p { b.extend_from_slice(&v.to_le_bytes()); }
        assert_eq!(points_3d(&b, 0, b.len()), vec![p]);
        assert!(points_3d(&b, 0, b.len() - 1).is_empty());
    }

    #[test]
    fn displayed_variable_radius_uses_document_units() {
        let mut b = vec![0x55, 0x66, 0x77];
        b.extend_from_slice(&0.0127f64.to_le_bytes());
        b.extend_from_slice(&[0; 8]);
        let mut unit = Some(25.4);
        assert!((kw_length(Some("R0.5"), &b, 0, b.len(), &mut unit).unwrap() - 12.7).abs() < 1e-8);
    }

    /// A boss extrude can be stored as moBoss_c rather than moExtrusion_c.
    #[test]
    fn mo_boss_c_is_a_boss_not_a_tbd() {
        let mut s: Vec<u8> = Vec::new();
        s.extend_from_slice(&100u32.to_le_bytes()); // the stream's start class number
        s.extend_from_slice(&[0x00, 0x00]);
        s.extend_from_slice(&[0xff, 0xff]); // a new class from here
        s.extend_from_slice(&1u16.to_le_bytes()); // its MFC schema
        s.extend_from_slice(&8u16.to_le_bytes()); // the class name's length
        s.extend_from_slice(b"moBoss_c");
        // the record's own data, right past the class name: a node tag, then FF FE FF + the name,
        // then the 7 zero bytes and flag byte and the feature's u16 id a real record carries
        s.extend_from_slice(&[0x00, 0x81]);
        s.extend_from_slice(&[0xff, 0xfe, 0xff]);
        s.push(b"Extrusion2".len() as u8);
        for u in "Extrusion2".encode_utf16() {
            s.extend_from_slice(&u.to_le_bytes());
        }
        s.extend_from_slice(&[0u8; 8]);
        s.extend_from_slice(&68u16.to_le_bytes());
        let mut streams = std::collections::BTreeMap::new();
        streams.insert(STREAM.to_string(), s);
        streams.insert(
            "swXmlContents/KeyWords".to_string(),
            b"<FeatureSet><Extrusion id=\"68\" Name=\"Extrusion2\"><Dimension Name=\"D1\">10</Dimension></Extrusion></FeatureSet>".to_vec(),
        );
        let sw = SwFile { name: "test".into(), container: "v2015", streams, warnings: vec![] };
        let feats = read(&sw).expect("a feature");
        assert_eq!(feats.len(), 1);
        assert_eq!(feats[0].name, "Extrusion2");
        // the boss branch ran: it took the depth from KeyWords' D1 (the tbd fallback reads none)
        // and set the profile it then couldn't find, because this stream holds no sketch record
        assert_eq!(feats[0].depth_mm, Some(10.0));
        assert_eq!(feats[0].reason, "the sketch it uses wasn't found");
        assert_ne!(feats[0].cls, "");

    }

    /// A length parameter record the production parsers read back (the layout planes::name and
    /// sketch::param_value parse): two tag bytes, 0x81 0xFF, FF FE FF, the name's length and its
    /// UTF-16 name, the padding, the value marker, two zero bytes and the double - then the
    /// padding a real feature-depth record carries up to `pad_to` bytes, with the record's signed
    /// depth echo at data+89 where the signed copy sits (echo None: the record keeps no signed copy).
    fn length_record(name: &str, value: f64, echo: Option<f64>, pad_to: usize) -> Vec<u8> {
        let mut v = vec![0u8, 0u8, 0x81, 0xff, 0xff, 0xfe, 0xff];
        v.push(name.chars().count() as u8);
        for u in name.encode_utf16() {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v.extend_from_slice(&[0u8; 8]);
        v.extend_from_slice(&[0xff; 4]);
        v.extend_from_slice(&[0u8; 6]); // the four plus two zero bytes before the double
        v.extend_from_slice(&value.to_le_bytes());
        v.resize(pad_to.max(v.len()), 0);
        if let Some(e) = echo {
            if v.len() >= 99 {
                v[91..99].copy_from_slice(&e.to_le_bytes()); // data+89: the record's tag takes 2
            }
        }
        v
    }

    /// A feature record slot followed by one length record per (name, value, echo, pad) spec,
    /// as depth_sides reads it.
    fn depth_sides_case(specs: &[(&str, f64, Option<f64>, usize)]) -> (Vec<u8>, Vec<Record>, usize) {
        let mut b: Vec<u8> = vec![0u8; 4];
        let mut recs = vec![Record { offset: 0, number: 0, cls: "moExtrusion_c".into(), new_class: false }];
        for (i, (nm, v, echo, pad)) in specs.iter().enumerate() {
            recs.push(Record { offset: b.len(), number: i as i64 + 1, cls: "moLengthParameter_c".into(), new_class: false });
            let rec = length_record(nm, *v, *echo, *pad);
            b.extend_from_slice(&rec);
        }
        (b, recs, 0)
    }

    /// The both-ways signal: two length parameters whose signed depth echoes oppose. Equal values
    /// without echoes, same-sign echoes, a single length, another magnitude, sketch-sized records
    /// and out-of-range values are not; two records under one name are a single reading.
    #[test]
    fn opposing_signed_depths_are_the_both_ways_signal() {
        // Two signed echoes in opposite directions.
        let (b, recs, k) = depth_sides_case(&[("D1", 0.01, Some(0.01), 623), ("D2", 0.01, Some(-0.01), 623)]);
        let sides = depth_sides(&b, &recs, k, b.len());
        assert_eq!(sides.len(), 2);
        assert_eq!(sides[0], ("D1".to_string(), 1, 10.0));
        assert_eq!(sides[1], ("D2".to_string(), -1, 10.0));
    }

    #[test]
    fn equal_values_without_signed_echoes_are_not_the_signal() {
        // the old guess fired here; the file says nothing about direction (a thin extrude's D5
        // wall can equal its D1 depth, and no record keeps a signed copy)
        let (b, recs, k) = depth_sides_case(&[("D1", 0.00175, None, 623), ("D5", 0.00175, None, 623)]);
        assert!(depth_sides(&b, &recs, k, b.len()).is_empty());
    }

    #[test]
    fn same_sign_echoes_are_one_direction() {
        let (b, recs, k) = depth_sides_case(&[("D3", 0.00635, Some(-0.00635), 623), ("D4", 0.00035, Some(-0.00035), 623)]);
        assert!(depth_sides(&b, &recs, k, b.len()).is_empty());
    }

    #[test]
    fn a_single_length_is_not_a_signal() {
        let (b, recs, k) = depth_sides_case(&[("D1", 0.015, Some(-0.015), 623)]);
        assert!(depth_sides(&b, &recs, k, b.len()).is_empty());
    }

    #[test]
    fn an_echo_of_another_magnitude_is_not_a_depth() {
        let (b, recs, k) = depth_sides_case(&[("D1", 0.01, Some(0.02), 623), ("D2", 0.01, Some(-0.02), 623)]);
        assert!(depth_sides(&b, &recs, k, b.len()).is_empty());
    }

    #[test]
    fn small_records_are_sketch_dimensions_not_depths() {
        let (b, recs, k) = depth_sides_case(&[("D1", 0.044, None, 73), ("D2", 0.044, None, 73)]);
        assert!(depth_sides(&b, &recs, k, b.len()).is_empty());
    }

    #[test]
    fn out_of_range_values_do_not_count() {
        let (b, recs, k) = depth_sides_case(&[("D0", 0.0, Some(0.0), 623), ("D1", 200.0, Some(-200.0), 623)]);
        assert!(depth_sides(&b, &recs, k, b.len()).is_empty());
    }

    #[test]
    fn one_name_counts_once() {
        // the readings are told apart by name: two records under one name are a single reading
        let (b, recs, k) = depth_sides_case(&[("D1", 0.01, Some(0.01), 623), ("D1", 0.01, Some(-0.01), 623)]);
        assert!(depth_sides(&b, &recs, k, b.len()).is_empty());
    }

    fn test_sketch(points: &[(u32, (f64, f64))]) -> Sketch {
        let mut sk = Sketch::new("S", 0);
        sk.points.extend(points.iter().copied());
        sk.add_plane(&(FRONT, [0.0; 3]), "test", false);
        sk
    }

    fn circular_edge(start: V3, end: V3, centre: V3, radius: f64, same_sense: bool) -> std::rc::Rc<crate::xtgeom::Edge> {
        use crate::xtgeom::{CurveSpec, Edge, Vertex};
        std::rc::Rc::new(Edge {
            id: 1,
            start: Some(std::rc::Rc::new(Vertex { id: 1, point: start })),
            end: Some(std::rc::Rc::new(Vertex { id: 2, point: end })),
            curve: CurveSpec::Circle(centre, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], radius),
            same_sense,
            approx: false,
            source: String::new(),
        })
    }

    #[test]
    fn saved_arc_sense_is_preserved() {
        let mut sk = test_sketch(&[(1, (0.01, 0.0)), (2, (0.0, 0.01)), (3, (0.0, 0.0))]);
        sk.arcs = vec![(1, 2, 3)];
        let edge = circular_edge([0.01, 0.0, 0.0], [0.0, 0.01, 0.0], [0.0; 3], 0.01, false);
        correct_sketch_from_saved(&mut sk, &[edge]);
        assert_eq!(sk.arcs, [(2, 1, 3)]);
    }

    #[test]
    fn saved_circle_selects_an_existing_point_as_its_centre() {
        let mut sk = test_sketch(&[(1, (0.02, 0.0)), (2, (0.0, 0.0)), (3, (0.002, 0.0))]);
        sk.circles = vec![(1, 0.003)];
        let edge = circular_edge([0.002, 0.0, 0.0], [0.002, 0.0, 0.0], [0.0; 3], 0.002, true);
        correct_sketch_from_saved(&mut sk, &[edge]);
        assert_eq!(sk.circles, [(2, 0.002)]);
    }

    /// The copy of a sketch used again belongs to the feature whose id is one less, whose record
    /// comes before it, and to no feature after it.
    #[test]
    fn a_sketch_copy_belongs_to_the_feature_made_with_it() {
        let made = |kind: &str, name: &str, fid: u32, offset: usize, profile: Option<&str>| {
            let mut f = Feature::new(kind, name, offset, if kind == "sketch" { SKETCH } else { BOSS });
            (f.fid, f.profile) = (fid, profile.map(String::from));
            if kind == "sketch" {
                let mut sk = if name.contains('<') { Sketch::new(name, offset) } else { test_sketch(&[(1, (0.0, 0.0)), (2, (0.01, 0.0))]) };
                (sk.name, sk.offset) = (name.into(), offset);
                f.sketch = Some(sk);
            }
            f
        };
        let mut feats = vec![
            made("sketch", "Sketch1", 10, 0, None), made("boss", "Boss1", 20, 10, Some("Sketch1")),
            made("sketch", "Sketch2", 30, 20, None), made("cut", "Cut1", 40, 30, Some("Sketch2")),
            made("boss", "Boss2", 50, 40, Some("Sketch2")), made("sketch", "Sketch1<3>", 51, 50, None),
            made("cut", "Cut2", 60, 60, Some("Sketch1<3>")),
        ];
        shared_sketches(&mut feats);
        let got: Vec<(&str, Option<&str>)> = feats.iter().map(|f| (f.name.as_str(), f.profile.as_deref())).collect();
        assert_eq!(got, [("Sketch1", None), ("Boss1", Some("Sketch1")), ("Sketch2", None), ("Cut1", Some("Sketch2")),
                         ("Sketch1<3>", None), ("Boss2", Some("Sketch1<3>")), ("Cut2", Some("Sketch2"))]);
        assert_eq!(feats[4].sketch.as_ref().unwrap().points.len(), 2);
    }

    #[test]
    fn shared_sketch_moves_before_and_reassigns_the_previous_extrude() {
        let mut source = test_sketch(&[(1, (0.0, 0.0)), (2, (0.01, 0.0))]);
        source.name = "Sketch1".into();
        source.lines = vec![(1, 2)];
        let mut original = Feature::new("sketch", "Sketch1", 0, SKETCH);
        original.sketch = Some(source);
        let mut first = Feature::new("boss", "Boss1", 10, BOSS);
        first.profile = Some("Sketch1".into());
        let mut clone = Feature::new("sketch", "Sketch1<2>", 20, SKETCH);
        let mut empty = Sketch::new("Sketch1<2>", 20);
        empty.end = 30;
        clone.sketch = Some(empty);
        let mut second = Feature::new("boss", "Boss2", 40, BOSS);
        second.profile = Some("Sketch1<2>".into());
        let mut feats = vec![original, first, clone, second];
        shared_sketches(&mut feats);
        let names: Vec<&str> = feats.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Sketch1", "Sketch1<2>", "Boss1", "Boss2"]);
        assert_eq!(feats[2].profile.as_deref(), Some("Sketch1<2>"));
        assert_eq!(feats[3].profile.as_deref(), Some("Sketch1<2>"));
        let copied = feats[1].sketch.as_ref().unwrap();
        assert_eq!(copied.lines, [(1, 2)]);
        assert_eq!(copied.offset, 20);
        assert_eq!(copied.end, 30);
        assert_eq!(copied.planes[0].1, "shared sketch: Sketch1's test");
    }

    #[test]
    fn saved_side_cylinder_selects_only_its_circle_contour() {
        use crate::parasolid::{Node, Partition, F};
        let node = |index, name: &str, fields: &[(&str, F)]| Node {
            ty: 0,
            name: name.into(),
            index,
            f: fields.iter().map(|(k, v)| ((*k).into(), v.clone())).collect(),
        };
        let nodes = [
            node(1, "CYLINDER", &[("pvec", F::V3([0.0; 3])), ("axis", F::V3([0.0, 0.0, 1.0])), ("radius", F::Real(0.002))]),
            node(2, "FACE", &[("surface", F::Ptr(1)), ("attributes_groups", F::Ptr(3))]),
            node(3, "ATTRIBUTE", &[("definition", F::Ptr(4)), ("fields", F::List(vec![F::Ptr(5)])), ("next", F::Ptr(0))]),
            node(4, "ATTDEF", &[("identifier", F::Ptr(6))]),
            node(5, "INT_VALUES", &[("values", F::List(vec![F::Int(74), F::Int(42), F::Int(0), F::Int(0), F::Int(1)]))]),
            node(6, "IDENTIFIER", &[("string", F::List("FACE_ID_2001".chars().map(F::Char).collect()))]),
        ];
        let part = Partition {
            modeller: String::new(),
            schema: String::new(),
            nodes: nodes.into_iter().map(|n| (n.index, n)).collect(),
            order: vec![1, 2, 3, 4, 5, 6],
            warnings: vec![],
        };
        let mut sk = test_sketch(&[(1, (0.0, 0.0)), (2, (0.002, 0.0)), (3, (0.01, 0.0)), (4, (0.013, 0.0))]);
        sk.circles = vec![(1, 0.002), (3, 0.003)];
        let mut sketch = Feature::new("sketch", "S", 0, SKETCH);
        sketch.sketch = Some(sk);
        let mut boss = Feature::new("boss", "Boss1", 1, BOSS);
        boss.profile = Some("S".into());
        boss.fid = 42;
        let mut feats = vec![sketch, boss];
        let targets = HashSet::from(["S".to_string()]);
        select_boss_loops(&part, &mut feats, &targets);
        assert_eq!(feats[1].selected_loops, Some(vec![vec!["c1".to_string()]]));
    }

    #[test]
    fn curve_pattern_path_is_a_referenced_unused_line() {
        let mut sk = Sketch::default();
        sk.name = "Path".into();
        sk.points.insert(1, (0.0, 0.0));
        sk.points.insert(2, (0.01, 0.0));
        sk.lines.push((1, 2));
        let mut feature = Feature::new("sketch", "Path", 0, SKETCH);
        feature.fid = 42;
        feature.sketch = Some(sk);
        let mut raw = Vec::new();
        raw.extend_from_slice(&0x80cbu16.to_le_bytes());
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&[0; 39]);
        raw.extend_from_slice(&42u32.to_le_bytes());
        assert_eq!(straight_pattern_path(&raw, 0, raw.len(), std::slice::from_ref(&feature)), Some("Path".into()));
        assert_eq!(straight_pattern_path(&raw, 1, raw.len(), std::slice::from_ref(&feature)), None);
        let decoy = 42u32.to_le_bytes();
        assert_eq!(straight_pattern_path(&decoy, 0, decoy.len(), &[feature]), None);
    }

    #[test]
    fn straight_pattern_uses_only_the_nonconstruction_line() {
        let mut sk = Sketch::new("Path", 0);
        sk.points.extend([(1, (0., 0.)), (2, (1., 0.)), (3, (0., 0.)), (4, (0., 1.)), (5, (1., 1.))]);
        sk.lines = vec![(1, 2), (3, 4)];
        sk.construction.insert(0);
        sk.arcs = vec![(2, 4, 5)];
        sk.construction_arcs.insert(0);
        sk.planes.push(((FRONT, [0.0; 3]), "synthetic".into()));
        let mut path = Feature::new("sketch", "Path", 0, SKETCH);
        path.fid = 42;
        path.sketch = Some(sk);
        let mut raw = Vec::new();
        raw.extend_from_slice(&0x80cbu16.to_le_bytes());
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&[0; 39]);
        raw.extend_from_slice(&42u32.to_le_bytes());
        assert_eq!(straight_pattern_path(&raw, 0, raw.len(), std::slice::from_ref(&path)), Some("Path".into()));
        assert_eq!(straight_pattern_directions(path.sketch.as_ref().unwrap(), 0), [[0., 1., 0.], [0., -1., 0.]]);
        path.sketch.as_mut().unwrap().construction.insert(1);
        assert_eq!(straight_pattern_path(&raw, 0, raw.len(), std::slice::from_ref(&path)), None);
        path.sketch.as_mut().unwrap().construction.remove(&1);
        path.sketch.as_mut().unwrap().construction_arcs.clear();
        assert!(straight_pattern_directions(path.sketch.as_ref().unwrap(), 0).is_empty());
        assert_eq!(straight_pattern_path(&raw, 0, raw.len(), &[path]), None);
    }

    #[test]
    fn straight_curve_pattern_direction_follows_the_path() {
        let mut sk = Sketch::default();
        sk.points.insert(1, (0.0, 0.0));
        sk.points.insert(2, (0.01, 0.01));
        sk.lines.push((1, 2));
        sk.planes.push(((FRONT, [0.0; 3]), "test".into()));
        let directions = straight_pattern_directions(&sk, 0);
        assert!((directions[0][0] - 0.5f64.sqrt()).abs() < 1e-9);
        assert!((directions[0][1] - 0.5f64.sqrt()).abs() < 1e-9);
        assert_eq!(directions[1], [-directions[0][0], -directions[0][1], -directions[0][2]]);
    }

    #[test]
    fn end_spec_type_is_the_word_sixteen_bytes_into_the_object() {
        let name = b"moEndSpec_c";
        let mut b = vec![0xff, 0xff, 1, 0, name.len() as u8, 0];
        b.extend_from_slice(name);
        b.extend_from_slice(&[0, 0, 1, 0]);
        b.extend_from_slice(&[0; 12]);
        b.extend_from_slice(&6u32.to_le_bytes());
        let recs = vec![
            Record { offset: 0, number: 1, cls: BOSS.into(), new_class: false },
            Record { offset: 0, number: 3, cls: "moEndSpec_c".into(), new_class: true },
        ];
        assert_eq!(end_type(&b, &recs, 0, b.len()), Some(6));
    }

    #[test]
    fn fixed_dimensions_supply_spacing_then_count() {
        let dims = vec![("FIX_27".into(), "2".into()), ("FIX_26".into(), "20".into())];
        assert_eq!(fixed_pattern_dims(&dims), Some(("2".into(), "20".into())));
    }

    #[test]
    fn fixed_dimensions_require_one_consecutive_pair() {
        let nonconsecutive = vec![("FIX_26".into(), "20".into()), ("FIX_28".into(), "2".into())];
        assert_eq!(fixed_pattern_dims(&nonconsecutive), None);
        let three = vec![("FIX_26".into(), "20".into()), ("FIX_27".into(), "2".into()), ("FIX_28".into(), "3".into())];
        assert_eq!(fixed_pattern_dims(&three), None);
        let fractional = vec![("FIX_26".into(), "20".into()), ("FIX_27".into(), "2.5".into())];
        assert_eq!(fixed_pattern_dims(&fractional), None);
    }

    #[test]
    fn edge_group_allows_wide_reference_spacing() {
        let mut b = [0u8; 300];
        b[10..18].copy_from_slice(&GROUP_HEAD);
        let raw: Vec<RawRef> = [40, 84, 128, 178].into_iter().map(|o| (1, 2, 3, 4, o)).collect();
        assert_eq!(edge_groups(&b, &raw, 0, b.len()), raw);
    }

    #[test]
    fn edge_group_skips_a_header_shaped_reference_prefix() {
        let mut b = [0u8; 300];
        b[10..18].copy_from_slice(&GROUP_HEAD);
        b[100..108].copy_from_slice(&GROUP_HEAD);
        let raw: Vec<RawRef> = [130, 174, 218, 262].into_iter().map(|o| (1, 2, 3, 4, o)).collect();
        let with_false_ref = [&[(9, 9, 9, 9, 12)], raw.as_slice()].concat();
        assert_eq!(edge_groups(&b, &with_false_ref, 0, b.len()), raw);
    }

    #[test]
    fn a_hole_wizard_slot_is_cut_round_its_centre_line() {
        let mut sk = Sketch::new("S6", 0);
        sk.points.insert(8, (0.0, 0.1175));
        sk.points.insert(9, (0.0, 0.1325));
        sk.lines.push((8, 9));
        // a chain of helper lines placing it (from the origin to the side of the slot)
        sk.points.insert(1, (0.0, 0.0));
        sk.points.insert(2, (0.03, 0.0));
        sk.points.insert(3, (0.03, 0.125));
        sk.lines.push((1, 2));
        sk.lines.push((2, 3));
        let mut s = Feature::new("sketch", "S6", 0, "moProfileFeature_c");
        s.sketch = Some(sk);
        let mut h = Feature::new("hole", "Ø8.5 (8.5) Diameter Slot1", 1, "moHoleWzd_c");
        h.profile = Some("S6".into());
        h.hole.insert("diameter".into(), serde_json::json!(8.5));
        h.hole.insert("depth".into(), serde_json::json!(4.0));
        let mut out = vec![s, h];
        slot_holes(&mut out);
        assert_eq!(out[1].kind, "cut");
        assert_eq!(out[1].depth_mm, Some(4.0));
        let sk = out[0].sketch.as_ref().unwrap();
        // the centre line and the helpers construction, one slot round the centre line only
        assert!((0..3).all(|n| sk.construction.contains(&n)));
        assert_eq!((sk.lines.len(), sk.arcs.len()), (5, 2));
        // the sides 4.25 mm either side of the centre line, the arcs round its ends
        let xs: Vec<f64> = sk.lines[3..].iter().flat_map(|l| [sk.points[&l.0].0, sk.points[&l.1].0]).collect();
        assert!(xs.iter().all(|x| (x.abs() - 0.00425).abs() < 1e-12));
        assert_eq!((sk.arcs[0].2, sk.arcs[1].2), (9, 8));
        // a round hole is left as it is
        let mut r = vec![out[0].clone(), Feature::new("hole", "Ø8.5 (8.5) Diameter Hole1", 2, "moHoleWzd_c")];
        r[1].profile = Some("S6".into());
        slot_holes(&mut r);
        assert_eq!(r[1].kind, "hole");
    }

    #[test]
    fn a_hole_wizard_slot_with_its_length_is_centred_on_each_placement_point() {
        // the length after two empty strings and a 1; after a 0 it isn't built (round holes)
        let mut data = vec![0x55u8; 5];
        data.extend([0xff, 0xfe, 0xff, 0x00, 0xff, 0xfe, 0xff, 0x00, 0x01, 0x00, 0x00, 0x00]);
        data.extend(0.13f64.to_le_bytes());
        assert_eq!(super::slot_length(&data).map(|x| x.0), Some(0.13));
        data[13] = 0;
        assert_eq!(super::slot_length(&data), None);
        // the length overall (no instance shows it) or centre to centre (the instance shows it)
        for (length, after) in [(130.0, vec![]), (117.0, vec![117.0])] {
            let mut sk = Sketch::new("S7", 0);
            // two placement points, a helper chain between them through the origin, and a line
            // centred on the first (the slot's length drawn)
            sk.points.insert(1, (0.0, 0.08728));
            sk.points.insert(2, (0.0, -0.08728));
            sk.points.insert(3, (-0.065, 0.08728));
            sk.points.insert(4, (0.065, 0.08728));
            sk.points.insert(5, (0.0, 0.08728));
            sk.points.insert(6, (0.0, 0.0));
            sk.points.insert(10, (0.0, -0.08728));
            for (k, fl) in [(1, 1), (2, 2), (3, 1), (4, 1), (5, 2), (6, 3), (10, 1)] {
                sk.point_flags.insert(k, fl);
            }
            sk.lines.extend([(3, 4), (5, 6), (6, 10)]);
            let mut s = Feature::new("sketch", "S7", 0, "moProfileFeature_c");
            s.sketch = Some(sk);
            // (its record says it is a slot; the name need not)
            let mut h = Feature::new("hole", "Hole1", 1, "moHoleWzd_c");
            h.profile = Some("S7".into());
            h.hole.insert("diameter".into(), serde_json::json!(13.0));
            h.hole.insert("depth".into(), serde_json::json!(6.0));
            h.hole.insert("slot_length".into(), serde_json::json!(length));
            h.hole.insert("slot_after".into(), serde_json::json!(after));
            let mut out = vec![s, h];
            slot_holes(&mut out);
            assert_eq!(out[1].kind, "cut");
            let sk = out[0].sketch.as_ref().unwrap();
            // the lines drawn and the two centre lines construction, two slots of four curves each
            assert!((0..5).all(|n| sk.construction.contains(&n)));
            assert_eq!((sk.lines.len(), sk.arcs.len()), (9, 4));
            // each centre line 117 mm (130 less the width), centred on its point, along the x axis
            for (n, y) in [(3, 0.08728), (4, -0.08728)] {
                let (a, b) = (sk.points[&sk.lines[n].0], sk.points[&sk.lines[n].1]);
                assert!((a.0 + 0.0585).abs() < 1e-12 && (b.0 - 0.0585).abs() < 1e-12 && (a.1 - y).abs() < 1e-12 && (b.1 - y).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn a_slot_drawn_along_an_arc_entry_or_not_placed() {
        let slot = |sk: Sketch| {
            let mut s = Feature::new("sketch", "S", 0, "moProfileFeature_c");
            s.sketch = Some(sk);
            let mut h = Feature::new("hole", "Hole1", 1, "moHoleWzd_c");
            h.profile = Some("S".into());
            for (k, v) in [("diameter", 13.0), ("depth", 6.0), ("slot_length", 20.0)] {
                h.hole.insert(k.into(), serde_json::json!(v));
            }
            let mut out = vec![s, h];
            slot_holes(&mut out);
            out
        };
        // the length drawn (end to end) read as an arc about the placed point; the second along x
        let mut sk = Sketch::new("S", 0);
        for (k, q) in [(1, (0.0, 0.015)), (2, (0.0, 0.005)), (3, (0.0, 0.025)), (4, (0.04, 0.0))] {
            sk.points.insert(k, q);
        }
        sk.placed_points = vec![1, 4];
        sk.arcs.push((2, 3, 1));
        let out = slot(sk);
        assert_eq!((out[1].kind.as_str(), out[1].depth_mm, out[1].through_all), ("cut", Some(6.0), false));
        let sk = out[0].sketch.as_ref().unwrap();
        assert!(sk.arc_construction.contains(&0) && sk.arc_construction.len() == 1);
        assert_eq!((sk.lines.len(), sk.arcs.len()), (6, 5));
        for (arc, want) in sk.arcs[1..].iter().zip([(0.0, 0.0185), (0.0, 0.0115), (0.0435, 0.0), (0.0365, 0.0)]) {
            let q = sk.points[&arc.2];
            assert!((q.0 - want.0).hypot(q.1 - want.1) < 1e-12);
        }
        // no placed point: not written as a round hole
        let mut sk = Sketch::new("S", 0);
        sk.points.insert(1, (0.0, 0.0));
        let out = slot(sk);
        assert_eq!((out[1].kind.as_str(), out[1].reason.as_str()), ("tbd", "slot's place or direction not read"));
        assert!(out[0].sketch.as_ref().unwrap().lines.is_empty());
    }

    #[test]
    fn a_hole_is_placed_by_its_profile_sketch() {
        // the profile's origin is where the first hole starts, its y axis along the hole
        let start = [0.03, 0.04, 0.01];
        let feats = |points: Option<Vec<[f64; 3]>>| {
            let mut prof = Sketch::new("P", 20);
            for (k, q) in [(1, (0.0, 0.0)), (2, (0.0, 0.012)), (3, (0.002, 0.01))] {
                prof.points.insert(k, q);
            }
            prof.lines.extend([(1, 2), (2, 3)]);
            prof.add_plane(&(FRONT, [1.0; 3]), "plane reference before it: face the sketch is on", false);
            prof.add_plane(&([[0.0, 0.0, 1.0], [0.6, 0.8, 0.0], [-0.8, 0.6, 0.0]], start), "plane reference after it: face it is on (after its points)", false);
            let mut out = vec![Feature::new("hole", "Hole1", 1, "moHoleWzd_c")];
            out[0].hole.insert("diameter".into(), serde_json::json!(4.0));
            if let Some(points) = points {
                let mut place = Feature::new("tbd", "S", 10, "mo3DProfileFeature_c");
                let mut sk3 = crate::features::spatial::SpatialSketch { unread: vec!["D2".into()], ..Default::default() };
                for (id, xyz) in points.into_iter().enumerate() {
                    sk3.points.push(crate::features::spatial::SpatialPoint { id: id as u32, kind: 1, shared: false, xyz, handles: vec![] });
                }
                place.placed3d = Some(sk3);
                out.push(place);
            }
            let mut p = Feature::new("sketch", "P", 20, "moProfileFeature_c");
            p.sketch = Some(prof);
            out.push(p);
            super::place_holes(out)
        };
        let second = [0.03 + 0.8 * 0.01, 0.04 - 0.6 * 0.01, 0.02];
        for (points, want) in [(Some(vec![start]), vec![start]), (Some(vec![start, second]), vec![start, second]), (None, vec![start])] {
            let out = feats(points);
            let hole = out.iter().find(|f| f.cls == "moHoleWzd_c").unwrap();
            let sk = out.iter().find(|f| Some(&f.name) == hole.profile.as_ref()).unwrap().sketch.as_ref().unwrap();
            let ([x, y, n], o) = sk.planes[0].0;
            assert!((n[0] + 0.6).abs() + (n[1] + 0.8).abs() + n[2].abs() < 1e-12);
            assert_eq!(sk.placed_points.len(), want.len());
            // a dimension it lost is named, and doesn't stop the part
            assert!(sk.problems.is_empty());
            assert_eq!(sk.planes[0].1.contains("D2 not read"), out.iter().any(|f| f.name == "S"));
            for (p, w) in sk.placed_points.iter().zip(&want) {
                let (u, v) = sk.points[p];
                assert!((0..3).all(|k| (o[k] + u * x[k] + v * y[k] - w[k]).abs() < 1e-12));
            }
        }
        // points with other directions, or that the profile doesn't start at, aren't placed
        for points in [vec![start, [-0.03, 0.04, 0.01]], vec![[0.0; 3]]] {
            assert_eq!(feats(Some(points))[0].kind, "tbd");
        }
    }

    #[test]
    fn hole_wizard_names_give_the_diameter() {
        assert_eq!(hole_from_name("M6 Tapped Hole1"), Some(5.0));
        assert_eq!(hole_from_name("M10 Tapped Hole2"), Some(8.5));
        assert_eq!(hole_from_name("M6x0.75 Tapped Hole1"), Some(5.25));
        assert_eq!(hole_from_name("M8 Clearance Hole1"), Some(9.0));
        assert_eq!(hole_from_name("Hole1"), None);
    }

    /// An extrude's D3 and D4 are its drafts only where they are angles, exact from the record.
    #[test]
    fn draft_angles_are_read_exactly_and_lengths_are_not_angles() {
        let mut b = vec![0u8; 16];
        b.extend(12.25f64.to_radians().to_le_bytes());
        b.extend([0u8; 16]);
        let read = |dims: &[(&str, &str)]| extrude_drafts(|k| dims.iter().find(|d| d.0 == k).map(|d| d.1.to_string()), &b, 0, b.len());
        assert_eq!(read(&[("D1", "8"), ("D3", "12.3&#176;")]), Some([Some(12.25f64.to_radians().to_degrees()), None]));
        assert_eq!(read(&[("D3", "5\u{b0}"), ("D4", "7\u{b0}")]), Some([Some(5.0), Some(7.0)]));
        assert_eq!(read(&[("D1", "8"), ("D3", "12")]), None);
        assert_eq!(read(&[]), None);
    }

    #[test]
    fn draft_uses_its_named_parameter_before_other_rounded_angles() {
        fn record(name: &str, angle: f64) -> Vec<u8> {
            let mut b = vec![0xff, 0xfe, 0xff, name.len() as u8];
            b.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
            b.extend([0; 8]);
            b.extend([0xff; 4]);
            b.extend([0; 4]);
            b.extend([0xff, 0xfe, 0xff, 0, 0, 0]);
            b.extend(angle.to_radians().to_le_bytes());
            b.extend([0; 8]);
            b
        }
        let b = [record("D4", 2.277714933), record("D3", 2.0)].concat();
        let got = extrude_drafts(|k| (k == "D3").then(|| "2°".to_string()), &b, 0, b.len()).unwrap();
        assert!((got[0].unwrap() - 2.0).abs() < 1e-12);
    }
}

#[cfg(test)]
mod equal_sides_tests {
    use super::*;

    #[test]
    fn a_name_with_an_apostrophe_keeps_equal_sides() {
        let kw = r#"<Cut Name="Bob's Cut"><Dimension Name="D1">5.00</Dimension><Dimension Name="D2">5.00</Dimension></Cut>"#;
        assert!(equal_sides(kw, "Bob's Cut"));
        assert!(!equal_sides(&kw.replace("\"D2\">5.00", "\"D2\">6.00"), "Bob's Cut"));
    }
}

#[cfg(test)]
mod surface_offset_selector_tests {
    use super::*;

    fn reference(fid: u32, value: u32) -> Vec<u8> {
        let mut b = Vec::new();
        for w in [0x8001u16, 0, 0x8002, 0] { b.extend(w.to_le_bytes()); }
        for w in [fid, 0, value, 0] { b.extend(w.to_le_bytes()); }
        b
    }

    fn fixture(edge_fid: u32) -> (Vec<u8>, Vec<Record>, Vec<Feature>) {
        let mut bytes = reference(56, 10);
        let edge_record = bytes.len();
        bytes.extend(reference(edge_fid, 7));
        bytes.extend(reference(56, 1));
        let records = vec![
            Record { offset: 0, number: 1, cls: "moDerivedSurfIdRep_c".into(), new_class: false },
            Record { offset: edge_record, number: 2, cls: "moDerivedEdgeIdRep_c".into(), new_class: false },
        ];
        let mut profile = Feature::new("sketch", "Sketch1", 0, "moProfileFeature_c");
        let mut sketch = Sketch::new("Sketch1", 0);
        sketch.numbered = std::collections::BTreeMap::from([
            (1, "l4".into()), (7, "l2".into()), (10, "l3".into()),
        ]);
        sketch.curve_of = IndexMap::from([
            (("line".into(), 2), "l2".into()),
            (("line".into(), 3), "l3".into()),
            (("line".into(), 4), "l4".into()),
        ]);
        sketch.lines = vec![(2, 4), (1, 5), (1, 6), (7, 6)];
        profile.sketch = Some(sketch);
        let mut source = Feature::new("revolve", "Revolve1", 100, "moRevolution_c");
        source.fid = 56;
        source.profile = Some("Sketch1".into());
        (bytes, records, vec![profile, source])
    }

    fn extend_fixture(body_fid: u32, selectors: [u32; 3]) -> (Vec<u8>, Vec<Record>, Vec<Feature>) {
        let mut bytes = Vec::new();
        for selector in selectors {
            bytes.extend(reference(body_fid, 33476));
            bytes.extend(reference(56, selector));
        }
        let records = vec![Record { offset: 0, number: 1, cls: "moExtendRefSurfaceData_c".into(), new_class: false }];
        let (_, _, mut features) = fixture(56);
        let mut surface = Feature::new("surface_offset", "Surface-Offset1", 100, "moOffsetRefSurface_c");
        surface.fid = 58;
        surface.surface_source = Some("Revolve1".into());
        surface.surface_offset_mm = Some(0.0);
        surface.surface_face_curve = Some("l3".into());
        surface.surface_edge_curves = vec!["l2".into(), "l4".into()];
        features.push(surface);
        (bytes, records, features)
    }

    #[test]
    fn offset_face_and_boundary_selectors_resolve_through_source_profile_numbers() {
        let (b, recs, features) = fixture(56);
        let source = features.iter().find(|f| f.name == "Revolve1").unwrap();
        assert_eq!(surface_offset_curves(&b, &recs, 0, b.len(), source, &features),
            Some(("l3".into(), vec!["l2".into(), "l4".into()])));
    }

    #[test]
    fn an_edge_reference_to_another_feature_is_left_unread() {
        let (b, recs, features) = fixture(57);
        let source = features.iter().find(|f| f.name == "Revolve1").unwrap();
        assert_eq!(surface_offset_curves(&b, &recs, 0, b.len(), source, &features), None);
    }

    #[test]
    fn offset_edges_must_bound_opposite_ends_of_the_selected_face_curve() {
        let (b, recs, mut features) = fixture(56);
        let sketch = features.iter_mut().find(|f| f.name == "Sketch1").unwrap().sketch.as_mut().unwrap();
        sketch.lines[3] = (8, 9);
        let source = features.iter().find(|f| f.name == "Revolve1").unwrap();
        assert_eq!(surface_offset_curves(&b, &recs, 0, b.len(), source, &features), None);
    }

    #[test]
    fn extend_selectors_resolve_to_the_two_edges_of_its_offset_face() {
        let (b, recs, features) = extend_fixture(58, [10, 1, 7]);
        let surface = features.iter().find(|f| f.name == "Surface-Offset1").unwrap();
        assert_eq!(surface_extend_curves(&b, &recs, 0, b.len(), surface, &features),
            Some(vec!["l4".into(), "l2".into()]));
    }

    #[test]
    fn extend_rejects_a_different_surface_or_an_unrelated_edge_selector() {
        let (b, recs, features) = extend_fixture(57, [10, 1, 7]);
        let surface = features.iter().find(|f| f.name == "Surface-Offset1").unwrap();
        assert_eq!(surface_extend_curves(&b, &recs, 0, b.len(), surface, &features), None);
        let (b, recs, features) = extend_fixture(58, [10, 1, 6]);
        let surface = features.iter().find(|f| f.name == "Surface-Offset1").unwrap();
        assert_eq!(surface_extend_curves(&b, &recs, 0, b.len(), surface, &features), None);
    }
}

#[cfg(test)]
mod suppressed_tests {
    use super::*;

    fn record(name: &str, id: u32, off: u8) -> Vec<u8> {
        let mut b = stored_string(name);
        let mut rest = [0u8; 38];
        rest[7] = 0xc0;
        rest[8..12].copy_from_slice(&id.to_le_bytes());
        rest[30] = off;
        b.extend(rest);
        b
    }

    #[test]
    fn a_record_marked_off_is_suppressed() {
        let b = [record("Cut-Extrude1", 95, 0), record("Cut-Extrude2", 116, 1)].concat();
        assert_eq!(record_suppressed(&b), HashSet::from([(116, "Cut-Extrude2".to_string())]));
    }
}
